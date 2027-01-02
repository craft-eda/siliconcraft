//! `equiv.netlist`: the RTL of the design checked against a gate-level netlist.
//!
//! The command is a query. It runs the pinned slang worker in its `--ast-json` mode on the
//! request bundle that `elaborate` recorded, and hands the AST and the netlist file to
//! `fc_equiv::run::run_netlist_observed`, which reads the netlist and the Liberty files with its
//! own mapping. It changes nothing in the design and succeeds only for the status `equivalent`.

use std::path::Path;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_frontend::codes::NO_TOP;
use craft_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use craft_kernel::Ctx;
use fc_equiv::run::{NetlistJob, claim_run_dir, run_netlist_observed};
use fc_equiv::runner::Runner;
use fc_equiv::verdict::RunStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::frontend::{Host, Real, gold_black_boxes, write};
use super::knobs::{default_notes, run_clocks, settings};
use super::meter::JobMeter;
use crate::codes::{EQUIV_FILE, EQUIV_NETLIST_NO_BUNDLE, EQUIV_NO_LIBERTY};
use craft_kernel::fail;
use sc_cmd_synth::elaborate::BlackBoxParam;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(NetlistCmd));
}

/// The parameters of `equiv.netlist`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetlistParams {
    /// The top module, in the RTL and in the netlist.
    pub top: String,
    /// The gate-level Verilog netlist to check against the RTL.
    pub netlist: String,
    /// The Liberty files of the cells of the netlist, at least one.
    pub liberty: Vec<String>,
    /// The LEF files of the cells of the netlist that no Liberty file has (taps, fillers),
    /// optional. Such a cell is left out of the check when its class is a spacer, a well tap or
    /// an end cap and it has supply pins only; any other cell without a Liberty view is refused.
    #[serde(default)]
    pub cell_lefs: Vec<String>,
    /// The record of register facts that synthesis wrote (`io.write_equiv_record`), optional.
    /// Its entries only propose candidate lemmas, each is proved like any other, and its hash is
    /// one of the input hashes of the verdict.
    #[serde(default)]
    pub record: Option<String>,
    /// The modules of the RTL that stand for library cells: the `black_boxes` that
    /// `elaborate` of the netlist took, whose cells the Liberty files hold.
    #[serde(default)]
    pub black_boxes: Vec<BlackBoxParam>,
    /// The directory of the run. It is created if it is missing. The command writes
    /// `bundle.json` there and the files of the check below `equiv/`, which it clears first.
    pub out_dir: String,
}

/// The output of `equiv.netlist`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Checked {
    /// The directory of the run, as given.
    pub out_dir: String,
    /// The output bits compared.
    pub outputs: u64,
    /// The output bits proved and covered.
    pub proved: u64,
    /// The library cells that the check left out.
    pub left_out_cells: Vec<LeftOut>,
}

/// The instances of a library cell that the check left out: the cell cannot change a logic value.
#[derive(Debug, Serialize, JsonSchema, PartialEq, Eq)]
pub struct LeftOut {
    /// The side of the instances: `gold` or `impl`.
    pub side: String,
    /// `supply_only` for a cell without a signal pin, `inputs_only` for a cell with inputs only
    /// and no state.
    pub kind: String,
    /// The library cell.
    pub cell: String,
    /// The number of instances.
    pub count: u64,
}

struct NetlistCmd;

