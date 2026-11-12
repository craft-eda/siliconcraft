//! One kind of request of a panel model: at most one is on its way, and after a failure the next
//! waits for a time that doubles with each failure in a row. The models of the clock tree and of
//! the rule check panels ask through it.

/// One kind of request.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slot {
    /// A request is on its way.
    pub inflight: bool,
    /// The next request waits until this time.
    pub not_before: f64,
    streak: u32,
}

impl Slot {
    /// A request may leave at `now`.
    #[must_use]
    pub fn ready(&self, now: f64) -> bool {
        !self.inflight && now >= self.not_before
    }

    /// The request answered.
    pub fn ok(&mut self) {
        self.inflight = false;
        self.streak = 0;
    }

    /// The request failed at `now`: the next waits `base`, doubling with each failure in a row up
    /// to eight times, never more than `max`.
    pub fn fail(&mut self, now: f64, base: f64, max: f64) {
        self.inflight = false;
        self.streak = self.streak.saturating_add(1);
        let wait = base * f64::from(1_u32 << (self.streak - 1).min(3));
        self.not_before = now + wait.min(max);
    }

    /// The answer says to ask again after `wait` seconds.
    pub fn later(&mut self, now: f64, wait: f64) {
        self.inflight = false;
        self.not_before = now + wait;
    }

    /// A request waits for its time after `now`.
    #[must_use]
    pub fn waiting(&self, now: f64) -> bool {
        !self.inflight && self.not_before > now
    }
}

/// Counts the selections of every panel: the one with the highest number owns the Properties dock
/// and the selection slot of the status bar (the last thing selected).
static SELECTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The number of a new selection, above every number given before.
#[must_use]
pub fn next_selection() -> u64 {
    SELECTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_waits_longer_each_time_and_an_answer_resets_it() {
        let mut s = Slot::default();
        assert!(s.ready(0.0));
        s.inflight = true;
        assert!(!s.ready(0.0));
        s.fail(10.0, 1.0, 3.0);
        assert!(!s.ready(10.5) && s.ready(11.0));
        s.fail(11.0, 1.0, 3.0);
        assert!(!s.ready(12.5) && s.ready(13.0));
        s.fail(13.0, 1.0, 3.0);
        assert!(s.ready(16.0) && !s.ready(15.9), "capped at three");
        s.ok();
        s.fail(20.0, 1.0, 3.0);
        assert!(s.ready(21.0));
        assert!(next_selection() < next_selection());
    }
}
