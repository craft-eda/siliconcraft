//! The random simulation of a miter AIG on the shared kernel `craft-sim` (untrusted).
//!
//! One [`SimModel`] is made per AIG. Registers start at their reset
//! values (a free register at a random word), take their next-state literal each step and every
//! input is free: a word of the run is one round of 64 lanes, its seed is `round_seed`, so the
//! words depend on the seed only, never on the thread count or on how many rounds run at once
//! ([`sample_run`] batches them under a fixed budget).
//!
//! Memory. A model is the kernel graph (24 bytes per node) and one slot per variable (4 bytes),
//! 28 bytes per node, plus 16 per input and 24 per register. Its build is serial in one pass over
//! the variables to find the levels (inherently ordered: a level needs the levels of its fanins),
//! then [`Seq::placed`] fills the graph in parallel; the peak is the model plus 8 bytes per node
//! (the level of each variable and the gates by slot) until the build ends. A run holds
//! `nodes x W x 8` bytes of values, `W` at most [`VALUES_BUDGET`] over `nodes x 8` words, plus
//! `latches x W x 8` bytes of state. What a sink keeps is the caller's.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variable numbers and input indices fit u32 and u64"
)]

use craft_kernel::{Rng, TaskKey};
use craft_model_aig::aig::Node;
use craft_model_aig::{Aig, Init, Lit, Trace};
use craft_sim::{
    Counter, Edge, Flow, Id, Input, Role, Schedule, Seq, Spec, Stimulus, Tick, Values, run,
    words_for,
};

/// The most bytes of kernel values a run holds: the rounds are grouped into batches of words
/// that fit. A constant, so the grouping is the same on every host; it only changes how the
/// rounds are grouped, never which lanes and steps run. At 8 rounds a batch of all of them takes
/// 64 bytes per node, so the budget holds a model of 4 million nodes in one batch (the target
/// designs have millions of gates); a larger one runs in more batches, with the same words.
pub const VALUES_BUDGET: usize = 256 << 20;

/// The most rounds (words) of one batch. A batch of many words has a working set of
/// `nodes x W x 8` bytes that no cache holds; measured on the cva6 miter at 1 thread (64 rounds),
/// the simulation of the cover AIG took 14.6 s at 8 words, 17.7 s at 16 and 20.5 s at 54 (the
/// budget). Like the budget, a
/// constant: it changes the grouping of the rounds, never the words.
pub const BATCH_WORDS: usize = 8;

/// The sequential model of an AIG on the kernel.
#[derive(Clone, Debug)]
pub struct SimModel {
    seq: Seq,
    /// The row of every variable (variable 0 and a variable that is no node are zero rows).
    slot: Vec<u32>,
    /// The run [`RunKind::Held`] of [`sample_run`], if the model has one.
    hold: Option<HoldPlan>,
}

/// The run [`RunKind::Held`]: the reset inputs of the AIG are active in the first `reset_steps` steps
/// of every lane and inactive after them, for `steps` steps. A trace of it is a trace of the model from
/// reset.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Hold {
    /// The reset inputs of the AIG by name, with the active level (`true` is high).
    pub resets: Vec<(String, bool)>,
    /// The steps in which every reset input is active in all lanes.
    pub reset_steps: usize,
    /// The steps of the run.
    pub steps: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct HoldPlan {
    reset_steps: usize,
    steps: u32,
}

impl SimModel {
    /// The model of `aig`: input `i` has key `i`, latch `k` key `k`, every input is free.
    ///
    /// # Panics
    /// When the AIG has more nodes than the kernel graph can name (`2^30`).
    #[must_use]
    pub fn new(aig: &Aig) -> SimModel {
        SimModel::with_hold(aig, &[], None)
    }

