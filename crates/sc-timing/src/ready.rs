//! The read view of the timing results: [`Timer::timing_ready`] brings every value up to date
//! once and hands out a [`TimingReady`], which holds the timer shared. Its queries take `&self`,
//! so many threads read the same timing, and nothing can leave a value pending while the view
//! lives. The view is for the optimisers that walk many paths after one update: setup repair
//! reads the slack of every endpoint and the worst path of each violating one in parallel.
//!
//! The values are those of the lazy readers (`Timer::slack`, `Timer::endpoint_slacks`,
//! `Timer::critical_paths`) bit for bit: a path of the view is the path
//! `critical_paths(1, ..)` gives for the endpoint, and the output does not depend on the
//! thread count (every query writes one slot per input, in input order).

use craft_api::diag::Diagnostic;
use craft_kernel::map_range;

use crate::path::{Path, TNS_SCALE};
use crate::scenario::Held;
use crate::stage::StageCalc;
use crate::timer::Timer;
use crate::types::{El, Scenario, VertexId};

/// The timer, up to date to the end and borrowed shared ([`Timer::timing_ready`]).
#[derive(Clone, Copy)]
pub struct TimingReady<'a> {
    t: &'a Timer,
    s: usize,
}

impl std::ops::Deref for TimingReady<'_> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.t
    }
}

impl Timer {
    /// Brings every value up to date (as [`Timer::update`] does) and returns the read view:
    /// `&self` queries of slacks and worst paths that run in parallel. The view borrows the
    /// timer, so no sync or edit can run while it lives.
    ///
    /// The view reads scenario `sc` and owns the cursor of the timer while it lives (back at 0 when it
    /// drops, also on a panic). A view has no minimum over scenarios, so
    /// [`Scenario::WORST`] is refused.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// [`Timer::update`]; `TIM0001` when a slack does not fit the fixed-point sum.
    pub fn timing_ready(&mut self, sc: Scenario) -> Result<TimingGuard<'_>, Diagnostic> {
        self.assert_home();
        let s = self.one_scenario(sc)?;
        self.ensure_scenarios(&[s])?;
        self.with_scenario(s, Timer::flush_figures)?;
        debug_assert!(
            !self.values_pending_in(usize::from(s)),
            "a timing view with a value pending"
        );
        Ok(TimingGuard(Held::new(self, usize::from(s))))
    }

    /// The delay in ps of the worst path for `el` over the scenarios a query for `sc` reads
    /// ([`Scenario::WORST`]: those that check the side): [`TimingReady::worst_path_delay`] of
    /// the scenario with the least worst slack, the first on a tie. `None` without a timed
    /// endpoint. The scenario is chosen by its worst slack first, so one path is walked.
    ///
    /// # Errors
    /// The errors of [`Timer::timing_ready`] and of the walk.
    pub fn worst_path_delay(&mut self, sc: Scenario, el: El) -> Result<Option<f64>, Diagnostic> {
        let mut best: Option<(f64, u16)> = None;
        for s in self.scenario_list(sc, Some(el))? {
            let guard = self.timing_ready(Scenario(s))?;
            if let Some(wns) = guard.ready().wns_tns(el).0
                && best.is_none_or(|(w, _)| wns < w)
            {
                best = Some((wns, s));
            }
        }
        let Some((_, s)) = best else {
            return Ok(None);
        };
        let guard = self.timing_ready(Scenario(s))?;
        guard.ready().worst_path_delay(el)
    }
}

