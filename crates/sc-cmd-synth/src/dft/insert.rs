//! `dft.insert`: stitches the scannable flops into scan chains.
//!
//! The command runs the rule check (`sc_dft::check`) with the planned test ports, refuses any
//! violation except an asynchronous control driven from inside the design (which it fixes), and
//! calls `sc_dft::insert` in one transaction. Port names are parameters of the command (the knob
//! system has no free text); the numbers and choices are the knobs `dft.chains`,
//! `dft.max_length`, `dft.mix`, `dft.gate_test_enable` and `dft.reset_fix`.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_dft::codes::{ALREADY_SCANNED, MIX_CLOCKS};
use sc_dft::{InsertOpts, Mix, RuleOpts, ScanRecord, TestConstants, TestSignal};
use sc_kernel::Ctx;
use sc_sat::SatKnobs;
use sc_synth::{DontUse, NoScanTwin, ScanMap, usable};
use sc_text::glob::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DftKnobs;
use super::check::UnscannedOut;
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(InsertCmd));
}

/// The select of the output multiplexer of a shared scan out.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SelectParam {
    /// The scan enable.
    #[default]
    ScanEnable,
    /// The test mode.
    TestMode,
}

/// The parameters of `dft.insert`. The numbers and choices are the knobs `dft.*`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InsertParams {
    /// The name of the scan enable port. A port of the top module with this name is used (an
    /// RTL test enable); a missing one is created. Default `scan_en`: an existing input of that
    /// name is used only when nothing reads it, else another name is taken (a note).
    #[serde(default)]
    pub scan_enable: Option<String>,
    /// The name of the test mode port, created only when something reads it. Default
    /// `test_mode`.
    #[serde(default)]
    pub test_mode: Option<String>,
    /// The names of the scan in ports to create, one per chain. Default `scan_in_<n>`.
    #[serde(default)]
    pub scan_in: Vec<String>,
    /// The names of the scan out ports to create, one per chain. Default `scan_out_<n>`.
    #[serde(default)]
    pub scan_out: Vec<String>,
    /// Functional input ports of the top module that carry the scan in, one per chain.
    #[serde(default)]
    pub shared_scan_in: Vec<String>,
    /// Functional output ports of the top module that carry the scan out, one per chain. A
    /// multiplexer in front of each port selects the scan out in test.
    #[serde(default)]
    pub shared_scan_out: Vec<String>,
    /// The select of the multiplexer of a shared scan out. Default `scan_enable`: the scan
    /// enable inside the design, which with `shared_scan_enable` is gated by the test mode, so
    /// the functional output is unchanged whenever the test mode is 0, and in capture (scan
    /// enable 0) the functional output is visible to the tester.
    #[serde(default)]
    pub shared_out_select: SelectParam,
    /// An existing input port of the top module that carries the scan enable, shared with its
    /// function. The scan enable inside the design is the test mode AND this port, so with the
    /// test mode at 0 it is 0 whatever the port does. Needs `test_mode` (`DFT0060`); the
    /// parameter `scan_enable` is not used then.
    #[serde(default)]
    pub shared_scan_enable: Option<String>,
}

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

/// The output of `dft.insert`.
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

struct InsertCmd;

fn signal(s: &str) -> TestSignal {
    if s == "test_mode" {
        TestSignal::TestMode
    } else {
        TestSignal::ScanEnable
    }
}

