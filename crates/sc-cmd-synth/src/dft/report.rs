//! `dft.report`: the scan chains of the record: lengths, ends, inversions, scan wirelength and
//! the flops that are not scanned.
//!
//! A query. The scan wirelength is reported when the design is flat and placed; otherwise the
//! fields are left out.

use std::collections::BTreeMap;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_dft::codes::{CELL_UNPLACED, NO_LIBRARY, NO_RECORD, NOT_FLAT, WL_LEFT_OUT};
use sc_dft::reorder::measure;
use sc_dft::{RuleOpts, ScanEnd, ScanRecord, TestConstants};
use sc_kernel::Ctx;
use sc_sat::SatKnobs;
use sc_synth::NoScanTwin;
use sc_text::glob::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DftKnobs;
use super::check::UnscannedOut;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReportCmd));
}

/// The parameters of `dft.report`: none.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportParams {}

/// One chain of the report.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ChainReport {
    /// The chain name.
    pub name: String,
    /// The clock port of its domain.
    pub clock: String,
    /// The edge of its domain: `rising` or `falling`.
    pub edge: String,
    /// The partition.
    pub partition: String,
    /// The cells.
    pub length: u64,
    /// The scan in port.
    pub scan_in: String,
    /// The scan out port.
    pub scan_out: String,
    /// The cells whose scan out shows the complement of their scan in.
    pub inversions: u64,
    /// The cells the record fixes in a reorder.
    pub fixed: u64,
    /// The scan wirelength in micrometres, when the design is flat and placed.
    pub scan_wl_um: Option<f64>,
}

/// The output of `dft.report`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Reported {
    /// The chains.
    pub chains: u64,
    /// The cells of all chains (the flops in chains).
    pub scan_flops: u64,
    /// The cells of the longest chain.
    pub chain_len_max: u64,
    /// The cells of the shortest chain.
    pub chain_len_min: u64,
    /// The cells that invert, in all chains.
    pub inversions: u64,
    /// The scan wirelength of all chains in micrometres, when the design is flat and placed.
    pub scan_wl_um: Option<f64>,
    /// The chain cells whose scan wirelength is left out because the design is not flat or a
    /// cell is not placed (`DFT0058`); 0 when the wirelength is reported.
    pub scan_wl_left_out_cells: u64,
    /// The flops that are not scanned, by class; classes with none are left out.
    pub unscanned: Vec<UnscannedOut>,
    /// The number of flops that are not scanned, by class; the same classes as `unscanned`.
    pub unscanned_classes: BTreeMap<String, u64>,
    /// Each chain.
    pub chain_list: Vec<ChainReport>,
}

struct ReportCmd;

#[allow(
    clippy::cast_precision_loss,
    reason = "a wirelength in nanometres is far below 2^53"
)]
fn um(dbu: u64, dpm: u32) -> f64 {
    if dpm == 0 {
        return 0.0;
    }
    dbu as f64 / f64::from(dpm)
}