impl<'a> TimingReady<'a> {
    /// The timer, for reading.
    #[must_use]
    pub fn timer(&self) -> &'a Timer {
        self.t
    }

    /// The stage model of the timer (first scenario): the delay mode, the wire context and the
    /// library the timer runs, so an estimate reads what the timer reads.
    ///
    /// # Errors
    /// What `Timer::stage_calc` reports.
    pub fn stage(&self) -> Result<StageCalc<'_>, Diagnostic> {
        self.t.stage()
    }

    /// The scenario the view reads.
    #[must_use]
    pub fn scenario(&self) -> Scenario {
        Scenario(u16::try_from(self.s).unwrap_or(u16::MAX))
    }

    /// The worst slack and the total negative slack for `el`, as [`Timer::wns_tns`], kept up
    /// to date by the sync.
    #[must_use]
    pub fn wns_tns(&self, el: El) -> (Option<f64>, f64) {
        self.t.figure_side(el)
    }

    /// The endpoints with a negative slack for `el`, worst first, ties by endpoint index, as
    /// [`Timer::violating_endpoints`]; the cost follows their number.
    #[must_use]
    pub fn violating_endpoints(&self, el: El) -> Vec<(usize, f64)> {
        self.t.figure_violating(el)
    }

    /// The total negative slack in ps of the endpoints of `kind` for `el`: the part of
    /// [`TimingReady::wns_tns`] on them. The cost follows the violating endpoints.
    #[must_use]
    pub fn tns_of_kind(&self, el: El, kind: crate::checks::EndKind) -> f64 {
        let ends = self.t.endpoints();
        self.violating_endpoints(el)
            .iter()
            .filter(|&&(ei, _)| ends.get(ei).is_some_and(|e| e.kind == kind))
            .map(|&(_, s)| s)
            .sum::<f64>()
            + 0.0
    }

    /// The number of endpoints with a slack below zero for `el`: the length of
    /// [`TimingReady::violating_endpoints`], counted without building the list.
    #[must_use]
    pub fn violating_count(&self, el: El) -> usize {
        self.t.figure_violating_count(el)
    }

    /// The endpoints with a slack below `limit` for `el`, worst first, ties by endpoint index;
    /// the cost follows their number. With `limit` 0 it is
    /// [`TimingReady::violating_endpoints`].
    #[must_use]
    pub fn endpoints_below(&self, el: El, limit: f64) -> Vec<(usize, f64)> {
        self.t.figure_below(el, limit)
    }

    /// The number of endpoints with a slack for `el`; the kept figures hold it, so the cost is
    /// constant.
    #[must_use]
    pub fn timed_endpoints(&self, el: El) -> usize {
        self.t.figure_timed(el)
    }

    /// The worst slack and the total negative slack for `el` in fixed point at
    /// [`TNS_SCALE`]: the exact figures that two states compare by.
    ///
    /// # Errors
    /// `TIM0001` when the worst slack or the total does not fit the fixed point.
    pub fn wns_tns_fixed(&self, el: El) -> Result<(Option<i64>, i64), Diagnostic> {
        self.t.figure_fixed(el)
    }

    /// The design-rule queries of the same timer: the forward pass is up to date, so no
    /// update is needed.
    ///
    /// # Errors
    /// `TIM0721` for a timer with the buffered-net model.
    pub fn drc(&self) -> Result<crate::drc::DrcReady<'a>, Diagnostic> {
        crate::drc::DrcReady::of(self.t, self.s)
    }

    /// The slack of vertex `v` for `el` by edge, as [`Timer::slack`]: `None` when no edge has
    /// a constrained path.
    #[must_use]
    pub fn slack(&self, v: VertexId, el: El) -> Option<[f64; 2]> {
        self.t.slack_of(v, el)
    }

    /// The latest late arrival and the earliest late required time of vertex `v` by edge, over
    /// its tags: `-inf` and `+inf` for an edge with none. A caller that needs the slack of one
    /// arc into a pin reads the required time there and the arrival at the source of the arc.
    #[must_use]
    pub fn late_times(&self, v: VertexId) -> ([f64; 2], [f64; 2]) {
        self.t.late_times_of(v)
    }

    /// The hold slack of vertex `v` by edge ([`TimingReady::slack`] for early).
    #[must_use]
    pub fn hold_slack(&self, v: VertexId) -> Option<[f64; 2]> {
        self.t.slack_of(v, El::Early)
    }

    /// The worst slack in ps of endpoint `ei` (an index of [`Timer::endpoints`]) for `el`;
    /// `None` for an endpoint with no capture clock or no launch.
    #[must_use]
    pub fn endpoint_slack(&self, ei: usize, el: El) -> Option<f64> {
        if !self.t.is_constrained(ei) {
            return None;
        }
        self.t.worst(ei, el).map(|c| c.slack + 0.0)
    }

    /// The worst slack of every timed endpoint for `el`, in endpoint order with the index of
    /// the endpoint, as [`Timer::endpoint_slacks`]; computed in parallel.
    #[must_use]
    pub fn endpoint_slacks(&self, el: El) -> Vec<(usize, f64)> {
        map_range(self.t.endpoints().len(), |i| {
            self.endpoint_slack(i, el).map(|s| (i, s))
        })
        .into_iter()
        .flatten()
        .collect()
    }

    /// The worst path of endpoint `ei` for `el`: the path `critical_paths(1, ..)` gives with
    /// the endpoint as filter. `None` for an endpoint with no slack. The notes of
    /// [`Timer::path_notes`] are not made.
    ///
    /// # Errors
    /// `TIM0001` when a walk finds no arc.
    pub fn worst_path(&self, ei: usize, el: El) -> Result<Option<Path>, Diagnostic> {
        if !self.t.is_constrained(ei) {
            return Ok(None);
        }
        let Some(c) = self.t.worst(ei, el) else {
            return Ok(None);
        };
        let walk = self
            .t
            .walk(self.t.endpoints()[ei].vertex, c.slot, el, c.rf)?;
        self.t.build_path(ei, &walk, el).map(Some)
    }

    /// The delay in ps of the worst path for `el`: of the worst path of the endpoint with the
    /// least slack (the lowest endpoint index on a tie), the arrival at the endpoint less the
    /// arrival at the first pin of the path. `None` without a timed endpoint. It does not move
    /// when every required time moves by one amount, which the worst slack does. One walk of
    /// one path; the endpoint is read from the kept figures.
    ///
    /// # Errors
    /// `TIM0001` when the walk finds no arc, and for a timer that keeps no path points.
    pub fn worst_path_delay(&self, el: El) -> Result<Option<f64>, Diagnostic> {
        let Some(wns) = self.wns_tns(el).0 else {
            return Ok(None);
        };
        let Some(&(ei, _)) = self.endpoints_below(el, wns.next_up()).first() else {
            return Ok(None);
        };
        let Some(p) = self.worst_path(ei, el)? else {
            return Ok(None);
        };
        // A timer that keeps no path points (`Timer::set_path_points`) cannot give the start.
        let Some(start) = p.points.first() else {
            return Err(Diagnostic::new(
                crate::codes::INVARIANT,
                "the worst path has no points: the timer was set to keep none",
            ));
        };
        Ok(Some(p.arrival - start.at))
    }

    /// The worst paths of the endpoints `eis` for `el`, walked in parallel, one result per
    /// input in input order. One task per endpoint (a walk costs its length, so the threads
    /// steal); the memory is the paths asked for plus one walk per thread.
    ///
    /// # Errors
    /// The first error in input order, as [`TimingReady::worst_path`].
    pub fn worst_paths(&self, eis: &[usize], el: El) -> Result<Vec<Option<Path>>, Diagnostic> {
        map_range(eis.len(), |k| self.worst_path(eis[k], el))
            .into_iter()
            .collect()
    }

    /// The setup figures with the total below `margin_ps` (the kept total of the negative
    /// slacks when the margin is 0), the hold figures, and the late endpoints below the margin,
    /// worst first.
    ///
    /// # Errors
    /// `TIM0001` when a slack or a sum does not fit the fixed point.
    pub fn slack_figures(
        &self,
        margin_ps: f64,
    ) -> Result<(SlackFigures, Vec<(usize, f64)>), Diagnostic> {
        let overflow = |what: &str| {
            Diagnostic::new(
                crate::codes::INVARIANT,
                format!("{what} does not fit the fixed-point sum"),
            )
        };
        let below = self.endpoints_below(El::Late, margin_ps);
        let (wns, kept_tns) = self.wns_tns_fixed(El::Late)?;
        let tns = if margin_ps == 0.0 {
            kept_tns
        } else {
            let mut sum = 0_i64;
            for &(_, s) in &below {
                let v = TNS_SCALE
                    .to_fixed(s - margin_ps)
                    .ok_or_else(|| overflow(&format!("a slack of {s} ps")))?;
                sum = sum
                    .checked_add(v)
                    .ok_or_else(|| overflow("the total slack"))?;
            }
            sum
        };
        let early = self.wns_tns_fixed(El::Early)?;
        Ok((
            SlackFigures {
                wns,
                tns,
                violating: below.len() as u64,
                hold_wns: early.0,
                hold_tns: early.1,
            },
            below,
        ))
    }

    /// The bins of the slack histogram of a repair row for `el`: the endpoints with a slack
    /// below 100 ps and the timed ones, without a sweep of the endpoints (see [`slack_bins`]).
    #[must_use]
    pub fn slack_bins(&self, el: El) -> [f64; 5] {
        slack_bins(&self.endpoints_below(el, 100.0), self.timed_endpoints(el))
    }
}

