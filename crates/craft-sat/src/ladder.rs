//! The escalation of an open call: the budget doubles from one round to the next while the
//! allowance lasts (`check.escalation_conflicts`).
//!
//! One rule for every caller (the sweep of `craft-prove`, the final adder of a counter tree and the
//! register correspondence of `sc-synth`): the budget of a rung is [`ESCALATE_FACTOR`] times the
//! one before, and a rung is asked only when it fits in what is left. Doubling keeps the
//! conflicts of all rungs of a call below twice those of its last rung, so a call costs at most
//! about four times the conflicts it needs (Kuehlmann et al. 2002, p. 1389). A caller charges the
//! allowance either by what its calls used ([`Ladder::charge`]) or, when the answers must not
//! depend on the order of the calls, by the whole budget of every call of the rung
//! ([`Ladder::next`]).

use crate::solver::Budget;

/// The factor by which the budget of a call grows from one rung to the next.
pub const ESCALATE_FACTOR: u64 = 2;

/// The rungs of one escalation and the allowance that is left.
#[derive(Clone, Copy, Debug)]
pub struct Ladder {
    budget: u64,
    left: u64,
}

impl Ladder {
    /// A ladder whose first rung is above `first` conflicts, with `allowance` conflicts in total.
    #[must_use]
    pub const fn new(first: u64, allowance: u64) -> Ladder {
        Ladder {
            budget: first,
            left: allowance,
        }
    }

    /// The conflicts that are left.
    #[must_use]
    pub const fn left(&self) -> u64 {
        self.left
    }

    /// Goes up one rung and gives its budget.
    pub fn double(&mut self) -> u64 {
        self.budget = self.budget.saturating_mul(ESCALATE_FACTOR);
        self.budget
    }

    /// Whether `calls` calls of the current rung fit in what is left.
    #[must_use]
    pub fn fits(&self, calls: u64) -> bool {
        self.budget.saturating_mul(calls) <= self.left
    }

    /// Takes `spent` conflicts out of the allowance.
    pub fn charge(&mut self, spent: u64) {
        self.left = self.left.saturating_sub(spent);
    }

    /// The next rung for `open` calls, all or nothing: its budget, with `open` times that budget
    /// taken out of the allowance, or `None` when `open` is 0 or the rung does not fit.
    pub fn next(&mut self, open: usize) -> Option<Budget> {
        let open = open as u64;
        let budget = self.budget.saturating_mul(ESCALATE_FACTOR);
        let cost = budget.saturating_mul(open);
        if open == 0 || cost > self.left {
            return None;
        }
        self.budget = budget;
        self.left -= cost;
        Some(Budget::conflicts(budget))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_doubles_and_stops_when_the_allowance_is_spent() {
        let mut l = Ladder::new(10, 20 * 2 + 40 * 2);
        assert_eq!(l.next(2), Some(Budget::conflicts(20)));
        assert_eq!(l.next(2), Some(Budget::conflicts(40)));
        assert_eq!(l.next(2), None, "80 x 2 is more than is left");
        assert_eq!(l.next(0), None);
    }

    #[test]
    fn a_rung_is_charged_by_what_its_calls_used() {
        let mut l = Ladder::new(8, 100);
        assert_eq!(l.double(), 16);
        assert!(l.fits(6));
        assert!(!l.fits(7));
        l.charge(30);
        assert_eq!(l.left(), 70);
        assert_eq!(l.double(), 32);
        assert!(l.fits(2));
        assert!(!l.fits(3));
        l.charge(1000);
        assert_eq!(l.left(), 0);
    }

    #[test]
    fn a_first_rung_of_zero_never_fits_a_positive_budget() {
        let mut l = Ladder::new(0, 5);
        assert_eq!(l.double(), 0);
        assert_eq!(l.next(1), Some(Budget::conflicts(0)));
    }
}