impl Command<Ctx> for NetlistCmd {
    type Params = NetlistParams;
    type Output = Checked;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "equiv.netlist",
            "Check the RTL against a gate-level netlist",
            CommandKind::Query,
            Stability::Experimental,
            &["equiv", "worker"],
            &["netlist", "liberty", "cell_lefs", "record"],
        )
        .with_description(
            "Checks that the RTL of the design and a gate-level Verilog netlist compute the same value at every output bit of the top module after the reset phase, and that each bit can be defined. The RTL is mapped from slang's own AST, read by the pinned slang worker from the exact request that `elaborate` sent (kept in the design as `slang.bundle`). The netlist is read from the file and its cells from the Liberty files, by the checker's own mapping, not from the design. Both become one model, and an independent checker has to accept the certificate of every proof (`equiv/verdict.json` lists the tools). The certificate is `equiv/cert/cones.cert`, which the checker reads with `step.aig` and `step.claims`.\n\n\
            The command succeeds only for the status `equivalent`. A difference, an output bit with no reachable defined state, an undecided bit, a refused input and an internal error each fail it, with the summary of the verdict (`EQV0001` to `EQV0005`) and the reasons.\n\n\
            The clocks are the ports of `create_clock` in the constraints of the design, and the note `APP1010` names them. The knob `equiv.clock` overrides them: `[\"none\"]` for a design without a register, otherwise a port and `posedge` or `negedge` for each edge that a register uses. A run without both is `APP1001`, and a clock that the design uses and the run does not name is `EQV0317`. With several clocks the check is for every order of their edges. `equiv.resets` maps the reset ports to `high` or `low`; empty means that the design has no reset port. `equiv.constants` holds input ports at 0 or 1 in every step (test ports), and `equiv.ignore_outputs` leaves out outputs that only the implementation has (a scan out); the result names both. The other knobs `equiv.*` have defaults, and a note `APP1003` states each one that has its default value. `run.work_budget` does not limit this command: its searches have limits of their own. The checker needs the pinned tools of `SC_EQUIV_TOOLS` and the slang worker (`SC_WORKERS`).\n\n\
            `black_boxes` takes the entries that `elaborate` of the netlist took, with the Liberty files of their cells in `liberty`: a module of the RTL that an entry matches is not mapped, and each of its instances is the cell: its function when the Liberty library gives one that the check models, else a black box, for which both sides read the same output values and every input bit is a property. The body of the module, if it has one, is not read: an entry is a statement that the module is the cell. An instance of such a module with no single matching entry is `EQV0195`, and a connection of another width than its pin `EQV0196`. A malformed entry is `RTL0011` and an entry that names a parameter twice `RTL0012`.\n\n\
            Library cells that cannot change a logic value are left out: a cell without a signal pin (a tap, a filler, a decap) on either side, and a cell with inputs only and no state (an antenna diode) that only the netlist has. The Liberty files say what a cell is; `cell_lefs` adds the cells that only a LEF has. The note `EQV0042` and `left_out_cells` of the result give the count for each cell. The result does not say that these cells are placed or connected right.\n\n\
            `out_dir` is the directory of the run: `bundle.json` (the request of the worker) and `equiv/` with `verdict.json`, `stats.json`, `report.txt` and the models, certificates and traces. The command clears `equiv/` first when an earlier run created it (it holds the marker `.sc-equiv-run`) or it is empty; any other `equiv/` is refused with `EQV0023` and left as it is, and so is, with `EQV0043`, a `bundle.json` in a directory without that marker. The phases are `read` and `cones` (the claims and their proof, with the checker), then `miter` and `replay` when a run from reset that shows a difference is replayed. `equiv/points.tsv` lists the claims.",
        )
        .with_examples(const { &[
            Example::script(
                "Synthesise a register behind a select and check the netlist against the RTL",
                r"knob set equiv.clock {clk posedge}
knob set equiv.resets {rst_n low}
lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources crates/sc-app/help/data/sel_reg.sv -compilation_unit single -label rtl
elaborate -top sel_reg -label elaborate
synthesize -from lower -to lower -label lower
synthesize -from logic_opt -to logic_opt -label opt
io.read_sdc -files crates/sc-app/help/data/sel_reg.sdc -label constraints
synthesize -from map -to map -label map
io.write_verilog -out out/help/sel_reg.v -hierarchy stored -label write
equiv.netlist -top sel_reg \
    -netlist out/help/sel_reg.v \
    -liberty out/help/hd.lib \
    -out_dir out/help/equiv-netlist \
    -label check
",
            ).with_equiv_tools(),
        ]})
        .with_see_also(&["equiv.frontend", "elaborate", "io.write_verilog"])
        .with_diagnostics(&[
            "APP1001", "APP1002", "APP1003", "APP1004", "APP1010", "APP1011", "APP1007", "APP1008", "RTL0008",
            "EQV0001", "EQV0002", "EQV0003", "EQV0004", "EQV0005", "EQV0006",
            "EQV0007", "EQV0008", "EQV0009", "EQV0010", "EQV0011", "EQV0012", "EQV0013",
            "EQV0015", "EQV0020", "EQV0021", "EQV0022", "EQV0023", "EQV0033",
            "EQV0034", "EQV0035", "EQV0036", "EQV0037", "EQV0038", "EQV0039", "EQV0040", "EQV0041", "EQV0042", "EQV0043", "EQV0195",
            "EQV0196", "RTL0011", "RTL0012", "RTL0436",
        ])
        .with_outputs(&["out_dir"])
        .with_plain_strings(&[
            "top",
            "black_boxes[].module",
            "black_boxes[].parameters",
            "black_boxes[].ignore",
            "black_boxes[].cell",
        ])
        .with_phases(&["read"])
        .with_optional_phases(fc_equiv::run::OPTIONAL_PHASES)
        .with_summary(&["equiv.netlist.outputs", "equiv.netlist.proved"])
        .with_facts(&[Fact::Rtl], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: NetlistParams) -> Result<Checked, Diagnostic> {
        run_with(ctx, &p, &Real)
    }
}