    /// [`SimModel::new`] with the run [`RunKind::Held`] of [`sample_run`].
    ///
    /// # Panics
    /// As [`SimModel::new`].
    #[must_use]
    pub fn held(aig: &Aig, hold: &Hold) -> SimModel {
        SimModel::with_hold(
            aig,
            &hold.resets,
            Some(HoldPlan {
                reset_steps: hold.reset_steps,
                steps: hold.steps,
            }),
        )
    }

    fn with_hold(aig: &Aig, resets: &[(String, bool)], hold: Option<HoldPlan>) -> SimModel {
        let n = aig.num_vars() as usize + 1;
        let (ni, nr) = (aig.num_inputs(), aig.latches().len());
        let mut inputs: Vec<Input> = (0..ni)
            .map(|i| Input {
                key: i as u64,
                role: Role::Free,
            })
            .collect();
        for (i, (name, _)) in aig.inputs().enumerate() {
            if let Some((_, high)) = resets.iter().find(|(r, _)| r == name) {
                inputs[i].role = Role::Reset { active: *high };
            }
        }
        let regs: Vec<(u64, craft_sim::Init)> = aig
            .latches()
            .iter()
            .enumerate()
            .map(|(k, l)| (k as u64, kernel_init(l.init)))
            .collect();
        // Level 0 holds the input rows, the register rows and one zero row (the constant and the
        // variables that are no node); a gate is one above its deepest fanin.
        let zero = ni + nr;
        let mut level = vec![0u32; n];
        let mut counts: Vec<u32> = vec![u32::try_from(zero + 1).unwrap_or(u32::MAX)];
        for v in 1..n {
            if let Some(Node::And(a, b)) = aig.node(v as u32) {
                let l = level[a.var() as usize].max(level[b.var() as usize]) + 1;
                level[v] = l;
                if counts.len() <= l as usize {
                    counts.resize(l as usize + 1, 0);
                }
                counts[l as usize] += 1;
            }
        }
        // The slot of every variable: gates level by level in variable order.
        let mut next: Vec<u32> = Vec::with_capacity(counts.len());
        let mut at = 0u32;
        for &c in &counts {
            next.push(at);
            at += c;
        }
        let mut slot = vec![zero as u32; n];
        let mut gates: Vec<u32> = vec![0; n.saturating_sub(zero + 1)];
        for v in 1..n {
            match aig.node(v as u32) {
                Some(Node::Input(i)) => slot[v] = i as u32,
                Some(Node::Latch(id)) => slot[v] = (ni + id.index()) as u32,
                Some(Node::And(..)) => {
                    let l = level[v] as usize;
                    slot[v] = next[l];
                    gates[next[l] as usize - zero - 1] = v as u32;
                    next[l] += 1;
                }
                None => {}
            }
        }
        drop(level);
        let edge = |l: Lit| Edge::new(Id::of_slot(slot[l.var() as usize] as usize), l.is_negated());
        let spec = |s: usize| match s.cmp(&zero) {
            std::cmp::Ordering::Less => Spec::Input,
            std::cmp::Ordering::Equal => Spec::Zero,
            std::cmp::Ordering::Greater => match aig.node(gates[s - zero - 1]) {
                Some(Node::And(a, b)) => Spec::And(edge(a), edge(b)),
                _ => Spec::Zero,
            },
        };
        let nexts: Vec<Edge> = aig.latches().iter().map(|l| edge(l.next)).collect();
        let seq =
            Seq::placed(&counts, spec, inputs, &regs, &nexts).unwrap_or_else(|e| panic!("{e}"));
        drop(gates);
        SimModel { seq, slot, hold }
    }

    /// The kernel model.
    #[must_use]
    pub fn seq(&self) -> &Seq {
        &self.seq
    }

    /// The number of rows of the kernel graph.
    #[must_use]
    pub fn nodes(&self) -> usize {
        self.seq.graph().len()
    }

    /// The row of variable `var` in `values`.
    #[must_use]
    pub fn row<'a>(&self, values: &'a Values, var: u32) -> &'a [u64] {
        values.row(self.slot[var as usize] as usize)
    }

    /// Word `w` of literal `l` (64 lanes).
    #[must_use]
    pub fn word(&self, values: &Values, l: Lit, w: usize) -> u64 {
        self.row(values, l.var())[w] ^ if l.is_negated() { !0 } else { 0 }
    }
}

