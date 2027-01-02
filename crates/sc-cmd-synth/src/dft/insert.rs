//! The `scan` stage of `synthesize`: stitches the scannable flops into scan chains.
//!
//! The work is the pass `scan` of `sc-synth` on a netlist subject (the database is lent to the
//! subject through `with_subject`). The stage body is the pass, its output and the notes. The
//! names of the test ports are the `scan_ports` of `synthesize`; the numbers and choices are the
//! knobs `dft.chains`, `dft.max_length`, `dft.mix`, `dft.gate_test_enable` and `dft.reset_fix`.

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use craft_pass::{NoCheck, run_pass};
use sc_dft::ScanRecord;
use sc_synth::{Scan, ScanPorts, with_subject};
use schemars::JsonSchema;
use serde::Serialize;

use super::check::UnscannedOut;
use crate::tie::PassKnobs;

/// One chain of the result.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ChainOut {
    /// The chain name.
    pub name: String,
    /// The clock port of its domain.
    pub clock: String,
    /// The edge of its domain: `rising` or `falling`.
    pub edge: String,
    /// The number of cells.
    pub length: u64,
    /// The runs of cells in one module.
    pub segments: u64,
    /// The cells whose scan out shows the complement.
    pub inverting: u64,
    /// The scan in port.
    pub scan_in: String,
    /// The scan out port.
    pub scan_out: String,
}

/// A top port that the record holds in test, besides the scan enable and the test mode.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct HeldOut {
    /// The port.
    pub port: String,
    /// The value while a chain shifts.
    pub shift: bool,
    /// The value in functional mode; none for a port that is free then (a held reset).
    pub functional: Option<bool>,
}

/// The output of the `scan` stage of `synthesize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Inserted {
    /// The chains.
    pub chains: Vec<ChainOut>,
    /// The flops in chains.
    pub scanned: u64,
    /// The flops that are not scanned, by class (`dft.check`).
    pub unscanned: Vec<UnscannedOut>,
    /// The ports added to the top module.
    pub ports_created: Vec<String>,
    /// The scan enable port of the record: created, or an existing port of the top module.
    pub scan_enable: String,
    /// The scan enable port is a functional input gated by the test mode (`shared_scan_enable`).
    pub scan_enable_shared: bool,
    /// The test mode port of the record; none when nothing reads one.
    pub test_mode: Option<String>,
    /// Clock gates whose tied test pin was wired to the test signal.
    pub gates_rewired: u64,
    /// Clock gates whose test enable was kept as it was.
    pub gates_kept: u64,
    /// Asynchronous controls from inside the design forced inactive in test mode.
    pub reset_fixes: u64,
    /// The gates that did it.
    pub reset_gates: u64,
    /// Top ports held at their inactive value for the asynchronous controls they drive.
    pub held_ports: u64,
    /// The ports of the record held in test besides the scan enable and the test mode, by port,
    /// with their values in shift and in functional mode.
    pub held: Vec<HeldOut>,
    /// Chain cells that go through the multiplexer of the test-ready mapping.
    pub mux_cells: u64,
    /// Cells added by the insertion, with the multiplexers of the mapping.
    pub added_cells: u64,
}

/// The parameters of the stage: the names of the test ports.
pub(crate) type ScanParams = ScanPorts;

pub(crate) struct ScanCmd;