fn run_with(ctx: &mut Ctx, p: &NetlistParams, host: &dyn Host) -> Result<Checked, Diagnostic> {
    let set = settings(&ctx.env.knobs)?;
    if p.top.is_empty() {
        return Err(Diagnostic::new(
            NO_TOP,
            "no top module is given: name it in `top`",
        ));
    }
    if p.liberty.is_empty() {
        return Err(Diagnostic::new(
            EQUIV_NO_LIBERTY,
            "no Liberty file is given: name the files of the cells of the netlist in `liberty`",
        ));
    }
    ctx.env.job.check()?;
    let snap = ctx.db.snapshot();
    let Some(record) = snap.design.ext::<ElabBundle>(&ELAB_BUNDLE) else {
        return Err(Diagnostic::new(
            EQUIV_NETLIST_NO_BUNDLE,
            "the design holds no record of the RTL request of `elaborate`: run `read` and `elaborate` in the flow first",
        ));
    };
    let bundle = record.bytes();
    let (clock, clock_notes) = run_clocks(&set, &snap.design)?;
    let out = Path::new(&p.out_dir);
    std::fs::create_dir_all(out).map_err(|e| {
        Diagnostic::new(EQUIV_FILE, format!("cannot create the run directory: {e}"))
    })?;
    claim_run_dir(out, &["bundle.json"])?;
    write(&out.join("bundle.json"), &bundle, "bundle.json")?;
    for d in default_notes(&ctx.env.knobs) {
        ctx.env.emit(d);
    }
    for d in clock_notes {
        ctx.env.emit(d);
    }
    let mut ast = host.ast(ctx, &bundle)?;
    for d in std::mem::take(&mut ast.notes) {
        ctx.env.emit(d);
    }
    let runner = host.runner()?;
    let job = NetlistJob {
        ast_json: ast.json,
        bundle_hash: ast.bundle_hash,
        netlist: p.netlist.clone().into(),
        top: p.top.clone(),
        clock,
        resets: set.resets.clone(),
        reset_steps: set.reset_steps,
        liberty: p.liberty.iter().map(Into::into).collect(),
        cell_lefs: p.cell_lefs.iter().map(Into::into).collect(),
        black_boxes: gold_black_boxes(&p.black_boxes)?,
        run_dir: out.to_owned(),
        budget: set.budget,
        sim_rounds: set.sim_rounds,
        bmc_depth: set.bmc_depth,
        x_rate_limit: set.x_rate_limit,
        seed: set.seed,
        unroll_cap: set.unroll_cap,
        gold_mul: set.gold_mul,
        record: p.record.as_ref().map(Into::into),
        constants: set.constants.clone(),
        ignored_outputs: set.ignored_outputs.clone(),
    };
    check(ctx, p, &job, runner.as_ref())
}

/// Runs the check, shows its phases and progress, and turns the verdict into the result of the
/// command: `Ok` only for `equivalent`.
fn check(
    ctx: &mut Ctx,
    p: &NetlistParams,
    job: &NetlistJob,
    runner: &dyn Runner,
) -> Result<Checked, Diagnostic> {
    let meter = JobMeter::new(ctx.env.job.clone());
    let report = run_netlist_observed(job, runner, &meter, &ctx.env.live);
    let counts = report.verdict.counts();
    #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
    for (name, v) in [
        ("outputs", counts.outputs as f64),
        ("proved", counts.proved as f64),
    ] {
        ctx.env
            .events
            .metric(None, &format!("equiv.netlist.{name}"), v);
    }
    if report.verdict.status() == RunStatus::Equivalent {
        let left_out = { report.verdict.held().cells.iter() }
            .map(|c| LeftOut {
                side: c.side.as_str().to_owned(),
                kind: c.kind.as_str().to_owned(),
                cell: c.cell.to_string(),
                count: c.count,
            })
            .collect();
        for d in report.diagnostics {
            ctx.env.emit(d);
        }
        return Ok(Checked {
            out_dir: p.out_dir.clone(),
            outputs: counts.outputs,
            proved: counts.proved,
            left_out_cells: left_out,
        });
    }
    Err(fail(ctx, report.diagnostics, "the netlist check"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::many_single_char_names, reason = "tests")]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use craft_api::knob::KnobValue;
    use craft_db::Db;

    use super::super::frontend::tests::fake;
    use super::super::knobs::all_defs;
    use super::*;

    const RECORD: &[u8] = b"{\"tops\":[\"net_comb\"]}";

    /// The netlist of the recorded gold `net_comb` (`fc-rtl/tests/ast/net_comb.json`).
    const COMB: &str = "module net_comb (a, b, c, y, z);
  input a, b, c;
  output y, z;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
  sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(b), .Y(z));