fn kernel_init(i: Init) -> craft_sim::Init {
    match i {
        Init::Zero => craft_sim::Init::Zero,
        Init::One => craft_sim::Init::One,
        Init::Free => craft_sim::Init::Free,
    }
}

/// The seed of round `round`.
pub(crate) fn round_seed(seed: u64, round: u32) -> u64 {
    Rng::new(seed, "equiv-search.sim", TaskKey(u64::from(round))).next_u64()
}

/// The source of `rounds` rounds: word `r` of a run is round `r`.
#[must_use]
pub fn stimulus(rounds: u32, seed: u64) -> Stimulus<Counter> {
    // A reset input of the model is random like the others (no reset steps, every lane in the
    // minority): the simulations that do not hold the reset keep their words.
    let mut s = Stimulus::new(Counter::new(
        (0..rounds).map(|r| round_seed(seed, r)).collect(),
    ));
    s.minority = !0;
    s
}

/// What a sink of [`sample_run`] sees: the values of one step of a batch of rounds.
pub struct Step<'a> {
    model: &'a SimModel,
    values: &'a Values,
    /// The step (1 and later).
    pub step: usize,
    /// The index of the first round of the batch.
    pub first_round: usize,
}

impl Step<'_> {
    /// The words (rounds of 64 lanes) in the batch.
    #[must_use]
    pub fn words(&self) -> usize {
        self.values.words()
    }

    /// The row of variable `var`.
    #[must_use]
    pub fn row(&self, var: u32) -> &[u64] {
        self.model.row(self.values, var)
    }

    /// Word `w` of literal `l`.
    #[must_use]
    pub fn word(&self, l: Lit, w: usize) -> u64 {
        self.model.word(self.values, l, w)
    }
}

/// The two kinds of a run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunKind {
    /// The reset inputs are drawn at random in every step, like every other input.
    Random,
    /// The reset inputs are active in the reset steps and inactive after them, for the steps of
    /// the model's [`Hold`] (no run without one).
    Held,
}

