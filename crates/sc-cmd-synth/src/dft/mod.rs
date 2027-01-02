//! The design for test commands (`dft.check`, `dft.report`, `dft.reorder`, `io.write_stil`), the
//! `scan` stage of `synthesize` (`insert.rs`) and the test-ready mapping that the `map` stage reads
//! from the knobs `dft.*` when `scan` is on. The knobs are declared in `sc-synth`.

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use sc_synth::{DftKnobs, NoScanTwin, ScanMap};

mod check;
pub(crate) mod insert;
mod reorder;
mod report;
mod stil;

/// Adds the knobs of the design for test to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    craft_api::command::Registry::add_knobs(reg, DftKnobs::defs());
    check::add(reg);
    reorder::add(reg);
    report::add(reg);
    stil::add(reg);
}

/// The test-ready mapping the `map` stage runs with, or `None` when `scan` is off.
///
/// # Errors
/// `SYN1305` for an entry of `dft.exclude` that is not a valid pattern.
pub(crate) fn scan_map(on: bool, k: &DftKnobs) -> Result<Option<ScanMap>, Vec<Diagnostic>> {
    if !on {
        return Ok(None);
    }
    let twin = if k.no_scan_twin == "exclude" {
        NoScanTwin::Exclude
    } else {
        NoScanTwin::Mux
    };
    ScanMap::new(&k.exclude, twin).map(Some)
}
