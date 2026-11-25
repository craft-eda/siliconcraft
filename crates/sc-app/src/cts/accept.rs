//! What `cts.refine` keeps: the worst tracking error decides, then its 95th percentile, then the
//! skew across the trees; the slew limit bounds. A tree is judged by how well each sink tracks
//! the latency its schedule gives it, not by the spread of all sinks.
//!
//! The figures come from the timer after each commit; these rules compare them. They are apart
//! from the command so that they can be checked on hand-made figures where the tracking error
//! and the latency disagree.

use super::refine::Fig;

/// The rules of one refinement, for the slew limit `slew_limit_ps`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Accept {
    /// The slew limit of the trees, in ps.
    pub slew_limit_ps: f64,
}

/// The figures a pass is judged by: the worst tracking error, then its 95th percentile, then the
/// skew over the sinks of every tree (the latency of a sink below a gate is measured through
/// the gate, so a pass that moves a tree below a gate against the others counts).
fn track(f: &Fig) -> (f64, f64, f64) {
    (f.track_worst_ps, f.track_p95_ps, f.skew_ps)
}

/// Whether `a` is lower than `b`: the worst tracking error, then the 95th percentile, then the
/// skew.
fn lower(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
    a.0.total_cmp(&b.0)
        .then(a.1.total_cmp(&b.1))
        .then(a.2.total_cmp(&b.2))
        .is_lt()
}

impl Accept {
    /// How far the largest slew of `f` is above the limit, in ps.
    fn over(self, f: &Fig) -> f64 {
        (f.slew_max_ps - self.slew_limit_ps).max(0.0)
    }

    /// A pass (with its sizing for area) is kept when it lowers the worst tracking error, or
    /// keeps it and lowers the 95th percentile, then the skew, and leaves the slews within the limit, or no worse than they were.
    pub fn keeps_pass(self, before: &Fig, after: &Fig) -> bool {
        after.slew_max_ps <= self.slew_limit_ps.max(before.slew_max_ps)
            && lower(track(after), track(before))
    }

    /// A pass of sizing for area is kept when it lowers the figures (as `keeps_pass`), or keeps
    /// them and lowers the area, at no more slew above the limit.
    pub fn keeps_area(self, cur: &Fig, new: &Fig) -> bool {
        self.over(new) <= self.over(cur)
            && (lower(track(new), track(cur))
                || (track(new) == track(cur) && new.area_um2 < cur.area_um2))
    }

    /// Whether `f` is a better state to return than `b`: less slew above the limit, then the
    /// lower worst tracking error, then the 95th percentile, then the lower skew, then the
    /// smaller area.
    pub fn better(self, f: &Fig, b: &Fig) -> bool {
        self.over(f)
            .total_cmp(&self.over(b))
            .then(f.track_worst_ps.total_cmp(&b.track_worst_ps))
            .then(f.track_p95_ps.total_cmp(&b.track_p95_ps))
            .then(f.skew_ps.total_cmp(&b.skew_ps))
            .then(f.area_um2.total_cmp(&b.area_um2))
            .is_lt()
    }
}

