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
pub fn sample(
    model: &SimModel,
    rounds: u32,
    steps: u32,
    seed: u64,
    mut sink: impl FnMut(&Step<'_>),
) {
    if rounds == 0 || steps == 0 {
        return;
    }
    let stim = stimulus(rounds, seed);
    let batch = words_for(model.nodes(), rounds as usize, VALUES_BUDGET);
    let sched = Schedule {
        steps: steps as usize,
        sample_from: 1,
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
