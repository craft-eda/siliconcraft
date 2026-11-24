//! The random simulation of a miter AIG on the shared kernel `sc-sim` (untrusted).
//!
//! One [`SimModel`] is made per AIG ([`SimCache`] keeps it for the signature search, the excused
//! search, the cover rows and the replay of lanes of that AIG). Registers start at their reset
//! values (a free register at a random word), take their next-state literal each step and every
//! input is free: a word of the run is one round of 64 lanes, its seed is `round_seed`, so the
//! words depend on the seed only, never on the thread count or on how many rounds run at once
//! ([`sample`] batches them under a fixed budget).
//!
//! Memory. A model is the kernel graph (24 bytes per node) and one slot per variable (4 bytes),
//! 28 bytes per node, plus 16 per input and 24 per register. Its build is serial in one pass over
//! the variables to find the levels (inherently ordered: a level needs the levels of its fanins),
//! then [`Seq::placed`] fills the graph in parallel; the peak is the model plus 8 bytes per node
//! (the level of each variable and the gates by slot) until the build ends. A run holds
//! `nodes x W x 8` bytes of values, `W` at most [`VALUES_BUDGET`] over `nodes x 8` words, plus
//! `latches x W x 8` bytes of state. A sink that works per node (the signatures) holds tables of
//! one or two words per node, written in chunks of nodes in parallel.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variable numbers and input indices fit u32 and u64"
)]

use std::sync::{Arc, OnceLock};

#[cfg(test)]
use sc_equiv_aig::Trace;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit};
use sc_kernel::{Rng, TaskKey};
use sc_sim::{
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
/// budget), and the candidates of the search AIG 71 s, 77 s and 79 s. Like the budget, a
/// constant: it changes the grouping of the rounds, never the words.
pub const BATCH_WORDS: usize = 8;

/// The sequential model of an AIG on the kernel.
#[derive(Clone, Debug)]
pub struct SimModel {
    seq: Seq,
    /// The row of every variable (variable 0 and a variable that is no node are zero rows).
    slot: Vec<u32>,
}

impl SimModel {
    /// The model of `aig`: input `i` has key `i`, latch `k` key `k`, every input is free.
    ///
    /// # Panics
    /// When the AIG has more nodes than the kernel graph can name (`2^30`).
    #[must_use]
    pub fn new(aig: &Aig) -> SimModel {
        SimModel::with_resets(aig, &[])
    }

    /// [`SimModel::new`] where the inputs named in `resets` (name, active level high) are reset
    /// inputs of the kernel (see `sc_sim::Stimulus`).
    ///
    /// # Panics
    /// As [`SimModel::new`].
    #[must_use]
    pub fn with_resets(aig: &Aig, resets: &[(String, bool)]) -> SimModel {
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
        let regs: Vec<(u64, sc_sim::Init)> = aig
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

/// The [`SimModel`] of one AIG, made on first use and shared by every clone: the callers that
/// simulate the same AIG (the candidates, the excused search, the cover rows, the lanes of the
/// induction) take the same cache, so the model is built once. A cache must only be used with
/// one AIG (checked by the number of variables).
#[derive(Clone, Debug, Default)]
pub struct SimCache(Arc<OnceLock<SimModel>>);

impl SimCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> SimCache {
        SimCache::default()
    }

    /// The model of `aig`, built by the first call.
    ///
    /// # Panics
    /// In a debug build when the cache was filled for an AIG of another size.
    #[must_use]
    pub fn get(&self, aig: &Aig) -> &SimModel {
        let m = self.0.get_or_init(|| SimModel::new(aig));
        debug_assert_eq!(
            m.slot.len(),
            aig.num_vars() as usize + 1,
            "a SimCache serves one AIG"
        );
        m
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
    sink: impl FnMut(&Step<'_>),
) {
    sample_with(
        model,
        &stimulus(rounds, seed),
        rounds,
        steps,
        from,
        budget,
        sink,
    );
}

/// One round whose word has the seed `seed` itself (no derivation of a round seed), for the
/// steps from `from`: the stimulus of a diagnostic tool that keeps its own seed.
///
/// # Panics
/// When the values or the state cannot be allocated.
pub fn sample_raw(
    model: &SimModel,
    steps: u32,
    seed: u64,
    from: usize,
    sink: impl FnMut(&Step<'_>),
) {
    let stim = Stimulus::new(Counter::new(vec![seed]));
    sample_with(model, &stim, 1, steps, from, VALUES_BUDGET, sink);
}

fn sample_with(
    model: &SimModel,
    stim: &Stimulus<Counter>,
    rounds: u32,
    steps: u32,
    from: usize,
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
#[cfg(test)]
#[must_use]
pub(crate) fn lane_trace(
    model: &SimModel,
    seed: u64,
    round: u32,
    steps: usize,
    lane: u32,
) -> Trace {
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
    use sc_equiv_aig::eval;

    /// A random AIG of 3 inputs, 4 to 8 latches of every kind of reset, gates (with some
    /// duplicated shapes, so that there are equal nodes), and 3 bads.
    pub(crate) fn random_aig(case: u64, nl: usize) -> Aig {
        random_aig_sized(case, nl, 30)
    }

    /// [`random_aig`] with `ng` pairs of gates: more than a chunk of nodes of the parallel sinks.
    pub(crate) fn random_aig_sized(case: u64, nl: usize, ng: usize) -> Aig {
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
        for _ in 0..ng {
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

    /// Chunks of nodes above the first (the sinks work in chunks of 2048 nodes): the candidates
    /// of a run with the default chunk equal those of a run with one chunk (a bug in the offset of
    /// a chunk changes them, at any thread count), and the sinks do not depend on the thread
    /// count.
    #[test]
    fn the_sinks_give_the_same_result_at_any_thread_count_beyond_one_chunk() {
        use sc_kernel::run_at;
        let aig = random_aig_sized(2, 2500, 5000);
        assert!(aig.num_vars() > 4 * 2048);
        let model = SimModel::new(&aig);
        let vars: Vec<u32> = aig.latches().iter().map(|l| l.var).take(1200).collect();
        let go = || {
            (
                crate::signature::candidates_on(
                    &model,
                    &aig,
                    &sc_equiv_aig::RailMap::new(),
                    3,
                    6,
                    4,
                    crate::signature::SimScope::Nodes,
                ),
                crate::xrate::x_rate_on(&model, &aig, 3, 6, 4),
                crate::cover::sample_rows(
                    &model,
                    &sc_equiv_aig::RailMap::new(),
                    &vars,
                    &crate::cover::Simulation {
                        rounds: 2,
                        steps: 4,
                        seed: 4,
                    },
                ),
            )
        };
        let one = run_at(1, go).unwrap_or_else(|e| panic!("{}", e.message));
        assert!(one.0.len() > 100, "{}", one.0.len());
        let whole = crate::signature::candidates_chunked(
            &model,
            &aig,
            &sc_equiv_aig::RailMap::new(),
            3,
            6,
            4,
            crate::signature::SimScope::Nodes,
            usize::MAX,
        );
        assert!(whole == one.0, "one chunk against the default chunk");
        for threads in [4, 16] {
            let n = run_at(threads, go).unwrap_or_else(|e| panic!("{}", e.message));
            assert!(n == one, "threads {threads}");
        }
    }
}
