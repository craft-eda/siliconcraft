//! Runs of a [`Seq`]: batches of words, each stepped from its initial state.
//!
//! A run of `total` words is cut into batches of `batch` words (the last may be shorter). A
//! batch starts every register at its initial words, steps `steps` times, and shows the sink
//! the values of every step from `sample_from` on. Which lanes and steps run never depends on
//! the batch size: word `w` is the `w`-th word of the whole run, whatever batch it falls in, so
//! a sink that does not depend on the order of the words of a step sees the same data at any
//! batch size. Inputs are made on the fly by the [`Stimulus`], nothing grows with the steps.
//!
//! Memory: one [`Values`] (`nodes x batch x 8` bytes) and the state (`registers x batch x 8`),
//! at most two sizes of each; [`words_for`] picks the batch from a byte budget.

use std::collections::TryReserveError;

use crate::eval::Values;
use crate::seq::Seq;
use crate::stim::{Source, Stimulus};

/// Which steps a run takes and which it shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Schedule {
    /// The steps of every batch (step 0 is the first).
    pub steps: usize,
    /// The first step the sink sees.
    pub sample_from: usize,
}

/// What a sink answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    /// Go on.
    Go,
    /// End the run now.
    Stop,
}

/// What the sink sees.
#[derive(Clone, Copy, Debug)]
pub enum Tick<'a> {
    /// The values after a step.
    Step {
        /// The step.
        step: usize,
        /// The index of the first word of the batch among the words of the run.
        first_word: usize,
        /// The values of all rows.
        values: &'a Values,
    },
    /// A batch is done.
    End {
        /// The index of the first word of the batch.
        first_word: usize,
        /// The words in the batch.
        words: usize,
    },
}

/// The words per batch for `nodes` rows within `budget_bytes` of values, at least 1 and at most
/// `total`. The budget must not come from the host: the batch size only changes the grouping.
#[must_use]
pub fn words_for(nodes: usize, total: usize, budget_bytes: usize) -> usize {
    (budget_bytes / (nodes.max(1) * 8)).clamp(1, total.max(1))
}

/// Runs `total` words in batches of `batch`.
///
/// # Errors
/// The allocator's refusal for the values or the state.
pub fn run<S: Source>(
    seq: &Seq,
    stim: &Stimulus<S>,
    sched: Schedule,
    total: usize,
    batch: usize,
    mut sink: impl FnMut(Tick<'_>) -> Flow,
) -> Result<Flow, TryReserveError> {
    let batch = batch.max(1);
    let mut kept: Option<Values> = None;
    let mut state: Vec<u64> = Vec::new();
    let mut first = 0usize;
    while first < total {
        let words = batch.min(total - first);
        let values = match kept.take() {
            Some(v) if v.words() == words => v,
            _ => Values::try_new(seq.graph(), words)?,
        };
        let mut values = values;
        state.clear();
        state.try_reserve_exact(seq.regs().len() * words)?;
        state.resize(seq.regs().len() * words, 0);
        seq.init_state(&mut state, |r, w| {
            let reg = &seq.regs()[r];
            stim.init(reg.init, reg.key, first + w)
        });
        for step in 0..sched.steps {
            seq.step(&mut values, &mut state, |i, row| {
                let inp = &seq.inputs()[i];
                for (w, x) in row.iter_mut().enumerate() {
                    *x = stim.input(inp.role, inp.key, step, first + w);
                }
            });
            if step >= sched.sample_from
                && sink(Tick::Step {
                    step,
                    first_word: first,
                    values: &values,
                }) == Flow::Stop
            {
                return Ok(Flow::Stop);
            }
        }
        if sink(Tick::End {
            first_word: first,
            words,
        }) == Flow::Stop
        {
            return Ok(Flow::Stop);
        }
        kept = Some(values);
        first += words;
    }
    Ok(Flow::Go)
}