impl Command<Ctx> for ReportCmd {
    type Params = ReportParams;
    type Output = Reported;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "dft.report",
            "Report the scan chains",
            CommandKind::Query,
            Stability::Experimental,
            &["dft", "sat"],
            &[],
        )
        .with_description(
            "Reports the scan chains of the scan record: for each chain its name, domain (clock port and edge), partition, length, scan in and scan out ports, the number of cells that invert and of cells the record fixes, and its scan wirelength; and for all chains the number of flops in chains, the longest and shortest chain, and the flops that are not scanned by class (as `dft.check` finds them). The scan wirelength is the sum of the Manhattan distances from the scan out pin of each cell to the scan in pin of the next, with the scan in and scan out ports at the ends (an end port with no placed pin leaves its link out); it is reported when the design is flat and every chain cell is placed, and left out otherwise: the output counts the cells it leaves out (`scan_wl_left_out_cells`) and the note `DFT0058` gives the cause (a cell below the top module, `DFT0051`, or not placed, `DFT0052`).\n\n\
            The command changes nothing. It does not fail on a rule violation: `dft.check` does. A design without a scan record is `DFT0050`. The result is the same at any thread count.",
        )
        .with_examples(const { &[
            Example::flow(
                "Stitch a chain, place the design and report it",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synthesize"
params = { from = "lower", to = "lower" }

[[step]]
path = "opt"
command = "synthesize"
params = { from = "logic_opt", to = "logic_opt" }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "map"
command = "synthesize"
params = { from = "map", to = "map", scan = true }

[[step]]
path = "insert"
command = "synthesize"
params = { from = "scan", to = "scan", scan = true }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "report"
command = "dft.report"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["dft.check", "synthesize", "dft.reorder"])
        .with_diagnostics(&["DFT0050", "DFT0058"])
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
        .with_phases(&["report"])
    }

    fn run(&self, ctx: &mut Ctx, _: ReportParams) -> Result<Reported, Diagnostic> {
        let k = DftKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        ctx.env.job.check()?;
        let _phase = ctx.env.live.phase("report");
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                NO_LIBRARY,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let Some(rec) = ScanRecord::of(design) else {
            return Err(Diagnostic::new(
                NO_RECORD,
                "the design has no scan record: run `synthesize` with `scan` first",
            ));
        };
        let total_cells: u64 = rec.chains.iter().map(|c| c.cells.len() as u64).sum();
        let (wl, left_out) = match measure(design, rec, 0) {
            Ok(v) => (Some(v), 0),
            Err(e) if e.code() == CELL_UNPLACED || e.code() == NOT_FLAT => {
                ctx.env.emit(Diagnostic::new(
                    WL_LEFT_OUT,
                    format!(
                        "the scan wirelength of {total_cells} chain cells is left out of the report ({}: {})",
                        e.code().as_str(),
                        e.message
                    ),
                ));
                (None, total_cells)
            }
            Err(e) => return Err(e),
        };
        let dpm = libs.dbu_per_micron();
        let twin = if k.no_scan_twin == "exclude" {
            NoScanTwin::Exclude
        } else {
            NoScanTwin::Mux
        };
        let opts = RuleOpts {
            exclude: k.exclude.iter().map(|g| Pattern::parse(g)).collect(),
            no_scan_twin_mux: twin == NoScanTwin::Mux,
            conflicts: u64::try_from(sat.inproc_conflicts).unwrap_or(1),
        };
        let rules = sc_dft::check(design, libs, &TestConstants::of_record(rec), &opts, 0)?;
        let unscanned: Vec<UnscannedOut> = rules
            .classes
            .iter()
            .zip(&rules.first_names)
            .filter(|((_, v), _)| !v.is_empty())
            .map(|((c, v), first)| UnscannedOut {
                class: c.name().to_owned(),
                count: v.len() as u64,
                first: first.clone(),
            })
            .collect();
        let unscanned_classes: BTreeMap<String, u64> = unscanned
            .iter()
            .map(|u| (u.class.clone(), u.count))
            .collect();
        let port = |e: ScanEnd| {
            let (ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. }) = e;
            design.port_names(p.raw()).0
        };
        let chain_list: Vec<ChainReport> = rec
            .chains
            .iter()
            .enumerate()
            .map(|(i, c)| ChainReport {
                name: c.name.clone(),
                clock: design.port_names(c.domain.clock.raw()).0,
                edge: if c.domain.edge == sc_dft::Edge::Rising {
                    "rising"
                } else {
                    "falling"
                }
                .to_owned(),
                partition: c.partition.clone(),
                length: c.cells.len() as u64,
                scan_in: port(c.scan_in),
                scan_out: port(c.scan_out),
                inversions: c.cells.iter().filter(|x| x.inverted).count() as u64,
                fixed: c.cells.iter().filter(|x| x.fixed).count() as u64,
                scan_wl_um: wl.as_ref().map(|w| um(w[i], dpm)),
            })
            .collect();
        let lens: Vec<u64> = chain_list.iter().map(|c| c.length).collect();
        Ok(Reported {
            chains: chain_list.len() as u64,
            scan_flops: lens.iter().sum(),
            chain_len_max: lens.iter().copied().max().unwrap_or(0),
            chain_len_min: lens.iter().copied().min().unwrap_or(0),
            inversions: chain_list.iter().map(|c| c.inversions).sum(),
            scan_wl_um: wl.as_ref().map(|w| um(w.iter().sum(), dpm)),
            scan_wl_left_out_cells: left_out,
            unscanned,
            unscanned_classes,
            chain_list,
        })
    }
}
