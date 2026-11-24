//! The random simulation of a miter AIG on the shared kernel `sc-sim` (untrusted).
//!
//! One [`SimModel`] is made per AIG and shared by every user of that AIG (the signature search,
//! the excused search, the cover rows, the x rate and the replay of lanes). Registers start at
//! their reset values (a free register at a random word), take their next-state literal each
//! step and every input is free: a word of the run is one round of 64 lanes, its seed is
//! [`round_seed`], so the words depend on the seed only, never on the thread count or on how
//! many rounds run at once ([`sample`] batches them under a fixed budget).
//!
//! Memory of a run: the kernel graph (24 bytes per node plus the tables, none here) and
//! `nodes x W x 8` bytes of values with `W` at most [`VALUES_BUDGET`] over `nodes x 8` words,
//! plus `latches x W x 8` bytes of state. A sink that works per node (the signatures) holds its
//! own tables of one or two words per node, written in chunks of nodes in parallel.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variable numbers and input indices fit u32 and u64"
)]

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, Trace};
use sc_kernel::{Rng, TaskKey};
use sc_sim::{
    Counter, Edge, Flow, Input, Role, Schedule, Seq, SeqBuilder, Stimulus, Tick, Values, run,
    words_for,
};

/// The most bytes of kernel values a run holds: the rounds are grouped into batches of words
/// that fit. A constant, so the grouping is the same on every host; it only changes how the
/// rounds are grouped, never which lanes and steps run.
pub const VALUES_BUDGET: usize = 256 << 20;

/// The sequential model of an AIG on the kernel.
#[derive(Clone, Debug)]
pub struct SimModel {
    seq: Seq,
    /// The row of every variable (variable 0 is the constant, a row of zeros).
    slot: Vec<u32>,
}