endmodule
";

    fn liberty() -> String {
        let hd = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (run inside nix develop)");
        PathBuf::from(hd)
            .join("sky130_fd_sc_hd__tt_025C_1v80.lib")
            .to_string_lossy()
            .into_owned()
    }

    fn ctx(record: Option<&[u8]>, clock: &[&str]) -> Ctx {
        let mut c = Ctx::new(Db::new());
        for d in all_defs() {
            c.env.knobs.insert(d.name, d.default);
        }
        c.env.knobs.insert(
            "equiv.clock".into(),
            KnobValue::List(clock.iter().map(|s| (*s).to_owned()).collect()),
        );
        if let Some(b) = record {
            let mut t = c.db.begin();
            t.set_extension(Arc::new(ElabBundle::new(b))).unwrap();
            let _ = t.commit("test");
        }
        c
    }

    fn params(dir: &Path, text: &str) -> NetlistParams {
        let netlist = dir.join("net_comb.v");
        std::fs::write(&netlist, text).unwrap();
        NetlistParams {
            top: "net_comb".into(),
            netlist: netlist.to_string_lossy().into_owned(),
            liberty: vec![liberty()],
            cell_lefs: Vec::new(),
            record: None,
            black_boxes: Vec::new(),
            out_dir: dir.to_string_lossy().into_owned(),
        }
    }

    fn host(tools: bool) -> super::super::frontend::tests::Fake {
        let mut h = fake();
        h.ast = "net_comb";
        h.tools = tools;
        h
    }

    #[test]
    fn a_bundle_of_another_owner_is_refused_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let bundle = d.path().join("bundle.json");
        std::fs::write(&bundle, "mine").unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let h = host(true);
        let e = run_with(&mut c, &params(d.path(), COMB), &h).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0043");
        assert!(e.message.contains("bundle.json"), "{e:?}");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
        assert_eq!(std::fs::read_to_string(&bundle).unwrap(), "mine");
        assert!(!d.path().join("equiv").exists());
    }

    #[test]
    fn an_equal_netlist_is_equivalent() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let h = host(true);
        let out = run_with(&mut c, &params(d.path(), COMB), &h).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
        assert_eq!(*h.seen.borrow(), RECORD);
        assert_eq!(std::fs::read(d.path().join("bundle.json")).unwrap(), RECORD);
        assert!(d.path().join("equiv/verdict.json").is_file());
        assert_eq!(out.left_out_cells, []);
    }

    #[test]
    fn the_result_counts_the_cells_that_are_left_out() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let more = "  sky130_fd_sc_hd__diode_2 d0 (.DIODE(t));
  sky130_fd_sc_hd__tapvpwrvgnd_1 w0 ();
  sky130_fd_sc_hd__tapvpwrvgnd_1 w1 ();
endmodule";
        let mut p = params(d.path(), &COMB.replace("endmodule", more));
        let e = run_with(&mut c, &p, &host(true)).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0408");
        let hd = std::env::var("SC_SKY130_HD").unwrap();
        p.cell_lefs = vec![format!("{hd}/cells/sky130_fd_sc_hd__tapvpwrvgnd_1.lef")];
        let out = run_with(&mut c, &p, &host(true)).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
        let row = |kind: &str, cell: &str, count| LeftOut {
            side: "impl".into(),
            kind: kind.into(),
            cell: format!("sky130_fd_sc_hd__{cell}"),
            count,
        };
        let rows = [
            row("supply_only", "tapvpwrvgnd_1", 2),
            row("inputs_only", "diode_2", 1),
        ];
        assert_eq!(out.left_out_cells, rows);
    }

    /// Both outputs read a changed cell, so no proof needs a certificate.
    #[test]
    fn a_changed_cell_is_a_difference() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let e = run_with(
            &mut c,
            &params(
                d.path(),
                &COMB.replace("and2_1", "or2_1").replace("nor2_1", "nand2_1"),
            ),
            &host(false),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0002");
    }

    #[test]
    fn missing_bundle_record_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(None, &["none"]);
        let h = host(true);
        let e = run_with(&mut c, &params(d.path(), COMB), &h).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1008");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
    }

    #[test]
    fn no_liberty_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let h = host(true);
        let mut p = params(d.path(), COMB);
        p.liberty.clear();
        let e = run_with(&mut c, &p, &h).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1007");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
    }

    #[test]
    fn missing_clock_knob_is_error() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &[]);
        let e = run_with(&mut c, &params(d.path(), COMB), &host(false)).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1001");
    }
}