/// The setup figures of a state at fixed point, and the hold figures beside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlackFigures {
    /// The worst late slack at [`TNS_SCALE`].
    pub wns: Option<i64>,
    /// The total late slack below the margin, at the same scale.
    pub tns: i64,
    /// The endpoints below the margin.
    pub violating: u64,
    /// The worst early (hold) slack.
    pub hold_wns: Option<i64>,
    /// The total negative hold slack.
    pub hold_tns: i64,
}

/// The guard [`Timer::timing_ready`] returns: it owns the borrow of the timer and its scenario
/// cursor. [`TimingGuard::ready`] lends the view; the cursor goes back to 0 when the guard
/// drops.
pub struct TimingGuard<'a>(Held<'a>);

impl std::ops::Deref for TimingGuard<'_> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.0.get().0
    }
}

impl TimingGuard<'_> {
    /// The read view, for the scenario of the guard.
    #[must_use]
    pub fn ready(&self) -> TimingReady<'_> {
        let (t, s) = self.0.get();
        TimingReady { t, s }
    }
}

/// The bins of the slack histogram of a repair row, from the kept figures of the timer: `below`
/// are the endpoints with a slack below 100 ps (the cost follows their number) and `timed` is the
/// number of timed endpoints. The edges in ps are -200, -100, 0 and 100 (the labels of the kind in
/// ns); a slack on an edge goes to the bin above it, so the last bin is every endpoint of 100 ps
/// and more.
#[must_use]
pub fn slack_bins(below: &[(usize, f64)], timed: usize) -> [f64; 5] {
    let mut bins = [0.0; 5];
    for &(_, s) in below {
        let i = if s < -200.0 {
            0
        } else if s < -100.0 {
            1
        } else if s < 0.0 {
            2
        } else {
            3
        };
        bins[i] += 1.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "a count")]
    {
        bins[4] = timed.saturating_sub(below.len()) as f64;
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::slack_bins;

    #[test]
    fn slack_bins_put_an_edge_in_the_bin_above() {
        let at = |v: &[f64], timed: usize| {
            let s: Vec<(usize, f64)> = v.iter().map(|&x| (0, x)).collect();
            slack_bins(&s, timed)
        };
        assert_eq!(at(&[-500.0, -200.1], 2), [2.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(at(&[-200.0, -100.1], 2), [0.0, 2.0, 0.0, 0.0, 0.0]);
        assert_eq!(at(&[-100.0, -0.1], 2), [0.0, 0.0, 2.0, 0.0, 0.0]);
        assert_eq!(at(&[0.0, 99.9], 2), [0.0, 0.0, 0.0, 2.0, 0.0]);
        // The endpoints of 100 ps and more are the timed ones that are not below.
        assert_eq!(at(&[-1.0], 5), [0.0, 0.0, 1.0, 0.0, 4.0]);
    }
}
