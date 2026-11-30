//! `dft.check`: the scan rule check of the design.
//!
//! The command is a query. It runs the rules of `sc_dft::check` (clock reaches a top port in
//! test mode, asynchronous controls inactive, clock gates open in shift, latches counted) with
//! the test constants of the scan record, or, before the chains are inserted, of the ports
//! `scan_en` and `test_mode`. It counts every flop that is not scanned by
//! class, and fails with the broken rules.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_core::id::PortId;
use sc_dft::codes::NO_TEST_PORT;
use sc_dft::{RuleOpts, ScanRecord, TestConstants, UnscannedClass};
use sc_kernel::Ctx;
use sc_sat::SatKnobs;
use sc_synth::{NoScanTwin, ScanMap};
use sc_text::glob::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DftKnobs;

/// The default names of the scan enable port and the test mode port the rule check looks for
/// before the insertion.
const SCAN_ENABLE: &str = sc_dft::insert::DEFAULT_SCAN_ENABLE;
const TEST_MODE: &str = sc_dft::insert::DEFAULT_TEST_MODE;

use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(CheckCmd));
}

/// The parameters of `dft.check`. The knobs `dft` and `sat` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckParams {
    /// The name of the scan enable port, as given to `scan_ports` of `synthesize`. Used before the insertion;
    /// with a scan record the record's port is used. Default `scan_en`.
    #[serde(default)]
    pub scan_enable: Option<String>,
    /// The name of the test mode port, as given to `scan_ports` of `synthesize`. Default `test_mode`.
    #[serde(default)]
    pub test_mode: Option<String>,
}

/// A class of flops that are not scanned.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UnscannedOut {
    /// The class: `excluded_by_user`, `uncontrollable_clock`, `no_scan_twin_excluded`,
    /// `in_macro` or `not_a_flop`.
    pub class: String,
    /// How many.
    pub count: u64,
    /// The first names, `path/name`.
    pub first: Vec<String>,
}

/// The clock gates by what they do in shift.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct GatesOut {
    /// All clock gate cells.
    pub total: u64,
    /// Open: the enable or the test pin is 1.
    pub open: u64,
    /// The test pin is tied to 0.
    pub tied_off: u64,
    /// The test pin is driven by logic that the test constants do not fix.
    pub logic: u64,
    /// The cell has no test pin and is not open.
    pub no_test_pin: u64,
}

/// The output of `dft.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Checked {
    /// The flops that can be scanned.
    pub scannable: u64,
    /// The flops, scannable or not (latches and macros are not flops).
    pub flops: u64,
    /// The cells that are not scanned, by class; classes with none are left out.
    pub unscanned: Vec<UnscannedOut>,
    /// The clock gates.
    pub gates: GatesOut,
    /// The questions the solver left open (`DFT0010`).
    pub undecided: u64,
    /// The chains of the record that were checked.
    pub chains: u64,
    /// The chain cells of the record that were checked.
    pub chain_cells: u64,
    /// The links of the chains the shift proof covered: one more than the cells of each chain.
    pub links: u64,
    /// The links proved.
    pub links_proved: u64,
    /// The links the budget did not decide (`DFT0048`).
    pub links_undecided: u64,
}

struct CheckCmd;

/// The port of the top module called `name`.
pub(super) fn top_port(d: &sc_db::Design, name: &str) -> Option<PortId> {
    let top = d.top?;
    d.module_ports(top).into_iter().find_map(|p| {
        let (n, bit) = d.port_names(p);
        (n == name && bit.is_none()).then(|| PortId::new(p))
    })
}

