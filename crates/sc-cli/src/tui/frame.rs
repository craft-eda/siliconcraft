// Copyright 2025 OpenAI
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
//
// Modified for SiliconCraft.

//! Frame scheduling, adapted from Codex `frame_requester.rs` and `frame_rate_limiter.rs`
//! without tokio: the clock only keeps the deadline of the next draw and the event loop of
//! the caller sleeps until it. Requests coalesce to the earliest deadline; no draw comes
//! sooner than 1/60 s after the last one. An animating UI redraws at that rate, an idle one
//! once per second (the elapsed time on the screen).

// The clock lives here and nowhere else in the UI; it never reaches a result.
#![allow(clippy::disallowed_methods, reason = "the TUI is not a result")]

use std::time::{Duration, Instant};

/// The shortest time between two draws: 60 per second.
pub const MIN_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);
/// The time between two draws when nothing animates.
pub const IDLE_INTERVAL: Duration = Duration::from_secs(1);

/// The deadline of the next draw.
#[derive(Debug)]
pub struct FrameClock {
    start: Instant,
    last_draw: Option<Instant>,
    requested: Option<Instant>,
    animating: bool,
}

impl Default for FrameClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameClock {
    /// A clock that starts now and wants a first draw at once.
    #[must_use]
    pub fn new() -> Self {
        Self::starting_at(Instant::now())
    }

    /// A clock that starts at `start` (tests).
    #[must_use]
    pub fn starting_at(start: Instant) -> Self {
        Self {
            start,
            last_draw: None,
            requested: Some(start),
            animating: false,
        }
    }

    /// Milliseconds since the clock started: the `t_ms` of the view model.
    #[must_use]
    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms_at(Instant::now())
    }

    /// [`elapsed_ms`](Self::elapsed_ms) at `now`.
    #[must_use]
    pub fn elapsed_ms_at(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.start).as_millis()).unwrap_or(u64::MAX)
    }

    /// Whether something on the screen moves: the clock then ticks at 60 per second.
    pub fn set_animating(&mut self, on: bool) {
        self.animating = on;
    }

    /// Asks for a draw `ms` milliseconds from now.
    pub fn request_in(&mut self, ms: u64) {
        self.request_in_at(Instant::now(), ms);
    }

    /// [`request_in`](Self::request_in) from `now`.
    pub fn request_in_at(&mut self, now: Instant, ms: u64) {
        let at = now + Duration::from_millis(ms);
        self.requested = Some(self.requested.map_or(at, |r| r.min(at)));
    }

    /// Records a draw at the current time.
    pub fn drawn(&mut self) {
        self.drawn_at(Instant::now());
    }

    /// [`drawn`](Self::drawn) at `now`.
    pub fn drawn_at(&mut self, now: Instant) {
        self.last_draw = Some(now);
        self.requested = None;
    }

    /// When the next draw is due, never sooner than [`MIN_FRAME_INTERVAL`] after the last
    /// draw. `None` before the first draw is requested and while no draw has been asked for
    /// and nothing ticks.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let tick = self.last_draw.map(|l| {
            l + if self.animating {
                MIN_FRAME_INTERVAL
            } else {
                IDLE_INTERVAL
            }
        });
        let due = match (self.requested, tick) {
            (Some(r), Some(t)) => r.min(t),
            (r, t) => r.or(t)?,
        };
        Some(match self.last_draw {
            Some(l) => due.max(l + MIN_FRAME_INTERVAL),
            None => due,
        })
    }

    /// How long a loop may wait for input before the next draw is due: zero if it is due,
    /// [`IDLE_INTERVAL`] if no draw is wanted.
    #[must_use]
    pub fn wait(&self) -> Duration {
        self.wait_at(Instant::now())
    }

    /// [`wait`](Self::wait) at `now`.
    #[must_use]
    pub fn wait_at(&self, now: Instant) -> Duration {
        self.next_deadline()
            .map_or(IDLE_INTERVAL, |d| d.saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn wait_counts_down_to_the_deadline() {
        let t0 = Instant::now();
        let mut c = FrameClock::starting_at(t0);
        assert_eq!(c.wait_at(t0), Duration::ZERO, "the first draw is due");
        c.drawn_at(t0);
        assert_eq!(c.wait_at(t0 + ms(5)), ms(995));
        c.request_in_at(t0, 0);
        assert_eq!(c.wait_at(t0 + MIN_FRAME_INTERVAL), Duration::ZERO);
        assert_eq!(
            c.wait_at(t0 + ms(5)),
            MIN_FRAME_INTERVAL.saturating_sub(ms(5))
        );
        assert_eq!(c.wait_at(t0 + ms(500)), Duration::ZERO, "overdue");
    }

    #[test]
    fn frame_clock_caps_rate() {
        let t0 = Instant::now();
        let mut c = FrameClock::starting_at(t0);
        assert_eq!(c.next_deadline(), Some(t0), "the first draw is at once");
        c.drawn_at(t0);
        // A burst of requests right after a draw waits for the minimum interval.
        for _ in 0..100 {
            c.request_in_at(t0 + ms(1), 0);
        }
        assert_eq!(c.next_deadline(), Some(t0 + MIN_FRAME_INTERVAL));
    }

    #[test]
    fn requests_coalesce_to_the_earliest() {
        let t0 = Instant::now();
        let mut c = FrameClock::starting_at(t0);
        c.drawn_at(t0);
        c.request_in_at(t0, 500);
        c.request_in_at(t0, 100);
        c.request_in_at(t0, 300);
        assert_eq!(c.next_deadline(), Some(t0 + ms(100)));
    }

    #[test]
    fn idle_ticks_once_per_second_and_animation_sixty_times() {
        let t0 = Instant::now();
        let mut c = FrameClock::starting_at(t0);
        c.drawn_at(t0);
        assert_eq!(c.next_deadline(), Some(t0 + IDLE_INTERVAL));
        c.set_animating(true);
        assert_eq!(c.next_deadline(), Some(t0 + MIN_FRAME_INTERVAL));
    }

    #[test]
    fn elapsed_counts_from_the_start() {
        let t0 = Instant::now();
        let c = FrameClock::starting_at(t0);
        assert_eq!(c.elapsed_ms_at(t0 + ms(1_234)), 1_234);
        assert_eq!(c.elapsed_ms_at(t0), 0);
    }
}