/// Runs `rounds` rounds and calls `sink` on every sampled step (step 1 and later), once per batch of
/// rounds: `steps` steps of [`RunKind::Random`], or the steps of the [`Hold`] of the model for
/// [`RunKind::Held`], with words of its own (nothing for a model without one). A sink must not depend
/// on the order of the words of a step or on how the rounds are batched.
///
/// # Panics
/// When the values or the state cannot be allocated.
pub fn sample_run(
    model: &SimModel,
    rounds: u32,
    steps: u32,
    seed: u64,
    kind: RunKind,
    sink: impl FnMut(&Step<'_>),
) {
    match (kind, model.hold) {
        (RunKind::Random, _) => sample_with(
            model,
            &stimulus(rounds, seed),
            (rounds, steps, 1),
            VALUES_BUDGET,
            sink,
        ),
        (RunKind::Held, Some(h)) => sample_with(
            model,
            &held_stimulus(model, rounds, seed),
            (rounds, h.steps, 1),
            VALUES_BUDGET,
            sink,
        ),
        (RunKind::Held, None) => {}
    }
}

/// The trace of lane `lane` of round `round` of a run of [`sample_run`], for its first `steps`
/// steps: the values of that lane, for a replay.
#[must_use]
pub fn run_trace(
    model: &SimModel,
    seed: u64,
    kind: RunKind,
    (round, lane): (u32, u32),
    steps: usize,
) -> Trace {
    let stim = match kind {
        RunKind::Random => stimulus(round + 1, seed),
        RunKind::Held => held_stimulus(model, round + 1, seed),
    };
    let bits = stim.lane_bits(model.seq(), round as usize, lane, steps);
    Trace {
        init: bits.init,
        steps: bits.steps,
    }
}

/// Salt of the seed of the run with the reset held, so its words are not those of run 0.
const HELD_SALT: u64 = 0x4845_4C44_5245_5345;

/// The stimulus of run 1 of [`sample_run`] (and of the replay of one of its lanes): the reset
/// is active in the reset steps of every lane and inactive after them in every lane.
fn held_stimulus(model: &SimModel, rounds: u32, seed: u64) -> Stimulus<Counter> {
    let mut stim = stimulus(rounds, seed ^ HELD_SALT);
    if let Some(h) = model.hold {
        stim.reset_steps = h.reset_steps;
        stim.minority = 0;
    }
    stim
}

fn sample_with(
    model: &SimModel,
    stim: &Stimulus<Counter>,
    (rounds, steps, from): (u32, u32, usize),
    budget: usize,
    mut sink: impl FnMut(&Step<'_>),
) {
    if rounds == 0 || steps == 0 {
        return;
    }
    let batch = words_for(model.nodes(), rounds as usize, budget).min(BATCH_WORDS);
    let sched = Schedule {
        steps: steps as usize,
        sample_from: from,
    };
    let r = run(model.seq(), stim, sched, rounds as usize, batch, |t| {
        if let Tick::Step {
            step,
            first_word,
            values,
        } = t
        {
            sink(&Step {
                model,
                values,
                step,
                first_round: first_word,
            });
        }
        Flow::Go
    });
    if let Err(e) = r {
        panic!("simulation: {e}");
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "small test designs"
)]
mod tests {
    use super::*;
    use craft_model_aig::eval;

    /// A random AIG of 3 inputs, `nl` latches of every kind of reset, gates (with some duplicated
    /// shapes, so that there are equal nodes), and 3 bads.
    fn random_aig(case: u64, nl: usize) -> Aig {
        let mut rng = Rng::new(99, "sim-test", TaskKey(case));
        let mut b = Aig::builder();
        let mut lits = vec![Lit::TRUE];
        for i in 0..3 {
            lits.push(b.input(format!("i{i}")));
        }
        let mut ids = Vec::new();
        for i in 0..nl {
            let init = [Init::Zero, Init::One, Init::Free][rng.below(3) as usize];
            let id = b.latch(format!("l{i}"), init);
            lits.push(b.latch_lit(id));
            ids.push(id);
        }
        let pick = |rng: &mut Rng, lits: &[Lit]| {
            let l = lits[rng.below(lits.len() as u64) as usize];
            if rng.below(2) == 1 { !l } else { l }
        };
        for _ in 0..30 {
            let (x, y) = (pick(&mut rng, &lits), pick(&mut rng, &lits));
            lits.push(b.and(x, y));
            // The same function in another shape: `x & !(x & !y)`.
            let t = b.and(x, !y);
            lits.push(b.and(x, !t));
        }
        for &id in &ids {
            let nx = pick(&mut rng, &lits);
            b.set_next(id, nx);
        }
        // Two latches that take the same next state, and one that takes its complement.
        let nx = pick(&mut rng, &lits);
        let (p, q) = (b.latch("twin_a", Init::Zero), b.latch("twin_b", Init::Zero));
        let r = b.latch("twin_c", Init::One);
        b.set_next(p, nx);
        b.set_next(q, nx);
        b.set_next(r, !nx);
        for k in 0..3 {
            let l = pick(&mut rng, &lits);
            b.bad(format!("b{k}"), l);
        }
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn simulation_matches_trace_eval_on_random_aigs() {
        for case in 0..20u64 {
            let aig = random_aig(case, 4);
            let model = SimModel::new(&aig);
            let mut rows: Vec<Vec<u64>> = Vec::new();
            sample_with(&model, &stimulus(1, case), (1, 6, 0), VALUES_BUDGET, |st| {
                rows.push(
                    (0..=aig.num_vars())
                        .map(|v| st.row(v)[0])
                        .collect::<Vec<_>>(),
                );
            });
            assert_eq!(rows.len(), 6);
            for lane in [0u32, 1, 17, 63] {
                let ev = eval(
                    &aig,
                    &run_trace(&model, case, RunKind::Random, (0, lane), 6),
                );
                for (t, row) in rows.iter().enumerate() {
                    for v in 0..=aig.num_vars() {
                        let got = row[v as usize] >> lane & 1 == 1;
                        assert_eq!(
                            got,
                            ev.value(t, Lit::new(v, false)),
                            "case {case} v{v} t{t}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_stimulus_depends_on_the_seed_and_the_round() {
        let aig = random_aig(1, 4);
        let model = SimModel::new(&aig);
        let t = |seed, round| run_trace(&model, seed, RunKind::Random, (round, 3), 4);
        assert_eq!(t(1, 0), t(1, 0));
        assert_ne!(t(1, 0), t(2, 0));
        assert_ne!(t(1, 0), t(1, 1));
    }

    /// Every sampled word, by (round, step, variable), at a batch of `budget` bytes.
    fn words_at(model: &SimModel, n: u32, rounds: u32, budget: usize) -> Vec<u64> {
        let mut out = vec![0u64; rounds as usize * 5 * (n as usize + 1)];
        sample_with(model, &stimulus(rounds, 3), (rounds, 6, 1), budget, |st| {
            for w in 0..st.words() {
                for v in 0..=n {
                    let at =
                        ((st.first_round + w) * 5 + st.step - 1) * (n as usize + 1) + v as usize;
                    out[at] = st.row(v)[w];
                }
            }
        });
        out
    }

    #[test]
    fn the_words_do_not_depend_on_the_batch() {
        let aig = random_aig(5, 6);
        let model = SimModel::new(&aig);
        let n = aig.num_vars();
        let whole = words_at(&model, n, 5, VALUES_BUDGET);
        // One word per batch, and two.
        assert_eq!(words_at(&model, n, 5, 1), whole);
        assert_eq!(words_at(&model, n, 5, model.nodes() * 16), whole);
        assert!(whole.iter().any(|&w| w != 0));
    }

    /// A reset input `rst` (high), a 5-bit counter `b` loaded with 31 by the reset that counts
    /// down to 0 (the flush), four registers `m0..m3` that are 0 while it runs and then follow
    /// an input each, and two true constants: `z0` (0, `z0 & i0`) and `z1` (1, `z1 | i1`). No
    /// class of the flush is split by anything but the flush itself.
    fn flush_aig() -> (Aig, Vec<(String, u32)>) {
        let mut b = Aig::builder();
        let rst = b.input("rst");
        let ins: Vec<Lit> = (0..4).map(|k| b.input(format!("i{k}"))).collect();
        let bs: Vec<_> = (0..5)
            .map(|k| b.latch(format!("b{k}"), Init::One))
            .collect();
        let bl: Vec<Lit> = bs.iter().map(|&id| b.latch_lit(id)).collect();
        let or = |b: &mut craft_model_aig::AigBuilder, x: Lit, y: Lit| !b.and(!x, !y);
        let mut nz = Lit::FALSE;
        for &l in &bl {
            nz = or(&mut b, nz, l);
        }
        // Decrement: bit k flips when all the bits below are 0.
        let mut low_zero = Lit::TRUE;
        for (k, &id) in bs.iter().enumerate() {
            let flip = low_zero;
            let t1 = b.and(bl[k], !flip);
            let t2 = b.and(!bl[k], flip);
            let d = or(&mut b, t1, t2);
            let held = b.and(nz, d);
            let nx = or(&mut b, rst, held);
            b.set_next(id, nx);
            low_zero = b.and(low_zero, !bl[k]);
        }
        let mut names = Vec::new();
        for (k, id) in bs.iter().enumerate() {
            names.push((format!("b{k}"), b.latch_lit(*id).var()));
        }
        let go = b.and(!nz, !rst);
        for (k, &i) in ins.iter().enumerate() {
            let m = b.latch(format!("m{k}"), Init::Zero);
            let nx = b.and(go, i);
            b.set_next(m, nx);
            names.push((format!("m{k}"), b.latch_lit(m).var()));
        }
        let z0 = b.latch("z0", Init::Zero);
        let z0l = b.latch_lit(z0);
        let nx = b.and(z0l, ins[0]);
        b.set_next(z0, nx);
        let z1 = b.latch("z1", Init::One);
        let z1l = b.latch_lit(z1);
        let nx = or(&mut b, z1l, ins[1]);
        b.set_next(z1, nx);
        names.push(("z0".to_owned(), z0l.var()));
        names.push(("z1".to_owned(), z1l.var()));
        b.bad("p", z0l);
        (b.finish().unwrap_or_else(|e| panic!("{e}")), names)
    }

    fn hold(steps: u32) -> Hold {
        Hold {
            resets: vec![("rst".to_owned(), true)],
            reset_steps: 2,
            steps,
        }
    }

    /// The reset is drawn at random in one kind of run, and active in the reset steps and inactive after
    /// them in the other.
    #[test]
    fn the_two_kinds_of_a_run_differ_in_the_reset() {
        // `r` starts at 1 and takes the complement of the reset: 0 in every lane of run 1 from
        // step 1 on, in run 0 it is 1 where the reset of step 0 was low.
        let mut b = Aig::builder();
        let rst = b.input("rst");
        let r = b.latch("r", Init::One);
        b.set_next(r, !rst);
        let rl = b.latch_lit(r);
        b.bad("p", rl);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let model = SimModel::held(&aig, &hold(96));
        let rows = |kind| -> Vec<u64> {
            let mut out = Vec::new();
            sample_run(&model, 2, 8, 3, kind, |st| {
                out.extend(st.row(rl.var()).iter().copied());
            });
            out
        };
        let (a, b) = (rows(RunKind::Random), rows(RunKind::Held));
        assert_eq!(a.len(), 2 * 7, "a random run samples steps 1..8 of 2 words");
        assert_eq!(
            b.len(),
            2 * 95,
            "the held run samples steps 1..96 of 2 words"
        );
        assert!(a.iter().any(|&w| w != 0) && a.iter().any(|&w| w != !0));
        // In the held run, after the two reset steps, `r` is 1 (the reset is inactive).
        assert!(b[2 * 2..].iter().all(|&w| w == !0));
    }

    /// A lane of the held run replays: the trace made from its stimulus (the reset active in the reset
    /// steps of every lane, inactive after them in every lane) gives the values the simulation
    /// shows in that lane.
    #[test]
    fn a_lane_of_the_run_with_the_reset_held_replays() {
        let (aig, _) = flush_aig();
        let model = SimModel::held(&aig, &hold(40));
        let stim = held_stimulus(&model, 1, 3);
        let mut rows: Vec<Vec<u64>> = Vec::new();
        sample_with(&model, &stim, (1, 40, 0), VALUES_BUDGET, |st| {
            rows.push((0..=aig.num_vars()).map(|v| st.row(v)[0]).collect());
        });
        for lane in [0u32, 5, 55, 63] {
            let bits = stim.lane_bits(model.seq(), 0, lane, 40);
            let trace = Trace {
                init: bits.init,
                steps: bits.steps,
            };
            let ev = eval(&aig, &trace);
            for (t, row) in rows.iter().enumerate() {
                for v in 0..=aig.num_vars() {
                    assert_eq!(
                        row[v as usize] >> lane & 1 == 1,
                        ev.value(t, Lit::new(v, false)),
                        "lane {lane} v{v} t{t}"
                    );
                }
            }
            let rst: Vec<bool> = trace.steps.iter().map(|s| s[0]).collect();
            assert!(rst[0] && rst[1], "lane {lane}");
            assert!(rst[2..].iter().all(|r| !r), "lane {lane}");
        }
    }
}