impl Command<Ctx> for CheckCmd {
    type Params = CheckParams;
    type Output = Checked;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "dft.check",
            "Check the scan rules and the scan chains",
            CommandKind::Query,
            Stability::Experimental,
            &["dft", "sat"],
            &[],
        )
        .with_description(
            "Checks the design against the scan design rules and counts every flop that is not scanned. With the test ports at their test values (scan enable 1 and test mode 1 while a chain shifts, scan enable 0 and test mode 1 while the capture clock pulses), it checks for each flop that is not left out by `dft.exclude` (and, with `dft.no_scan_twin = exclude`, that has a scan cell) that its clock traces back to a top input through buffers, inverters, clock gates that are open in shift and logic that is transparent under the test constants (the flop is otherwise counted as `uncontrollable_clock`, `DFT0012`), and that its asynchronous set and reset are inactive and held from outside (`DFT0006`, `DFT0007`). Where the propagation of the constants leaves a net on a clock or control path unknown, the solver decides whether it is constant within `sat.inproc_conflicts` conflicts; a query it cannot decide is the warning `DFT0010` and a count. Latches (`DFT0015`) and macros (`DFT0014`) are counted. Each class of unscanned flops has its own code and gives its count and its first names. The clock gates are counted by what their test pin does (`DFT0016`); with a scan record in the design a gate that is not open in shift is `DFT0009`.\n\n\
            The test constants are those of the scan record when the design has one. Before the insertion they come from the ports of the top module named by the parameters `scan_enable` and `test_mode` (defaults `scan_en` and `test_mode`); a port that is not there is a note (`DFT0019`) and the check runs without a value for it. With a scan record the command also checks the chains: a cell that was deleted is `DFT0001`, a scan pin that is gone `DFT0002`, a port that is gone `DFT0003`, a cell whose clock does not reach the clock port and edge of its chain `DFT0004`, a scan pin without a net `DFT0020`, a cell that the insertion added and that was deleted `DFT0021`, a scannable flop in no chain `DFT0022` and a cell in the chains twice `DFT0023`; the first four of these name the chain and the position (counted from 0).\n\n\
            With a scan record the command then proves every link of every chain under the shift constants (scan enable 1, test mode 1, resets inactive). A chain of `n` cells has `n + 1` links: the way into each cell, and the way from the last cell to the scan out port. Each link has two parts: the scan in pin of the cell carries the value at the scan out pin of the previous cell (the first cell: the scan in port; the end: the scan out port carries the last cell), with buffers and multiplexers that the constants resolve on the way, and the cell, when it takes a clock edge, shows the value at its scan in pin at its scan out pin with the inversion the record names. The proof follows nets across module boundaries and uses the solver where the constants leave logic in the link, within `sat.inproc_conflicts` conflicts. A link whose data does not arrive is `DFT0046`, a cell that does not take its scan in pin as recorded is `DFT0047`; both fail the command and name the chain and the position (counted from 0). A link the solver does not decide is the warning `DFT0048` and a count; it does not fail the command. The result counts the links, the proved links and the undecided links.\n\n\
            A module that is instantiated more than once is `DFT0005` (run the `uniquify` stage of `synthesize`), and a combinational loop `DFT0008`. Any rule that is broken fails the command; the classes and the gates are notes and do not. The command changes nothing in the design. The result is the same at any thread count.",
        )
        .with_examples(const { &[
            Example::flow(
                "Map a register behind a select with scan cells and check the rules",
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
path = "check"
command = "dft.check"
"#,
            ).with_worker(),
        ]})
        .with_plain_strings(&["scan_enable", "test_mode"])
        .with_see_also(&["synthesize", "dft.report"])
        .with_diagnostics(&[
            "DFT0001", "DFT0002", "DFT0003", "DFT0004", "DFT0005", "DFT0006", "DFT0007",
            "DFT0008", "DFT0009", "DFT0010", "DFT0011", "DFT0012", "DFT0013", "DFT0014",
            "DFT0015", "DFT0016", "DFT0017", "DFT0018", "DFT0019", "DFT0020", "DFT0021", "DFT0022",
            "DFT0023", "DFT0046", "DFT0047", "DFT0048", "SYN1305",
        ])
        .with_phases(&["check"])
    }

    #[allow(clippy::too_many_lines, reason = "one query in the order of its steps")]
    fn run(&self, ctx: &mut Ctx, params: CheckParams) -> Result<Checked, Diagnostic> {
        let k = DftKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        let twin = if k.no_scan_twin == "exclude" {
            NoScanTwin::Exclude
        } else {
            NoScanTwin::Mux
        };
        // The patterns are checked the way the stage `map` checks them.
        if let Err(diags) = ScanMap::new(&k.exclude, twin) {
            return Err(fail(ctx, diags, "reading dft.exclude"));
        }
        let opts = RuleOpts {
            exclude: k.exclude.iter().map(|g| Pattern::parse(g)).collect(),
            no_scan_twin_mux: twin == NoScanTwin::Mux,
            conflicts: u64::try_from(sat.inproc_conflicts).unwrap_or(1),
        };
        ctx.env.job.check()?;
        let _phase = ctx.env.live.phase("check");
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_dft::codes::NO_LIBRARY,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let consts = if let Some(rec) = ScanRecord::of(design) {
            TestConstants::of_record(rec)
        } else {
            let mut c = TestConstants::default();
            let names = [
                params.scan_enable.as_deref().unwrap_or(SCAN_ENABLE),
                params.test_mode.as_deref().unwrap_or(TEST_MODE),
            ];
            for (role, name, shift, capture) in [
                ("scan enable", names[0], true, false),
                ("test mode", names[1], true, true),
            ] {
                match top_port(design, name) {
                    Some(p) => {
                        c.functional.push((p, false));
                        c.shift.push((p, shift));
                        c.capture.push((p, capture));
                    }
                    None => ctx.env.emit(Diagnostic::new(
                        NO_TEST_PORT,
                        format!(
                            "the {role} port `{name}` is not a port of the top module and the design has no scan record: the rule check runs without a value for it"
                        ),
                    )),
                }
            }
            c
        };
        let report = sc_dft::check(design, libs, &consts, &opts, 0)?;
        for n in report.notes.iter().cloned() {
            ctx.env.emit(n);
        }
        if !report.violations.is_empty() {
            return Err(fail(ctx, report.violations, "the scan rule check"));
        }
        // With a record, every link of every chain under the shift constants.
        let shift = match ScanRecord::of(design) {
            Some(rec) => {
                ctx.env.job.check()?;
                Some(sc_dft::shift::prove(design, libs, rec, opts.conflicts, 0)?)
            }
            None => None,
        };
        if let Some(sh) = &shift {
            for w in sh.warnings() {
                ctx.env.emit(w);
            }
            let errors = sh.errors();
            if !errors.is_empty() {
                return Err(fail(ctx, errors, "the shift proof"));
            }
        }
        let unscanned: Vec<UnscannedOut> = report
            .classes
            .iter()
            .zip(&report.first_names)
            .map(|((c, v), first)| UnscannedOut {
                class: c.name().to_owned(),
                count: v.len() as u64,
                first: first.clone(),
            })
            .collect();
        let not_flops =
            report.count(UnscannedClass::InMacro) + report.count(UnscannedClass::NotAFlop);
        let total: usize = report.scannable.len()
            + report.classes.iter().map(|c| c.1.len()).sum::<usize>()
            - not_flops;
        Ok(Checked {
            scannable: report.scannable.len() as u64,
            flops: total as u64,
            unscanned,
            gates: GatesOut {
                total: report.gates.gates as u64,
                open: report.gates.open as u64,
                tied_off: report.gates.tied_off as u64,
                logic: report.gates.logic as u64,
                no_test_pin: report.gates.no_test_pin as u64,
            },
            undecided: report.undecided as u64,
            chains: report.chains_checked as u64,
            chain_cells: report.cells_checked as u64,
            links: shift.as_ref().map_or(0, |s| s.links as u64),
            links_proved: shift.as_ref().map_or(0, |s| s.proved as u64),
            links_undecided: shift.as_ref().map_or(0, |s| s.undecided.len() as u64),
        })
    }
}
