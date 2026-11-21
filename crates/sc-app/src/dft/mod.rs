//! The design for test knobs `dft.*`: what the flow asks of the scan chain steps, and what
//! `synth.map` reads from them for the test-ready mapping.

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_synth::{NoScanTwin, ScanMap};

use crate::registry::Registry;

mod check;

sc_api::knobs! {
    /// Knobs of the design for test steps.
    pub struct DftKnobs in "dft" {
        /// Map flops to scan cells. On, `synth.map` maps each flop to a scan cell
        /// of the libraries with its scan enable and scan in at 0, so the area and the timing of
        /// the mapping are those of the scan cell that a chain uses. A flop that no scan cell fits
        /// follows `dft.no_scan_twin`. Off, the mapping and the netlist are as without the knob.
        scan: bool = false, any, proposed, experimental, semantic;
        /// Instance name patterns of flops that stay plain flops and are not mapped to scan cells. `*` stands for any run of characters and `?` for one. A pattern is matched
        /// against the instance name of the flop within its module, such as `q_reg[5]`. The
        /// mapping counts them (`SYN1301`).
        exclude: Vec<String> = Vec::<String>::new(), any, proposed, experimental, semantic;
        /// What a flop gets when no scan cell of the libraries has its function: `mux` puts a
        /// library 2-input multiplexer in front of its data pin at mapping time, so the area and
        /// the timing see it, and the flop keeps its place among the scan flops; `exclude` leaves it a plain flop
        /// and counts it.
        no_scan_twin: String = "mux", one_of("mux", "exclude"), proposed, experimental, semantic;
    }
}

/// Adds the knobs of the design for test to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, DftKnobs::defs());
    check::add(reg);
}

/// The test-ready mapping `synth.map` runs with, or `None` when `dft.scan` is off.
///
/// # Errors
/// `SYN1305` for an entry of `dft.exclude` that is not a valid pattern.
pub(crate) fn scan_map(k: &DftKnobs) -> Result<Option<ScanMap>, Vec<Diagnostic>> {
    if !k.scan {
        return Ok(None);
    }
    let twin = if k.no_scan_twin == "exclude" {
        NoScanTwin::Exclude
    } else {
        NoScanTwin::Mux
    };
    ScanMap::new(&k.exclude, twin).map(Some)
}
