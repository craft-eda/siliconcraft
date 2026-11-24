//! The simulation of the x sources of a dual-encoded model from reset (untrusted), on the
//! shared kernel `sc-sim`.
//!
//! It is the simulation behind `cargo xtask equiv gold-size --x-sources`: the reset inputs are
//! held at their active level for `reset_steps` steps and are inactive after them, every other
//! input is random, a free register starts at a random word, 64 lanes. After the reset phase,
//! per watched row it counts the steps in which some x literal was 1 in some lane, and it notes
//! the x latches that were 1 in some lane and step. A measurement, never a verdict.
//!
//! Memory: the kernel model of the AIG ([`crate::simulate`]), one word per node of values and one
//! word per latch of state. The sink works in chunks of rows and of latches in parallel.

use sc_equiv_aig::{Aig, Lit};
use sc_kernel::for_chunks_mut;
use sc_sim::{Counter, Flow, Schedule, Stimulus, Tick, run};

use crate::simulate::SimModel;

/// Rows or latches per task of the sink.
const CHUNK: usize = 1024;

/// What [`x_simulate`] found.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct XSimResult {
    /// Per watched row: the steps after the reset phase in which an x literal of the row was 1 in
    /// some lane, and the steps after the reset phase.
    pub row_steps: Vec<(u64, u64)>,
    /// Per x latch: whether it was 1 in some lane and step after the reset phase.
    pub x_ever: Vec<bool>,
}

/// Simulates `aig` for `steps` steps from reset. `watch[i]` are the x literals of row `i`,
/// `x_latches` the indices of the latches to follow, `resets` the inputs held at their active
/// level (name, active high) for `reset_steps` steps. The result depends on `seed` only.
///
/// # Panics
/// When the values or the state cannot be allocated.
#[must_use]
pub fn x_simulate(
    aig: &Aig,
    watch: &[Vec<Lit>],
    x_latches: &[usize],
    resets: &[(String, bool)],
    reset_steps: u32,
    steps: u32,
    seed: u64,
) -> XSimResult {
    let model = SimModel::with_resets(aig, resets);
    let mut stim = Stimulus::new(Counter::new(vec![seed]));
    stim.reset_steps = reset_steps as usize;
    let sched = Schedule {
        steps: steps as usize,
        sample_from: reset_steps as usize,
    };
    let mut out = XSimResult {
        row_steps: vec![(0, 0); watch.len()],
        x_ever: vec![false; x_latches.len()],
    };
    let r = run(model.seq(), &stim, sched, 1, 1, |t| {
        let Tick::Step { values, .. } = t else {
            return Flow::Go;
        };
        for_chunks_mut(&mut out.row_steps, CHUNK, |start, chunk| {
            for (j, row) in chunk.iter_mut().enumerate() {
                row.1 += 1;
                if watch[start + j]
                    .iter()
                    .any(|&l| model.word(values, l, 0) != 0)
                {
                    row.0 += 1;
                }
            }
        });
        for_chunks_mut(&mut out.x_ever, CHUNK, |start, chunk| {
            for (j, ever) in chunk.iter_mut().enumerate() {
                let q = values.row(model.seq().reg_slot(x_latches[start + j]));
                if q[0] != 0 {
                    *ever = true;
                }
            }
        });
        Flow::Go
    });
    if let Err(e) = r {
        panic!("simulation: {e}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_equiv_aig::Init;

    /// `xin` is a free input; `x` latches `xin`; `held` latches the reset input `rst`.
    #[test]
    fn rows_count_the_steps_with_an_x_and_x_latches_the_lanes_that_reached_one() {
        let mut b = Aig::builder();
        let rst = b.input("rst");
        let xin = b.input("xin");
        let x = b.latch("r.x", Init::Zero);
        let held = b.latch("held.x", Init::Zero);
        let never = b.latch("never.x", Init::Zero);
        b.set_next(x, xin);
        b.set_next(held, rst);
        b.set_next(never, Lit::FALSE);
        let (xl, hl) = (b.latch_lit(x), b.latch_lit(held));
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let resets = [("rst".to_owned(), true)];
        let r = x_simulate(
            &aig,
            &[vec![xl], vec![hl], vec![Lit::FALSE]],
            &[0, 1, 2],
            &resets,
            2,
            12,
            5,
        );
        // 10 steps after the reset phase; the free x is 1 in some lane almost always.
        assert_eq!(r.row_steps[0].1, 10);
        assert!(r.row_steps[0].0 >= 9, "{r:?}");
        // The reset is active in steps 0 and 1 only, so `held` is 1 in step 1 and 2 (at step 2
        // it holds the value of step 1), then 0: sampled from step 2, once.
        assert_eq!(r.row_steps[1], (1, 10));
        assert_eq!(r.row_steps[2], (0, 10));
        assert_eq!(r.x_ever, vec![true, true, false]);
        assert_eq!(
            r,
            x_simulate(
                &aig,
                &[vec![xl], vec![hl], vec![Lit::FALSE]],
                &[0, 1, 2],
                &resets,
                2,
                12,
                5
            )
        );
        let other = x_simulate(&aig, &[vec![xl]], &[0], &resets, 2, 12, 6);
        assert_eq!(other.row_steps[0].1, 10);
    }
}