impl Command<Ctx> for ScanCmd {
    type Params = ScanParams;
    type Output = Inserted;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "scan",
            "Stitch the scannable flops into scan chains",
            CommandKind::Mutation,
            Stability::Experimental,
            &["dft", "sat", "synth.dont_use", "synth.self_check_patterns", "run.self_check"],
            &[],
        )
        .with_description(
            "Puts the flops that `dft.check` finds scannable into scan chains. It runs after the technology map with `scan` on, so each flop is a scan cell or sits behind the multiplexer of the test-ready mapping, and after the `uniquify` stage so each module is instantiated once.\n\n\
            The rule check of `dft.check` runs first, with the planned test ports. Every violation stops the stage (`DFT0033`) except an asynchronous control driven from inside the design, which the stage fixes. The flops are grouped by domain, a clock port and its edge (with `dft.mix = edges`, a clock port: its falling-edge flops come before its rising-edge flops). Each group gets `dft.chains` chains, or as many as `dft.max_length` needs, and the flops are dealt to them in the order of hierarchy path and instance name, so the lengths differ by at most one. The scan in of each cell takes the scan out of the cell before it, across module boundaries through ports added for the link. A cell whose scan out is the complement of its value (a cell with only a complement output) is recorded as inverting.\n\n\
            The scan enable port (`scan_enable` of `scan_ports`, default `scan_en`) is created when the top module has none. A port with the default name that exists is used when nothing reads it (`DFT0028`); when it is read, another name is taken (`DFT0029`); a port named in `scan_ports` is used as it is. The test mode port (`test_mode`, default `test_mode`) is created only when something reads it. Chains get dedicated ports `scan_in_<n>` and `scan_out_<n>` (or the names in `scan_in` and `scan_out`), or share functional ports (`shared_scan_in`, `shared_scan_out`, one per chain); a shared scan out gets a multiplexer in front of its port, selected by `shared_out_select`. With `shared_scan_enable` (an existing input, with `test_mode`) the scan enable is shared with a functional input too: one AND cell makes the scan enable of the design from the test mode and that input, so it is 0 whenever the test mode is 0 (`DFT0060` without a test mode) and no port is added. Each port created is a note (`DFT0024` to `DFT0027`).\n\n\
            The test pin of a clock gate that is tied to 0 is wired to the signal of `dft.gate_test_enable`; a gate whose test enable is open in shift (an RTL test enable port, named as `scan_enable` or `test_mode`) is kept. Both are counted (`DFT0040`). With `dft.reset_fix` at `hold_inactive`, an asynchronous set or reset driven from inside the design gets a gate on the test mode, so it is inactive in test (`DFT0041`); one driven from a top input is held at its inactive value by the record (`DFT0042`). The record of the chains is stored in the design (`scan`).\n\n\
            The libraries need an inverter, an AND and an OR cell and a multiplexer (or AND-OR) cell where the insertion uses them (`DFT0037`). `dft.mix = clocks` is an error (`DFT0030`). The result is the same at any thread count.",
        )
        .with_see_also(&["dft.check", "synthesize"])
        .with_diagnostics(&[
            "DFT0006", "DFT0019", "DFT0024", "DFT0025", "DFT0026", "DFT0027", "DFT0028", "DFT0029",
            "DFT0030", "DFT0031", "DFT0032", "DFT0033", "DFT0034", "DFT0035", "DFT0036", "DFT0037",
            "DFT0038", "DFT0039", "DFT0040", "DFT0041", "DFT0042", "DFT0043", "DFT0060", "SYN1305",
            "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1607",
        ])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
        .with_phases(&["check", "insert"])
    }

    fn run(&self, ctx: &mut Ctx, ports: ScanParams) -> Result<Inserted, Diagnostic> {
        ctx.env.job.check()?;
        let mut pass = Scan::new(ports);
        let plan = ctx
            .env
            .pipeline_plan_or(crate::pipelines::SCAN.default_plan());
        let values = ctx.env.pass_knobs_of(&plan, Scan::META.name);
        // The database is lent to the subject for the run and the knobs of the step are put
        // back, whatever happens.
        {
            let guard = PassKnobs::swap(&mut ctx.env, values);
            let env = &mut *guard.env;
            with_subject(&mut ctx.db, |subject| {
                run_pass(env, &mut pass, subject, &NoCheck)
            })?;
        }
        let (Some(rules), Some(report)) = (pass.rules.take(), pass.report.take()) else {
            return Err(Diagnostic::new(
                sc_synth::codes::SYN0001,
                "the pass scan kept no report of the insertion it made",
            ));
        };
        let after = ctx.db.snapshot();
        let name = |d: &craft_db::Design, p: craft_core::id::PortId| d.port_names(p.raw()).0;
        let unscanned: Vec<UnscannedOut> = rules
            .classes
            .iter()
            .zip(&rules.first_names)
            .map(|((c, v), first)| UnscannedOut {
                class: c.name().to_owned(),
                count: v.len() as u64,
                first: first.clone(),
            })
            .collect();
        let held: Vec<HeldOut> = ScanRecord::of(&after.design)
            .map(|r| {
                r.ports
                    .held
                    .iter()
                    .map(|(p, v)| HeldOut {
                        port: name(&after.design, *p),
                        shift: v.shift,
                        functional: v.functional,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (scan_enable, test_mode, scan_enable_shared) = match ScanRecord::of(&after.design) {
            Some(r) => (
                name(&after.design, r.ports.scan_enable),
                r.ports.test_mode.map(|p| name(&after.design, p)),
                r.ports.gated,
            ),
            None => (String::new(), None, false),
        };
        Ok(Inserted {
            scan_enable,
            scan_enable_shared,
            test_mode,
            scanned: report.chains.iter().map(|c| c.length as u64).sum(),
            chains: report
                .chains
                .iter()
                .map(|c| ChainOut {
                    name: c.name.clone(),
                    clock: name(&after.design, c.domain.clock),
                    edge: if c.domain.edge == sc_dft::Edge::Rising {
                        "rising"
                    } else {
                        "falling"
                    }
                    .to_owned(),
                    length: c.length as u64,
                    segments: c.segments as u64,
                    inverting: c.inverting as u64,
                    scan_in: c.scan_in.clone(),
                    scan_out: c.scan_out.clone(),
                })
                .collect(),
            unscanned,
            ports_created: report.ports_created,
            gates_rewired: report.gates_rewired as u64,
            gates_kept: report.gates_kept as u64,
            reset_fixes: report.reset_fixes as u64,
            reset_gates: report.reset_gates as u64,
            held_ports: report.held_ports as u64,
            held,
            mux_cells: report.mux_cells as u64,
            added_cells: report.inserted as u64,
        })
    }
}