impl Command<Ctx> for InsertCmd {
    type Params = InsertParams;
    type Output = Inserted;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "dft.insert",
            "Stitch the scannable flops into scan chains",
            CommandKind::Mutation,
            Stability::Experimental,
            &["dft", "sat", "synth.dont_use"],
            &[],
        )
        .with_description(
            "Puts the flops that `dft.check` finds scannable into scan chains. Run `synth.map` with `dft.scan` on first, so each flop is a scan cell or sits behind the multiplexer of the test-ready mapping, and the `uniquify` stage of `synthesize` so each module is instantiated once.\n\n\
            The flops are grouped by domain, a clock port and its edge (with `dft.mix = edges`, a clock port: its falling-edge flops come before its rising-edge flops). Each group gets `dft.chains` chains, or as many as `dft.max_length` needs, and the flops are dealt to them in the order of hierarchy path and instance name, so the lengths differ by at most one. The scan in of each cell takes the scan out of the cell before it, across module boundaries through ports added for the link. A cell whose scan out is the complement of its value (a cell with only a complement output) is recorded as inverting.\n\n\
            The scan enable port (`scan_enable`, default `scan_en`) is created when the top module has none. A port with the default name that exists is used when nothing reads it (`DFT0028`); when it is read, another name is taken (`DFT0029`); a port named in the parameter is used as it is. The test mode port (`test_mode`, default `test_mode`) is created only when something reads it. Chains get dedicated ports `scan_in_<n>` and `scan_out_<n>` (or the names in `scan_in` and `scan_out`), or share functional ports (`shared_scan_in`, `shared_scan_out`, one per chain); a shared scan out gets a multiplexer in front of its port, selected by `shared_out_select`. With `shared_scan_enable` (an existing input, with `test_mode`) the scan enable is shared with a functional input too: one AND cell makes the scan enable of the design from the test mode and that input, so it is 0 whenever the test mode is 0 (`DFT0060` without a test mode) and no port is added. Each port created is a note (`DFT0024` to `DFT0027`).\n\n\
            The test pin of a clock gate that is tied to 0 is wired to the signal of `dft.gate_test_enable`; a gate whose test enable is open in shift (an RTL test enable port, named as `scan_enable` or `test_mode`) is kept. Both are counted (`DFT0040`). With `dft.reset_fix` at `hold_inactive`, an asynchronous set or reset driven from inside the design gets a gate on the test mode, so it is inactive in test (`DFT0041`); one driven from a top input is held at its inactive value by the record (`DFT0042`). The record of the chains is stored in the design (`scan`).\n\n\
            A violation of the rules other than an internal asynchronous control stops the command (`DFT0033`). The libraries need an inverter, an AND and an OR cell and a multiplexer (or AND-OR) cell where the insertion uses them (`DFT0037`). `dft.mix = clocks` is an error (`DFT0030`). The result is the same at any thread count.",
        )
        .with_examples(const { &[
            Example::flow(
                "Map with scan cells and stitch one chain",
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
params = { from = "map", to = "map" }
knobs = { "dft.scan" = true }

[[step]]
path = "insert"
command = "dft.insert"
knobs = { "dft.chains" = 1 }
"#,
            ).with_worker(),
        ]})
        .with_plain_strings(&[
            "scan_enable",
            "test_mode",
            "scan_in",
            "scan_out",
            "shared_scan_in",
            "shared_scan_out",
            "shared_scan_enable",
        ])
        .with_see_also(&["dft.check", "synthesize"])
        .with_diagnostics(&[
            "DFT0006", "DFT0019", "DFT0024", "DFT0025", "DFT0026", "DFT0027", "DFT0028", "DFT0029",
            "DFT0030", "DFT0031", "DFT0032", "DFT0033", "DFT0034", "DFT0035", "DFT0036", "DFT0037",
            "DFT0038", "DFT0039", "DFT0040", "DFT0041", "DFT0042", "DFT0043", "DFT0060", "SYN1305",
        ])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
        .with_phases(&["check", "insert"])
    }

    #[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
    fn run(&self, ctx: &mut Ctx, p: InsertParams) -> Result<Inserted, Diagnostic> {
        let k = DftKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        let mix = match k.mix.as_str() {
            "edges" => Mix::Edges,
            "clocks" => {
                return Err(Diagnostic::new(
                    MIX_CLOCKS,
                    "`dft.mix = clocks` is not offered: use `none` or `edges`",
                ));
            }
            _ => Mix::None,
        };
        let twin = if k.no_scan_twin == "exclude" {
            NoScanTwin::Exclude
        } else {
            NoScanTwin::Mux
        };
        if let Err(diags) = ScanMap::new(&k.exclude, twin) {
            return Err(fail(ctx, diags, "reading dft.exclude"));
        }
        let rule_opts = RuleOpts {
            exclude: k.exclude.iter().map(|g| Pattern::parse(g)).collect(),
            no_scan_twin_mux: twin == NoScanTwin::Mux,
            conflicts: u64::try_from(sat.inproc_conflicts).unwrap_or(1),
        };
        let opts = InsertOpts {
            scan_enable: p.scan_enable.clone(),
            test_mode: p.test_mode.clone(),
            chains: usize::try_from(k.chains).unwrap_or(1),
            max_length: usize::try_from(k.max_length).unwrap_or(0),
            mix,
            scan_in: p.scan_in,
            scan_out: p.scan_out,
            shared_scan_in: p.shared_scan_in,
            shared_scan_out: p.shared_scan_out,
            shared_scan_enable: p.shared_scan_enable.clone(),
            shared_out_select: match p.shared_out_select {
                SelectParam::ScanEnable => TestSignal::ScanEnable,
                SelectParam::TestMode => TestSignal::TestMode,
            },
            gate_test_enable: signal(&k.gate_test_enable),
            reset_fix: k.reset_fix == "hold_inactive",
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_dft::codes::NO_LIBRARY,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        if ScanRecord::of(design).is_some() {
            return Err(Diagnostic::new(
                ALREADY_SCANNED,
                "the design has a scan record already: `dft.insert` runs once",
            ));
        }
        // The test ports that exist are held at their test values; the others are created.
        let mut consts = TestConstants::default();
        for (name, explicit, shift, capture) in [
            // A shared scan enable is a functional input: the rule check does not hold it.
            (
                p.scan_enable
                    .as_deref()
                    .filter(|_| p.shared_scan_enable.is_none())
                    .unwrap_or(sc_dft::insert::DEFAULT_SCAN_ENABLE),
                p.scan_enable.is_some() && p.shared_scan_enable.is_none(),
                true,
                false,
            ),
            (
                p.test_mode
                    .as_deref()
                    .unwrap_or(sc_dft::insert::DEFAULT_TEST_MODE),
                p.test_mode.is_some(),
                true,
                true,
            ),
        ] {
            // Only a port that the insertion will use is held: a default name that the design
            // reads is a functional port, and the insertion takes another name.
            if let Some(port) = sc_dft::existing_test_port(design, name, explicit) {
                consts.functional.push((port, false));
                consts.shift.push((port, shift));
                consts.capture.push((port, capture));
            }
        }
        let phase = ctx.env.live.phase("check");
        let rules = sc_dft::check(design, libs, &consts, &rule_opts, 0)?;
        drop(phase);
        for n in rules.notes.iter().cloned() {
            ctx.env.emit(n);
        }
        let blocking: Vec<Diagnostic> = rules
            .violations
            .iter()
            .filter(|v| v.code().as_str() != "DFT0006" || !opts.reset_fix)
            .cloned()
            .collect();
        if !blocking.is_empty() {
            return Err(fail(
                ctx,
                blocking,
                "the scan rule check before the insertion",
            ));
        }
        let _phase = ctx.env.live.phase("insert");
        let mut txn = ctx.db.begin();
        let report =
            match sc_dft::insert(&mut txn, libs, &rules, &opts, &|m| usable(m, &dont_use), 0) {
                Ok(r) => r,
                Err(e) => {
                    drop(txn);
                    return Err(e);
                }
            };
        let _ = txn.commit("dft.insert");
        for n in report.notes.iter().cloned() {
            ctx.env.emit(n);
        }
        let after = ctx.db.snapshot();
        let name = |d: &sc_db::Design, p: sc_core::id::PortId| d.port_names(p.raw()).0;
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