/// Whether a round that started at the best state `start` and ended at the best state
/// `now` lowered the figures enough to run another: lower at all, and the first figure that
/// changed (the worst tracking error, else its 95th percentile, else the skew) by at least
/// `min_gain` of its value at the start.
pub(super) fn round_lowered(start: &Fig, now: &Fig, min_gain: f64) -> bool {
    let (a, b) = if !now.track_worst_ps.total_cmp(&start.track_worst_ps).is_eq() {
        (start.track_worst_ps, now.track_worst_ps)
    } else if !now.track_p95_ps.total_cmp(&start.track_p95_ps).is_eq() {
        (start.track_p95_ps, now.track_p95_ps)
    } else {
        (start.skew_ps, now.skew_ps)
    };
    lower(track(now), track(start)) && a - b >= min_gain * a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fig(latency: f64, worst: f64, p95: f64, area: f64, slew: f64) -> Fig {
        Fig {
            latency_max_ps: latency,
            skew_ps: 0.0,
            slew_max_ps: slew,
            buffers: 0,
            area_um2: area,
            track_worst_ps: worst,
            track_p95_ps: p95,
        }
    }

    const A: Accept = Accept {
        slew_limit_ps: 400.0,
    };

    /// A pass that lowers the latency but raises the worst error is not kept; one that raises
    /// the latency but lowers the worst error is. Keeping by latency, or keeping every pass,
    /// gives the other answer for one of them.
    #[test]
    fn a_pass_is_kept_by_its_tracking_error_not_its_latency() {
        let before = fig(1000.0, 100.0, 50.0, 10.0, 300.0);
        let faster_but_spread = fig(900.0, 120.0, 40.0, 10.0, 300.0);
        let slower_but_even = fig(1100.0, 80.0, 60.0, 10.0, 300.0);
        assert!(!A.keeps_pass(&before, &faster_but_spread));
        assert!(A.keeps_pass(&before, &slower_but_even));
        // Equal worst: the 95th percentile decides.
        assert!(A.keeps_pass(&before, &fig(1100.0, 100.0, 40.0, 10.0, 300.0)));
        assert!(!A.keeps_pass(&before, &fig(900.0, 100.0, 50.0, 10.0, 300.0)));
        // Above the slew limit and worse than before: not kept, whatever the error.
        assert!(!A.keeps_pass(&before, &fig(1000.0, 10.0, 5.0, 10.0, 450.0)));
    }

    /// A pass that lowers the worst tracking error but widens the skew across the trees by 1 ps
    /// is kept; one that narrows the skew at a higher worst tracking error is not. Judged by
    /// the skew first, both answers flip.
    #[test]
    fn a_pass_is_kept_by_the_worst_tracking_error_first() {
        let mut before = fig(1000.0, 85.0, 30.0, 10.0, 300.0);
        before.skew_ps = 93.4;
        let mut even_but_wider = fig(1000.0, 67.0, 38.0, 10.0, 300.0);
        even_but_wider.skew_ps = 94.4;
        let mut narrower = fig(1000.0, 90.0, 30.0, 10.0, 300.0);
        narrower.skew_ps = 80.0;
        assert!(A.keeps_pass(&before, &even_but_wider));
        assert!(!A.keeps_pass(&before, &narrower));
        assert!(A.better(&even_but_wider, &narrower));
        assert!(A.keeps_area(&before, &even_but_wider));
        assert!(!A.keeps_area(&before, &narrower));
        // Equal worst and 95th percentile: the skew decides.
        let mut same = before;
        same.skew_ps = 90.0;
        assert!(A.keeps_pass(&before, &same));
        // 21 % off the worst: a round that counts at a margin of 5 %, not at 30 %.
        assert!(round_lowered(&before, &even_but_wider, 0.05));
        assert!(!round_lowered(&before, &even_but_wider, 0.3));
    }

    /// Sizing for area: kept for a lower error even at more area, or the same error and less
    /// area; not for less area at a higher error, nor for more slew above the limit.
    #[test]
    fn sizing_for_area_keeps_the_error_first() {
        let cur = fig(1000.0, 100.0, 50.0, 10.0, 300.0);
        assert!(A.keeps_area(&cur, &fig(1050.0, 90.0, 50.0, 12.0, 300.0)));
        assert!(A.keeps_area(&cur, &fig(1050.0, 100.0, 50.0, 9.0, 300.0)));
        assert!(!A.keeps_area(&cur, &fig(950.0, 110.0, 50.0, 5.0, 300.0)));
        assert!(!A.keeps_area(&cur, &fig(1000.0, 90.0, 50.0, 9.0, 420.0)));
    }

    /// The state returned: within the slew limit first, then the lower error, then the area,
    /// never the lower latency or the smaller area alone.
    #[test]
    fn the_best_state_has_the_least_error() {
        let even = fig(1100.0, 80.0, 60.0, 12.0, 300.0);
        let fast = fig(900.0, 120.0, 40.0, 8.0, 300.0);
        assert!(A.better(&even, &fast));
        assert!(!A.better(&fast, &even));
        let over = fig(1000.0, 10.0, 5.0, 1.0, 450.0);
        assert!(A.better(&even, &over));
        assert!(A.better(&fig(1100.0, 80.0, 60.0, 11.0, 300.0), &even));
    }

    /// A round counts when it lowered the best error, by at least the share of the worst
    /// error the margin asks for.
    #[test]
    fn a_round_counts_when_it_lowers_the_error_enough() {
        let start = fig(1000.0, 100.0, 50.0, 10.0, 300.0);
        assert!(round_lowered(
            &start,
            &fig(1100.0, 99.0, 50.0, 10.0, 300.0),
            0.0
        ));
        assert!(!round_lowered(
            &start,
            &fig(900.0, 100.0, 50.0, 9.0, 300.0),
            0.0
        ));
        // The 95th percentile alone counts by its own share: 20 % off it.
        assert!(round_lowered(
            &start,
            &fig(1000.0, 100.0, 40.0, 10.0, 300.0),
            0.05
        ));
        assert!(!round_lowered(
            &start,
            &fig(1000.0, 100.0, 40.0, 10.0, 300.0),
            0.3
        ));
        // 6 % off the worst: enough for a margin of 5 %, not for 10 %.
        let now = fig(1000.0, 94.0, 50.0, 10.0, 300.0);
        assert!(round_lowered(&start, &now, 0.05));
        assert!(!round_lowered(&start, &now, 0.1));
    }
}
