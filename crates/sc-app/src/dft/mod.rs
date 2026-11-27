//! The design for test knobs `dft.*`: what the flow asks of the scan chain steps, and what
//! `synth.map` reads from them for the test-ready mapping.

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_synth::{NoScanTwin, ScanMap};

mod check;
mod insert;
mod reorder;
mod report;
mod stil;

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
        /// The number of scan chains of each domain (a clock port and its edge) that `dft.insert` builds. With `dft.max_length` also set, the count is a lower bound and the length an upper bound.
        chains: i64 = 1, range(1, 1_000_000), proposed, experimental, semantic;
        /// The most flops in one scan chain, 0 for no limit. The chain count of a domain grows to keep the chains within it.
        max_length: i64 = 0, range(0, 1_000_000_000), proposed, experimental, semantic;
        /// How `dft.insert` forms the domains: `none` gives each clock port and edge its own chains; `edges` puts the falling-edge flops of one clock before its rising-edge flops in the same chains; `clocks` is not offered (error `DFT0030`).
        mix: String = "none", one_of("none", "edges", "clocks"), proposed, experimental, semantic;
        /// The signal that the test pin of a clock gate takes when `dft.insert` wires a tied test pin: the scan enable, or the test mode.
        gate_test_enable: String = "scan_enable", one_of("scan_enable", "test_mode"), proposed, experimental, semantic;
        /// What `dft.insert` does with an asynchronous set or reset that is driven from inside the design: `hold_inactive` puts a gate on the test mode in front of it so it is inactive in test; `off` leaves it, and the rule check then fails.
        reset_fix: String = "hold_inactive", one_of("hold_inactive", "off"), proposed, experimental, semantic;
        /// Reorder the scan chains by the placement in `dft.reorder`. Off, the step changes nothing and reports the scan wirelength of the chains as they are.
        reorder: bool = true, any, proposed, experimental, semantic;
        /// Let `dft.reorder` cut the cells of the chains of a partition into clusters by position and give each cluster to a chain, keeping the chain lengths. Off, each chain keeps its cells and only their order changes.
        reorder_rebalance: bool = true, any, proposed, experimental, semantic;
        /// The period of a test vector in the STIL protocol of `io.write_stil`, in nanoseconds: the period of the test clock of the tester. A vector applies the inputs at time 0, compares the outputs at a quarter of the period and pulses a clock from a half to three quarters of the period. Not giving the knob is the note `DFT0049`.
        test_period_ns: f64 = 100.0, range(0.004, 1_000_000.0), proposed, experimental, semantic;
    }
}

/// Adds the knobs of the design for test to `reg`.
pub(crate) fn add_all(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    sc_api::command::Registry::add_knobs(reg, DftKnobs::defs());
    check::add(reg);
    insert::add(reg);
    reorder::add(reg);
    report::add(reg);
    stil::add(reg);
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
