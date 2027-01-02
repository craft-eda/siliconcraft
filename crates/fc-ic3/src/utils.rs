//! The counters and the random stream.
//!
//! The counters replace the statistics of `src/ic3/utils.rs` of rIC3 (BSD-3-Clause, see
//! `LICENSE-RIC3`) without times: nothing in the engine reads a clock.

/// A seeded stream (SplitMix64): the same seed gives the same choices on every machine.
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// True with probability `p` (in steps of 1/1024).
    pub(crate) fn chance(&mut self, p: f64) -> bool {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let threshold = (p * 1024.0) as u64;
        self.next_u64() % 1024 < threshold
    }

    /// Fisher-Yates.
    pub(crate) fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            #[allow(clippy::cast_possible_truncation)]
            let j = (self.next_u64() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// Counts of the work of one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistic {
    /// Calls of `mic`.
    pub num_mic: u64,
    /// Calls of `down` and `ctg_down`.
    pub num_down: u64,
    /// Relative induction queries made by them.
    pub num_down_sat: u64,
    /// Literals dropped by `mic`.
    pub mic_drop_success: u64,
    /// Literals kept by `mic`.
    pub mic_drop_fail: u64,
    /// Lemmas pushed by a counterexample to propagation.
    pub ctp_success: u64,
    /// Queries that found a state and that were lifted.
    pub num_lift: u64,
    /// Solvers renewed after many activation literals.
    pub num_renew: u64,
    /// Bad states found by the query of the predicate property.
    pub pred_bad: u64,
    /// Checks of an abstract path to an initial state.
    pub abs_cex: u64,
    /// Assumptions and next-state functions that were refined.
    pub abs_refine: u64,
    /// Internal signals in the state.
    pub num_inn: u64,
    /// Literals over an internal signal in the lemmas that were added.
    pub inn_lits: u64,
}
