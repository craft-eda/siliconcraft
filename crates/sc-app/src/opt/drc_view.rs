//! The design-rule check on a trial placement: a timer built on the overlay with the cap of
//! high-fanout nets off, so every net has its wire and its real load, and the counts of
//! `Timer::design_rules` per class.

use sc_api::diag::Diagnostic;
use sc_db::{PlacementView, Snapshot};
use sc_kernel::Job;
use sc_timing::cons::DrcClass;
use sc_timing::drc::DrcReport;
use sc_timing::{Estimator, HfnKnobs, Timer, TimingKnobs, WireKnobs};

/// The timer knobs of the stage: no cap, and a wire model only when positions exist.
pub(super) fn knobs(tk: &TimingKnobs, hk: &HfnKnobs, placed: bool) -> (TimingKnobs, HfnKnobs) {
    let mut tk = tk.clone();
    if placed { "steiner" } else { "none" }.clone_into(&mut tk.wire);
    let mut hk = hk.clone();
    "off".clone_into(&mut hk.mode);
    (tk, hk)
}

/// A timer on `snap` at the positions of `at` (the trial overlay, or the committed placement),
/// updated.
///
/// # Errors
/// The errors of the build and of the update.
pub(super) fn timer(
    snap: &Snapshot,
    at: &dyn PlacementView,
    tk: &TimingKnobs,
    wk: &WireKnobs,
    hk: &HfnKnobs,
    fanout_fallback: Option<f64>,
    job: &Job,
) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    let (mut t, mut notes) = Timer::new_placed(snap, at, &mut Estimator::new(), tk, wk, hk, job)?;
    t.set_fanout_fallback(fanout_fallback);
    t.update_full(job)?;
    notes.extend(t.notes()?.iter().cloned());
    Ok((t, notes))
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
    pub(super) fn of(rep: &DrcReport) -> DrcCounts {
        let n = |c: DrcClass| rep.of(c).count() as u64;
        DrcCounts {
            transition: n(DrcClass::Transition),
            capacitance: n(DrcClass::Capacitance),
            fanout: n(DrcClass::Fanout),
        }
    }
}
