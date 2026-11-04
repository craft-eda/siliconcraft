//! The design-rule check on a trial placement: a timer built on the overlay with the cap of
//! high-fanout nets off, so every net has its wire and its real load, and the counts of
//! `Timer::design_rules` per class.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::{PlacementOverlay, Snapshot};
use sc_kernel::Job;
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcNets, DrcReport};
use sc_timing::{HfnKnobs, Timer, TimingKnobs, WireKnobs};

/// The timer knobs of the stage: no cap, and a wire model only when positions exist.
pub(super) fn knobs(tk: &TimingKnobs, hk: &HfnKnobs, placed: bool) -> (TimingKnobs, HfnKnobs) {
    let mut tk = tk.clone();
    if placed { "steiner" } else { "none" }.clone_into(&mut tk.wire);
    let mut hk = hk.clone();
    "off".clone_into(&mut hk.mode);
    (tk, hk)
}

/// A timer on `snap`, updated: on the overlay when there is one.
///
/// # Errors
/// The errors of the build and of the update.
pub(super) fn timer(
    snap: &Snapshot,
    overlay: Option<Arc<PlacementOverlay>>,
    tk: &TimingKnobs,
    wk: &WireKnobs,
    hk: &HfnKnobs,
    job: &Job,
) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    let (mut t, mut notes) = match overlay {
        Some(ov) => Timer::new_overlay(snap, ov, tk, wk, hk, job)?,
        None => Timer::new_hfn(snap, tk, wk, hk, job)?,
    };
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

/// The counts of the design of `snap` on `overlay`.
///
/// # Errors
/// The errors of the build, the update and the check.
pub(super) fn counts(
    snap: &Snapshot,
    overlay: Option<Arc<PlacementOverlay>>,
    tk: &TimingKnobs,
    wk: &WireKnobs,
    hk: &HfnKnobs,
    job: &Job,
) -> Result<DrcCounts, Diagnostic> {
    let (mut t, _) = timer(snap, overlay, tk, wk, hk, job)?;
    let r = t.design_rules(DrcNets::All)?;
    Ok(DrcCounts::of(&r))
}