impl SimModel {
    /// The model of `aig`: input `i` has key `i`, latch `k` key `k`, every input is free. One
    /// serial pass over the variables (the sort of the kernel builder), made once per AIG.
    ///
    /// # Panics
    /// When the AIG has more nodes than the kernel graph can name (`2^30`).
    #[must_use]
    pub fn new(aig: &Aig) -> SimModel {
        let inputs: Vec<Input> = (0..aig.num_inputs())
            .map(|i| Input {
                key: i as u64,
                role: Role::Free,
            })
            .collect();
        let regs: Vec<(u64, Init)> = aig
            .latches()
            .iter()
            .enumerate()
            .map(|(k, l)| (k as u64, l.init))
            .collect();
        let mut b = SeqBuilder::new(
            inputs,
            regs.iter().map(|&(k, i)| (k, kernel_init(i))).collect(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let n = aig.num_vars() as usize + 1;
        let mut edge: Vec<Edge> = Vec::with_capacity(n);
        edge.push(b.zero());
        let of = |edge: &[Edge], l: Lit| {
            let e = edge[l.var() as usize];
            Edge::new(e.id(), l.is_negated())
        };
        for v in 1..n {
            let e = match aig.node(v as u32) {
                Some(Node::Input(i)) => b.input(i),
                Some(Node::Latch(id)) => b.reg(id.index()),
                Some(Node::And(x, y)) => b
                    .and(of(&edge, x), of(&edge, y))
                    .unwrap_or_else(|e| panic!("{e}")),
                None => b.zero(),
            };
            edge.push(e);
        }
        let next: Vec<Edge> = aig.latches().iter().map(|l| of(&edge, l.next)).collect();
        let seq = b.finish(&next);
        let slot = edge
            .iter()
            .map(|e| u32::try_from(seq.graph().slot(e.id())).unwrap_or(u32::MAX))
            .collect();
        SimModel { seq, slot }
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

fn kernel_init(i: Init) -> sc_sim::Init {
    match i {
        Init::Zero => sc_sim::Init::Zero,
        Init::One => sc_sim::Init::One,
        Init::Free => sc_sim::Init::Free,
    }
}

/// The seed of round `round`.
pub(crate) fn round_seed(seed: u64, round: u32) -> u64 {
    Rng::new(seed, "equiv-search.sim", TaskKey(u64::from(round))).next_u64()
}

/// The source of `rounds` rounds: word `r` of a run is round `r`.
#[must_use]
pub fn stimulus(rounds: u32, seed: u64) -> Stimulus<Counter> {
    Stimulus::new(Counter::new(
        (0..rounds).map(|r| round_seed(seed, r)).collect(),
    ))
}

/// What a sink of [`sample`] sees: the values of one step of a batch of rounds.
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

/// Runs `rounds` rounds of `steps` steps and calls `sink` on every sampled step (step 1 and
/// later), once per batch of rounds. A sink must not depend on the order of the words of a
/// step or on how the rounds are batched, except through a signature that folds them in a fixed
/// order (equal nodes fold equally). A round that is a lane does not read another.
///
/// # Panics
/// When the values or the state cannot be allocated.
pub fn sample(model: &SimModel, rounds: u32, steps: u32, seed: u64, sink: impl FnMut(&Step<'_>)) {
    sample_from(model, rounds, steps, seed, 1, sink);
}

/// [`sample`] that shows the steps from `from` on.
///
/// # Panics
/// When the values or the state cannot be allocated.
pub fn sample_from(
    model: &SimModel,
    rounds: u32,
    steps: u32,
    seed: u64,
    from: usize,
    sink: impl FnMut(&Step<'_>),
) {
    sample_budget(model, rounds, steps, seed, from, VALUES_BUDGET, sink);
}

/// [`sample_from`] with the bytes of values of one batch given (tests make it small to run one
/// round at a time).
pub(crate) fn sample_budget(
    model: &SimModel,
    rounds: u32,
    steps: u32,
    seed: u64,
    from: usize,
    budget: usize,
    mut sink: impl FnMut(&Step<'_>),
) {
    if rounds == 0 || steps == 0 {
        return;
    }
    let stim = stimulus(rounds, seed);
    let batch = words_for(model.nodes(), rounds as usize, budget);
    let sched = Schedule {
        steps: steps as usize,
        sample_from: from,
    };
    let r = run(model.seq(), &stim, sched, rounds as usize, batch, |t| {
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

/// The trace of lane `lane` of one run whose word has the seed `seed` itself (no round
/// derivation): the stimulus of a test that wants a trace of its own.
#[cfg(test)]
#[must_use]
pub fn lane_trace_raw(model: &SimModel, seed: u64, steps: usize, lane: u32) -> Trace {
    let stim = Stimulus::new(Counter::new(vec![seed]));
    let bits = stim.lane_bits(model.seq(), 0, lane, steps);
    Trace {
        init: bits.init,
        steps: bits.steps,
    }
}

/// The trace of lane `lane` of round `round`: the same values as that lane of the simulation,
/// in the form the trace evaluation of `sc-equiv-aig` reads.
#[must_use]
pub fn lane_trace(model: &SimModel, seed: u64, round: u32, steps: usize, lane: u32) -> Trace {
    let stim = stimulus(round + 1, seed);
    let bits = stim.lane_bits(model.seq(), round as usize, lane, steps);
    Trace {
        init: bits.init,
        steps: bits.steps,
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "small test designs"
)]
pub(crate) mod tests {
    use super::*;
    use crate::excused::{excused_on, tests::valid_pipe_twins};
    use crate::signature::{SimScope, candidates_in};
    use crate::{legacy, xrate};
    use sc_equiv_aig::{RailMap, eval};

    /// A random AIG of 3 inputs, 4 to 8 latches of every kind of reset, gates (with some
    /// duplicated shapes, so that there are equal nodes), and 3 bads.
    pub(crate) fn random_aig(case: u64, nl: usize) -> Aig {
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
            sample_from(&model, 1, 6, round_seed_of(case), 0, |st| {
                rows.push(
                    (0..=aig.num_vars())
                        .map(|v| st.row(v)[0])
                        .collect::<Vec<_>>(),
                );
            });
            assert_eq!(rows.len(), 6);
            for lane in [0u32, 1, 17, 63] {
                let ev = eval(&aig, &lane_trace(&model, round_seed_of(case), 0, 6, lane));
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

    /// The seed whose first round seed is `case` (any fixed mapping works: the trace and the
    /// run use the same function).
    fn round_seed_of(case: u64) -> u64 {
        case
    }

    #[test]
    fn the_stimulus_depends_on_the_seed_and_the_round() {
        let aig = random_aig(1, 4);
        let model = SimModel::new(&aig);
        let t = |seed, round| lane_trace(&model, seed, round, 4, 3);
        assert_eq!(t(1, 0), t(1, 0));
        assert_ne!(t(1, 0), t(2, 0));
        assert_ne!(t(1, 0), t(1, 1));
    }

    /// Every sampled word, by (round, step, variable), at a batch of `budget` bytes.
    fn words_at(model: &SimModel, n: u32, rounds: u32, budget: usize) -> Vec<u64> {
        let mut out = vec![0u64; rounds as usize * 5 * (n as usize + 1)];
        sample_budget(model, rounds, 6, 3, 1, budget, |st| {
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

    #[test]
    fn candidates_equal_the_old_simulation() {
        let mut total = 0;
        let mut with_const = 0;
        for case in 0..12u64 {
            let aig = random_aig(case, 4 + (case % 5) as usize);
            // An x rail: the second latch is the x literal of the first and of the third.
            let mut rails = RailMap::new();
            if case % 2 == 1 {
                let l: Vec<Lit> = aig
                    .latches()
                    .iter()
                    .map(|l| Lit::new(l.var, false))
                    .collect();
                rails.insert(l[0], l[1]);
                rails.insert(l[2], l[1]);
                rails.insert(l[3], l[3 + (case % 3) as usize]);
            }
            for (rounds, steps) in [(1, 2), (3, 6), (8, 16)] {
                for scope in [SimScope::Latches, SimScope::Cones, SimScope::Nodes] {
                    let new = candidates_in(&aig, &rails, rounds, steps, 7 + case, scope);
                    let old = legacy::search(&aig, &rails, rounds, steps, 7 + case, scope);
                    assert_eq!(
                        new, old,
                        "case {case} rounds {rounds} steps {steps} {scope:?}"
                    );
                    total += new.len();
                    with_const += new
                        .iter()
                        .filter(|c| matches!(c, crate::candidate::Candidate::Const(..)))
                        .count();
                }
            }
        }
        assert!(total > 100 && with_const > 10, "{total} {with_const}");
    }

    #[test]
    fn the_excused_search_equals_the_old_simulation() {
        for twins in [2usize, 40] {
            let (aig, names, _, _) = valid_pipe_twins(twins);
            let model = SimModel::new(&aig);
            for (rounds, steps, seed) in [(8, 16, 7), (3, 6, 1), (5, 9, 4)] {
                let rails = RailMap::new();
                let new = excused_on(&model, &aig, &names, &rails, rounds, steps, seed);
                let old = legacy::excused_search(&aig, &names, &rails, rounds, steps, seed);
                assert_eq!(new, old, "twins {twins} rounds {rounds} steps {steps}");
            }
        }
        let (aig, names, _, _) = valid_pipe_twins(2);
        let new = excused_on(
            &SimModel::new(&aig),
            &aig,
            &names,
            &RailMap::new(),
            8,
            16,
            7,
        );
        assert!(new.candidates.len() > 1, "{:?}", new.candidates);
    }

    #[test]
    fn the_x_rate_equals_the_old_simulation() {
        for case in 0..8u64 {
            let aig = random_aig(case, 5);
            for (rounds, steps) in [(1, 1), (1, 2), (3, 6), (8, 16)] {
                let new = xrate::x_rate(&aig, rounds, steps, 9 + case);
                let old = legacy::x_rate(&aig, rounds, steps, 9 + case);
                assert_eq!(new, old, "case {case} rounds {rounds} steps {steps}");
            }
        }
        let aig = random_aig(3, 5);
        assert!(xrate::x_rate(&aig, 3, 6, 1).iter().any(|&(z, _)| z > 0));
    }

    #[test]
    fn the_cover_rows_equal_the_old_simulation_as_sets_of_lanes() {
        for case in 0..6u64 {
            let aig = random_aig(case, 6);
            let model = SimModel::new(&aig);
            let vars: Vec<u32> = aig.latches().iter().map(|l| l.var).take(5).collect();
            let mut rails = RailMap::new();
            rails.insert(Lit::new(vars[0], false), Lit::new(vars[1], false));
            let sim = crate::cover::Simulation {
                rounds: 3,
                steps: 6,
                seed: 5 + case,
            };
            let new = crate::cover::sample_rows(&model, &rails, &vars, &sim);
            let old = legacy::cover_rows(&aig, &rails, &vars, sim.rounds, sim.steps, sim.seed);
            // The rows are words of lanes; as a multiset of columns (the same lane of every
            // latch) they are the old rows, and the clauses (which ask whether some lane has
            // every row at 1) follow from the columns.
            let columns = |rows: &[(Vec<u64>, Vec<u64>)]| {
                let n = rows[0].0.len();
                let mut cols: Vec<Vec<(bool, bool)>> = Vec::new();
                for w in 0..n {
                    for lane in 0..64 {
                        cols.push(
                            rows.iter()
                                .map(|(t, f)| (t[w] >> lane & 1 == 1, f[w] >> lane & 1 == 1))
                                .collect(),
                        );
                    }
                }
                cols.sort();
                cols
            };
            assert_eq!(columns(&new), columns(&old), "case {case}");
        }
    }
}
