//! One simulation of the step from reset: the trail of each register bit (for the map), and how
//! often each compared bit of gold is undefined.
//!
//! Both sides run on their own registers, the resets active in the reset phase and inactive after
//! it. An undefined bit of gold has a random value. The simulation is untrusted: its results are
//! guesses of the map, the x rate of the report, and which compared bits are known to be defined
//! somewhere.

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit};
use sc_equiv_model::step::Step;
use sc_equiv_search::simulate::{Hold, RunKind, SimModel, sample_run};

use super::graph::mix;

/// The steps after the reset phase, a value of our own.
const STEPS: u32 = 64;

/// What a register bit did in the samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Bit {
    /// A hash of its values relative to the first one.
    pub(super) shape: u64,
    /// Its first value.
    pub(super) first: bool,
    /// Whether it ever had another value.
    pub(super) changes: bool,
}

/// What every register bit did, by latch.
#[derive(Clone, Debug, Default)]
pub(super) struct Trail(Vec<Option<Bit>>);

impl Trail {
    /// The samples of the register bit of variable `v`; `None` without a sample.
    pub(super) fn of(&self, aig: &Aig, v: u32) -> Option<Bit> {
        match aig.node(v) {
            Some(Node::Latch(id)) => *self.0.get(id.index())?,
            _ => None,
        }
    }

    /// Adds one word of values of each register bit; `word` gives them by latch.
    fn add(&mut self, latch: usize, word: u64) {
        let b = self.0[latch].get_or_insert(Bit {
            shape: 0,
            first: word & 1 == 1,
            changes: false,
        });
        let x = if b.first { !word } else { word };
        b.changes |= x != 0;
        b.shape = mix(b.shape.rotate_left(5) ^ x);
    }
}

/// The samples of a run.
#[derive(Clone, Debug, Default)]
pub(super) struct Samples {
    pub(super) trail: Trail,
    /// For each compared bit the samples in which gold is undefined.
    pub(super) undefined: Vec<u64>,
    /// The samples of each compared bit.
    pub(super) total: u64,
}

/// Runs `rounds` rounds of 64 patterns.
pub(super) fn take(step: &Step, rounds: u32, reset_steps: u32, seed: u64) -> Samples {
    let steps = STEPS.saturating_add(reset_steps);
    let (model, kind) = if step.resets.is_empty() {
        (SimModel::new(&step.aig), RunKind::Random)
    } else {
        let hold = Hold {
            resets: step.resets.iter().map(|r| (r.0.clone(), r.1)).collect(),
            reset_steps: reset_steps as usize,
            steps,
        };
        (SimModel::held(&step.aig, &hold), RunKind::Held)
    };
    let latches = step.aig.latches();
    let mut trail = Trail(vec![None; latches.len()]);
    let mut undefined = vec![0u64; step.compares.len()];
    let mut total = 0;
    sample_run(&model, rounds, steps, seed, kind, |s| {
        if s.step < reset_steps as usize {
            return;
        }
        for (k, l) in latches.iter().enumerate() {
            for w in &s.row(l.var)[..s.words()] {
                trail.add(k, *w);
            }
        }
        for (n, c) in undefined.iter_mut().zip(&step.compares) {
            if c.undefined.is_const() {
                continue;
            }
            for w in 0..s.words() {
                *n += u64::from(s.word(c.undefined, w).count_ones());
            }
        }
        total += 64 * s.words() as u64;
    });
    for (n, c) in undefined.iter_mut().zip(&step.compares) {
        if c.undefined == Lit::TRUE {
            *n = total;
        }
    }
    Samples {
        trail,
        undefined,
        total,
    }
}
