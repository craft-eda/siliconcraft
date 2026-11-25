//! Checks on the x rails: how often the gold side is x.
//!
//! The cover AIG has one target per x check; a target is 1 when the gold value is known and 0
//! when it is x. [`x_rate`] runs random simulation of the cover from the initial state and
//! counts, per target, the sampled steps in which the target is 0. The count feeds the warning
//! that the gold side is x in more than the limit of the simulated steps.
//!
//! The result is a hint (untrusted): random inputs may reach x more or less often than the real
//! stimulus. A run is deterministic in the seed.
//!
//! Cost. Linear in `rounds * steps * size` (one pass over the AIG per step, 64 lanes at once),
//! plus one popcount per target and step.

use sc_equiv_aig::Aig;
use sc_kernel::for_chunks_mut;

use crate::simulate::{SimModel, sample_from};

/// Targets per task of the counting.
const CHUNK: usize = 1024;

/// Per target (bad property) of `cover`, in order: the number of sampled steps in which the
/// target is 0 and the number of steps sampled. Each of `rounds` runs simulates `steps` steps
/// in 64 lanes; step 0 (the reset step) is not sampled, so a run samples `steps - 1` steps
/// of 64 lanes each and the second number is `rounds * (steps - 1) * 64` (0 when `steps` is
/// less than 2).
#[must_use]
pub fn x_rate(cover: &Aig, rounds: u32, steps: u32, seed: u64) -> Vec<(u64, u64)> {
    x_rate_on(&SimModel::new(cover), cover, rounds, steps, seed)
}

/// [`x_rate`] on a model that the caller shares with other simulations of `cover`.
#[must_use]
pub fn x_rate_on(
    model: &SimModel,
    cover: &Aig,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Vec<(u64, u64)> {
    x_rate_from(model, cover, rounds, steps, seed, 1)
}

/// [`x_rate_on`] that samples the steps from `from` on (at least 1). The targets of the cover
/// are 0 in the reset phase (the comparison starts after it), so the run samples from its end:
/// a step of the phase is no step where the gold side is x.
#[must_use]
pub fn x_rate_from(
    model: &SimModel,
    cover: &Aig,
    rounds: u32,
    steps: u32,
    seed: u64,
    from: usize,
) -> Vec<(u64, u64)> {
    let targets: Vec<_> = cover.bads().iter().map(|(_, l)| *l).collect();
    let mut zeros = vec![0u64; targets.len()];
    let mut total = 0u64;
    sample_from(model, rounds, steps, seed, from.max(1), |st| {
        total += 64 * st.words() as u64;
        for_chunks_mut(&mut zeros, CHUNK, |start, chunk| {
            for (j, z) in chunk.iter_mut().enumerate() {
                let l = targets[start + j];
                for w in 0..st.words() {
                    *z += u64::from((!st.word(l, w)).count_ones());
                }
            }
        });
    });
    zeros.into_iter().map(|z| (z, total)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulate::lane_trace;
    use sc_equiv_aig::{Init, Lit};

    #[test]
    fn x_rate_counts_x_steps() {
        // q toggles from 0: steps 1..=4 see 1, 0, 1, 0. Target q is 0 in 2 of 4 steps, in all
        // 64 lanes of 3 rounds. The target `!q` is 0 in the other 2.
        let mut b = Aig::builder();
        let q = b.latch("q", Init::Zero);
        let l = b.latch_lit(q);
        b.set_next(q, !l);
        b.bad("q", l);
        b.bad("nq", !l);
        b.bad("one", Lit::TRUE);
        b.bad("zero", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = x_rate(&aig, 3, 5, 7);
        assert_eq!(r, vec![(384, 768), (384, 768), (0, 768), (768, 768)]);
        assert!(x_rate(&aig, 3, 1, 7).iter().all(|&(z, n)| z == 0 && n == 0));
    }

    #[test]
    fn x_rate_matches_trace_replay() {
        // Target = input a: count the zero steps lane by lane with the trace evaluation.
        let mut b = Aig::builder();
        let a = b.input("a");
        b.bad("a", a);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let (rounds, steps, seed) = (2, 6, 99);
        let mut zeros = 0;
        let model = SimModel::new(&aig);
        for r in 0..rounds {
            for lane in 0..64 {
                let ev =
                    sc_equiv_aig::eval(&aig, &lane_trace(&model, seed, r, steps as usize, lane));
                zeros += (1..steps as usize).filter(|&t| !ev.bad_at(0, t)).count() as u64;
            }
        }
        assert_eq!(x_rate(&aig, rounds, steps, seed), vec![(zeros, 2 * 5 * 64)]);
        assert!(zeros > 0 && zeros < 640);
    }

    #[test]
    fn x_rate_is_deterministic() {
        let mut b = Aig::builder();
        let (a, c) = (b.input("a"), b.input("c"));
        let g = b.and(a, c);
        b.bad("g", g);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let one = x_rate(&aig, 4, 8, 5);
        assert_eq!(one, x_rate(&aig, 4, 8, 5));
        assert_ne!(one, x_rate(&aig, 4, 8, 6));
    }
    /// A target that is 0 in the reset phase (steps 0 to 2) is no x: sampling from the end of
    /// the phase counts none, sampling from step 1 counts two steps in every lane.
    #[test]
    fn sampling_from_the_end_of_the_reset_phase_leaves_the_phase_out() {
        let mut b = Aig::builder();
        let p0 = b.latch("p0", Init::One);
        let p1 = b.latch("p1", Init::Zero);
        let p2 = b.latch("p2", Init::Zero);
        let (l0, l1, l2) = (b.latch_lit(p0), b.latch_lit(p1), b.latch_lit(p2));
        b.set_next(p0, Lit::FALSE);
        b.set_next(p1, l0);
        b.set_next(p2, l1);
        let none12 = b.and(!l1, !l2);
        let in_phase = !b.and(!l0, none12);
        b.bad("after", !in_phase);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let model = SimModel::new(&aig);
        assert_eq!(x_rate_from(&model, &aig, 2, 8, 1, 1), vec![(256, 7 * 128)]);
        assert_eq!(x_rate_from(&model, &aig, 2, 8, 1, 3), vec![(0, 5 * 128)]);
    }
}
