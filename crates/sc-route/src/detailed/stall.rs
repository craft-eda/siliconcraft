//! The stall rule of the repair: a run that cannot be routed stops when a whole block of rows
//! brings no progress (`route.detailed.stall_violations`, `route.detailed.stall_share`).
//!
//! A rule of ours, not of the published router. A block is the rows from one row that rips up
//! every net (mode `All`, rows 17, 25, ... of `strategy::TABLE`) to the row before the next; the
//! ends of the blocks come from the table. After the last row of a block the least count of all
//! rows so far, `B`, is compared with `P`, the least count at the end of the block before. The
//! repair stops when `B` is at least the floor and the fall `P - B` is below the share of `P`.
//! The rule reads the counts of the rows only, never time, so a run gives the same result at any
//! thread count, and the counts are in the saved rows (`Carried::history`), so a resumed run
//! stops at the row of the run that saved the file.

use super::strategy::{ROWS, RipUp, TABLE};

/// The two knobs of the rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StallRule {
    /// The least count of violations the rule acts at; 0 switches the rule off.
    pub violations: u64,
    /// The share of `P` the best count must fall by over a block for the repair to go on.
    pub share: f64,
}

impl StallRule {
    /// The rule switched off.
    pub const OFF: Self = Self {
        violations: 0,
        share: 0.0,
    };
}

/// A stall found after a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stall {
    /// The last row of the block, where the rule fired.
    pub row: u32,
    /// The least count of all rows so far.
    pub best: u64,
    /// The least count at the end of the block before.
    pub before: u64,
}

/// The last rows of the blocks, ascending: the rows of the repair (from row 3 on, after the
/// first passes) whose next row rips up every net. Derived from the table.
pub fn block_ends() -> impl Iterator<Item = u32> {
    (3..ROWS - 1)
        .filter(|&r| TABLE[r + 1].mode == RipUp::All)
        .map(|r| r as u32)
}

/// The decision after the last row of `history` (the violation count of each row, row 0 first):
/// `Some` when the rule says stop. A pure function of the counts.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "violation counts are far below 2^52, so the share compares exactly"
)]
pub fn check(history: &[u64], rule: &StallRule) -> Option<Stall> {
    if rule.violations == 0 || history.is_empty() {
        return None;
    }
    let row = (history.len() - 1) as u32;
    let ends: Vec<u32> = block_ends().collect();
    let at = ends.iter().position(|&e| e == row)?;
    // The first end has no block before it: it only gives `P` for the next check.
    let prev = *ends.get(at.checked_sub(1)?)?;
    let least = |upto: u32| history[..=upto as usize].iter().copied().min();
    let (best, before) = (least(row)?, least(prev)?);
    let fall = before.saturating_sub(best);
    (best >= rule.violations && (fall as f64) < rule.share * before as f64).then_some(Stall {
        row,
        best,
        before,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: StallRule = StallRule {
        violations: 1000,
        share: 0.05,
    };

    /// A history of `rows` rows where row `r` has `f(r)` violations.
    fn hist(rows: u32, f: impl Fn(u32) -> u64) -> Vec<u64> {
        (0..rows).map(f).collect()
    }

    #[test]
    fn the_block_ends_come_from_the_table() {
        let e: Vec<u32> = block_ends().collect();
        assert_eq!(e, [16, 24, 32, 40, 48, 56]);
    }

    #[test]
    fn a_stuck_run_stops_after_row_32() {
        // The best count goes 7057 to 7037 from row 24 to row 32.
        let h = hist(33, |r| match r {
            0..=16 => 9000 - u64::from(r),
            17..=24 => 7057,
            _ => 7037,
        });
        // Row 24 compares with row 16 (8984): a fall of 21 %, the run goes on.
        assert_eq!(check(&h[..25], &RULE), None);
        let s = check(&h, &RULE).expect("stalls at row 32");
        assert_eq!((s.row, s.best, s.before), (32, 7037, 7057));
    }

    #[test]
    fn slow_progress_above_the_share_goes_on() {
        // 5000 to 4700 is a fall of 6 %.
        let h = hist(33, |r| if r <= 24 { 5000 } else { 4700 });
        assert_eq!(check(&h, &RULE), None);
    }

    #[test]
    fn a_flat_run_below_the_floor_goes_on() {
        let h = hist(33, |_| 400);
        assert_eq!(check(&h, &RULE), None);
        assert_eq!(check(&h[..25], &RULE), None);
    }

    #[test]
    fn the_floor_is_reached_at_exactly_its_value() {
        let flat = |n: u64| hist(25, move |_| n);
        assert_eq!(check(&flat(1000), &RULE).map(|s| s.row), Some(24));
        assert_eq!(check(&flat(999), &RULE), None);
    }

    #[test]
    fn the_share_is_a_strict_boundary() {
        let rule = StallRule {
            violations: 1,
            share: 0.5,
        };
        // P 2000, B 1000: the fall is exactly half of P, so the run goes on.
        let h = hist(25, |r| if r <= 16 { 2000 } else { 1000 });
        assert_eq!(check(&h, &rule), None);
        // B 1001: the fall is below half of P, so it stops.
        let h = hist(25, |r| if r <= 16 { 2000 } else { 1001 });
        assert_eq!(check(&h, &rule).map(|s| s.best), Some(1001));
    }

    #[test]
    fn no_check_before_row_24() {
        let h = hist(60, |_| 5000);
        for n in 1..=24 {
            assert_eq!(check(&h[..n], &RULE), None, "{n} rows");
        }
        assert_eq!(check(&h[..25], &RULE).map(|s| s.row), Some(24));
        // Rows between two block ends are not checked.
        assert_eq!(check(&h[..30], &RULE), None);
    }

    #[test]
    fn zero_switches_the_rule_off() {
        let off = StallRule {
            violations: 0,
            share: 0.05,
        };
        assert_eq!(check(&hist(33, |_| 5000), &off), None);
        assert_eq!(check(&hist(25, |_| 5000), &StallRule::OFF), None);
    }

    #[test]
    fn the_best_of_all_rows_counts_and_not_the_last() {
        // A row before the first block end had the least count; the last row is worse.
        let h = hist(25, |r| match r {
            3 => 3000,
            24 => 9000,
            _ => 5000,
        });
        let s = check(&h, &RULE).expect("stall");
        assert_eq!((s.best, s.before), (3000, 3000));
    }
}
