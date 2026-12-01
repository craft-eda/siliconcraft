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

use sc_api::diag::Diagnostic;
use sc_kernel::map_range;

use crate::path::Path;
use crate::scenario::Held;
use crate::stage::{StageCalc, StageWire};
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
        self.t
            .stage_calc(Scenario(0), StageWire::of(!self.has_wire_model()))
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
    /// [`TNS_SCALE`](crate::path::TNS_SCALE): the exact figures that two states compare by.
    ///
    /// # Errors
    /// `TIM0001` when the worst slack does not fit the fixed point.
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
