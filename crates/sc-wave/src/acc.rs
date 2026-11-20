//! The state of one bit while its changes are read, and the join of the states of two byte
//! ranges of a file.
//!
//! A [`Cell`] counts the times and the toggles of a bit (see the module `activity` for the
//! definitions). A cell that starts a range of the file does not know the value before the
//! range, so it starts without one ([`Cell::range`]) and keeps what the join needs: its first
//! change (the head) and the first known value it met after X or Z (`lead`). [`Cell::join`]
//! applies the head to the cell of the ranges before and adds the rest. The result is the one
//! of a single read of the whole file, for any cut of it (a test cuts a file at every word).

use crate::activity::BitActivity;
use crate::stream::State;

/// 0 or 1.
#[inline]
fn known(s: State) -> bool {
    matches!(s, State::Zero | State::One)
}

/// The state of a bit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    pub a: BitActivity,
    /// The time of the last change counted, or the begin of the window.
    last: u64,
    head_t: u64,
    cur: State,
    /// The last value that was 0 or 1.
    known: State,
    head: State,
    /// The first 0 or 1 of a range cell, when it came after X or Z and inside the window.
    lead: State,
    has_head: bool,
    /// The cell had a dump off: it forgot the value before it, so the join must not carry the
    /// known value of the ranges before over it.
    reset: bool,
}

impl Cell {
    /// A cell that reads from the begin of the file: it has no value yet.
    pub(crate) fn new(begin: u64) -> Self {
        Self {
            a: BitActivity::default(),
            last: begin,
            head_t: 0,
            cur: State::Unset,
            known: State::Unset,
            head: State::Unset,
            lead: State::Unset,
            has_head: true,
            reset: false,
        }
    }

    /// A cell for a range that does not begin the file.
    pub(crate) fn range() -> Self {
        Self {
            has_head: false,
            ..Self::new(0)
        }
    }

    fn add_time(&mut self, until: u64) {
        let dt = until.saturating_sub(self.last);
        let slot = match self.cur {
            State::Zero => &mut self.a.zero,
            State::One => &mut self.a.one,
            State::X => &mut self.a.x,
            State::Z => &mut self.a.z,
            State::Unset => &mut self.a.unset,
        };
        *slot += dt;
    }

    /// A change to `v` at time `t`, for a window that begins at `begin`. The caller has dropped
    /// the changes after the end of the window.
    #[inline]
    pub(crate) fn event(&mut self, begin: u64, t: u64, v: State) {
        if !self.has_head {
            self.has_head = true;
            self.head_t = t;
            self.head = v;
            self.cur = v;
            self.last = t.max(begin);
            if known(v) {
                self.known = v;
            } else if v == State::Unset {
                self.reset = true;
            }
            return;
        }
        if t <= begin {
            // The value at the begin of the window: no time, no toggle.
            self.cur = v;
            if known(v) {
                self.known = v;
            } else if v == State::Unset {
                self.known = State::Unset;
                self.reset = true;
            }
            return;
        }
        self.add_time(t);
        let cur = self.cur;
        // A bit that has no value (before its first one, or while the dump is off) makes no
        // toggle when it gets one, and going off is no change to X.
        if cur != v && cur != State::Unset && v != State::Unset {
            if known(v) {
                if known(cur) {
                    self.a.transitions += 1;
                } else if self.known == State::Unset {
                    // After X or Z with no value before it in this range: the join decides,
                    // unless a dump off in the range forgot the value before it.
                    if self.lead == State::Unset && !self.reset {
                        self.lead = v;
                    }
                } else if self.known != v {
                    self.a.transitions += 1;
                } else {
                    self.a.excursions += 1;
                }
            }
            if !known(cur) || !known(v) {
                self.a.xz_transitions += 1;
            }
        }
        if known(v) {
            self.known = v;
        } else if v == State::Unset {
            self.known = State::Unset;
            self.reset = true;
        }
        self.cur = v;
        self.last = t;
    }

    /// The dump goes off at time `t`: the bit has no value until its next change, and the time
    /// is `unset`. The known value is forgotten: nothing before the off is carried over it.
    #[inline]
    pub(crate) fn off(&mut self, begin: u64, t: u64) {
        self.event(begin, t, State::Unset);
    }

    /// Adds the cell `r` of the range after this one.
    pub(crate) fn join(&mut self, begin: u64, r: &Cell) {
        if !r.has_head {
            return;
        }
        self.event(begin, r.head_t, r.head);
        if r.lead != State::Unset && self.known != State::Unset {
            // The first known value of the range came after X or Z that began at the head.
            if self.known == r.lead {
                self.a.excursions += 1;
            } else {
                self.a.transitions += 1;
            }
        }
        let b = &r.a;
        self.a.zero += b.zero;
        self.a.one += b.one;
        self.a.x += b.x;
        self.a.z += b.z;
        self.a.unset += b.unset;
        self.a.transitions += b.transitions;
        self.a.excursions += b.excursions;
        self.a.xz_transitions += b.xz_transitions;
        // The state after the range: a range that has a head has one (its head is the state
        // when nothing follows it, and it is `Unset` after a dump off).
        self.cur = r.cur;
        self.last = self.last.max(r.last);
        if r.reset || r.known != State::Unset {
            self.known = r.known;
        }
    }

    /// The activity up to `end`.
    pub(crate) fn finish(mut self, end: u64) -> BitActivity {
        self.add_time(end);
        self.a
    }
}
