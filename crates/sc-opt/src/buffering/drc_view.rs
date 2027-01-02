//! The design-rule check on a trial placement: a timer on the overlay with the cap of
//! high-fanout nets off, so every net has its wire and its real load, and the counts of
//! `Timer::design_rules` per class.
//!
//! The stage `buffer` leases one parasitics estimator and one timer for the whole command from the
//! analysis manager (`sc_timing::Timing`): the first call builds the timer, every later call syncs it with the
//! commits and the moves since (`Timer::sync`, which syncs the estimator). The repair queries
//! read the timer only through [`Ready`], which runs the forward pass to the end and holds the
//! timer borrowed while they read.
//!
//! The estimator gives a net with at least `timing.hfn.threshold` load terminals the strip bound
//! of its wire instead of a Steiner tree (`Estimator::bounded`): its cost is linear in the pins,
//! its length and load are at or above those of the minimum tree, and its Elmore delays bound
//! those of the strip tree itself, a real routing of the net. Constant nets have no wire model.
//!
//! Memory: one timer and one estimator for the command (their bounds are in `sc-timing`).

use std::ops::Deref;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use sc_timing::Timer;
use sc_timing::cons::DrcClass;
use sc_timing::drc::DrcReport;
use sc_timing::drc::{DrcGuard, DrcReady};

/// A timer whose arrivals and slews are up to date. Made only by [`Ready::of`] from the guard of
/// `Timer::drc_ready`, which runs the forward pass to the end; it holds the timer borrowed, so no sync or edit comes between it and
/// the reads (`net_limits`, `net_stage`, the stage estimates), in a release build too.
#[derive(Clone, Copy)]
pub struct Ready<'a>(DrcReady<'a>);

impl<'a> Ready<'a> {
    /// Runs `Timer::forward_ready` with `job` and takes the timer for the design-rule queries.
    ///
    /// # Errors
    /// The errors of `Timer::forward_ready` and `Timer::drc_ready`.
    pub fn guard<'t>(tm: &'t mut Timer, job: &Job) -> Result<DrcGuard<'t>, Diagnostic> {
        tm.forward_ready(&sc_timing::Timing::meter(job))?;
        tm.drc_ready(sc_timing::Scenario(0))
    }

    /// The queries of a guard (the forward pass is up to date: `Timer::drc_ready` runs it).
    #[must_use]
    pub fn of(guard: &'a DrcGuard<'_>) -> Ready<'a> {
        Ready(guard.ready())
    }

    /// The timer, for as long as it is lent.
    #[must_use]
    pub fn timer(self) -> &'a Timer {
        self.0.timer()
    }
}

impl<'a> Deref for Ready<'a> {
    type Target = DrcReady<'a>;
    fn deref(&self) -> &DrcReady<'a> {
        &self.0
    }
}

/// The violations per class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct DrcCounts {
    /// Pins above their transition limit.
    pub transition: u64,
    /// Nets above their capacitance limit.
    pub capacitance: u64,
    /// Nets above their fanout limit.
    pub fanout: u64,
}

impl DrcCounts {
    /// The counts of a report.
    #[must_use]
    pub fn of(rep: &DrcReport) -> DrcCounts {
        let n = |c: DrcClass| rep.of(c).count() as u64;
        DrcCounts {
            transition: n(DrcClass::Transition),
            capacitance: n(DrcClass::Capacitance),
            fanout: n(DrcClass::Fanout),
        }
    }
}
