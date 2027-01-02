//! Ones and toggles per row, with the last lane carried from block to block.

use craft_kernel::{TASK_COST, for_chunks_mut};

use crate::eval::Values;

/// What one row has counted so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowCount {
    /// Lanes at 1.
    pub ones: u64,
    /// Lanes whose value differs from the lane before. The first lane of a run has none before
    /// it and is not counted.
    pub toggles: u64,
    /// The value of the last lane counted: 0 none yet, 1 zero, 2 one.
    last: u8,
}

/// Counts of every row of a [`Values`], over blocks of lanes that follow each other: lane `l`
/// of word `j` is cycle `64 j + l` of the block, and the first cycle of a block follows the
/// last cycle of the block before.
///
/// Memory: 24 bytes per row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    rows: Vec<RowCount>,
}

/// One row: adds its `valid` lanes to `rc`.
#[inline(always)]
pub(crate) fn count_row(row: &[u64], valid: usize, rc: &mut RowCount) {
    let nwords = valid.div_ceil(64);
    if nwords == 0 {
        return;
    }
    let first_carry = u64::from(rc.last == 2);
    let (mut ones, mut toggles) = (0u64, 0u64);
    for j in 0..nwords {
        let live = (valid - j * 64).min(64);
        let mask = if live == 64 {
            u64::MAX
        } else {
            (1u64 << live) - 1
        };
        let x = row[j] & mask;
        let carry = if j == 0 {
            first_carry
        } else {
            row[j - 1] >> 63
        };
        let mut t = (x ^ ((x << 1) | carry)) & mask;
        if j == 0 && rc.last == 0 {
            t &= !1;
        }
        ones += u64::from(x.count_ones());
        toggles += u64::from(t.count_ones());
    }
    let live = valid - (nwords - 1) * 64;
    rc.ones += ones;
    rc.toggles += toggles;
    rc.last = 1 + u8::from(row[nwords - 1] >> (live - 1) & 1 == 1);
}

impl RowCount {
    /// The value of the last lane counted, `None` when no lane was counted.
    #[must_use]
    pub fn last_value(&self) -> Option<bool> {
        match self.last {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }
}

impl Counts {
    /// Zero counts for `rows` rows.
    #[must_use]
    pub fn new(rows: usize) -> Counts {
        Counts {
            rows: vec![RowCount::default(); rows],
        }
    }

    /// [`Counts::new`] that reports a size that cannot be allocated instead of aborting.
    ///
    /// # Errors
    /// The allocator's refusal, or a capacity overflow.
    pub fn try_new(rows: usize) -> Result<Counts, std::collections::TryReserveError> {
        let mut v: Vec<RowCount> = Vec::new();
        v.try_reserve_exact(rows)?;
        v.resize(rows, RowCount::default());
        Ok(Counts { rows: v })
    }

    /// The count of a row.
    ///
    /// # Panics
    /// When `slot` is not a row.
    #[must_use]
    pub fn row(&self, slot: usize) -> RowCount {
        self.rows[slot]
    }

    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Adds the first `valid` lanes of every row of `values` (the lanes above, of the last word
    /// of a short block, are ignored), in parallel over rows. The counts are integers, so they
    /// are the same at any thread count and for any split of the lanes into blocks.
    ///
    /// # Panics
    /// When `values` has other rows than these counts, or `valid` is more than the lanes of a row.
    pub fn add(&mut self, values: &Values, valid: usize) {
        let w = values.words();
        assert_eq!(values.rows(), self.rows.len(), "counts of another graph");
        assert!(valid <= w * 64, "more lanes than a row has");
        let grain = (usize::try_from(TASK_COST).unwrap_or(usize::MAX)
            / (3 * valid.div_ceil(64)).max(1))
        .max(1);
        let data = values.as_slice();
        for_chunks_mut(&mut self.rows, grain, |start, chunk| {
            crate::simd::count(&data[start * w..], w, valid, chunk);
        });
    }
}
