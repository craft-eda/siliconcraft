//! `equiv.netlist`: the RTL of the design checked against a gate-level netlist.
//!
//! The command is a query. It runs the pinned slang worker in its `--ast-json` mode on the
//! request bundle that `elaborate` recorded, and hands the AST and the netlist file to
//! `sc_equiv::run::run_netlist_observed`, which reads the netlist and the Liberty files with its
//! own mapping. It changes nothing in the design and succeeds only for the status `equivalent`.

use std::path::Path;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_equiv::run::{BlackBoxEntry, NetlistJob, run_netlist_observed};
use sc_equiv::runner::Runner;
use sc_equiv::search::signature::SimScope;
use sc_equiv::verdict::RunStatus;
use sc_frontend::codes::NO_TOP;
use sc_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::frontend::{Host, LiveMeter, Real, write};
use super::knobs::{default_notes, settings};
use super::meter::JobMeter;
use crate::codes::{EQUIV_FILE, EQUIV_NETLIST_NO_BUNDLE, EQUIV_NO_LIBERTY};
use sc_cmd_synth::elaborate::BlackBoxParam;
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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
}

struct NetlistCmd;

/// The units of progress: every phase counts work units of the search.
const UNIT: &str = "work units";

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
            &["netlist", "liberty", "record"],
        )
        .with_description(
            "Checks that the RTL of the design and a gate-level Verilog netlist compute the same value at every output bit of the top module after the reset phase, and that each bit can be defined. The RTL is mapped from slang's own AST, read by the pinned slang worker from the exact request that `elaborate` sent (kept in the design as `slang.bundle`). The netlist is read from the file and its cells from the Liberty files, by the checker's own mapping, not from the design. Both become one model, and an independent checker has to accept the certificate of every proof (`equiv/verdict.json` lists the tools). The engine `cones` has a certificate of its own form (`equiv/cert/cones.cert`), which the checker reads with `step.aig` and `step.claims`.\n\n\
            The command succeeds only for the status `equivalent`. A difference, an output bit with no reachable defined state, an undecided bit, a refused input and an internal error each fail it, with the summary of the verdict (`EQV0001` to `EQV0005`) and the reasons.\n\n\
            The clock is the knob `equiv.clock`; it has no default, and a run without it is `APP1001`. `[\"none\"]` is for a design without a register, otherwise give the port and `posedge`. `equiv.resets` maps the reset ports to `high` or `low`; empty means that the design has no reset port. `equiv.constants` holds input ports at 0 or 1 in every step (test ports), and `equiv.ignore_outputs` leaves out outputs that only the implementation has (a scan out); the result names both. The other knobs `equiv.*` have defaults, and a note `APP1003` states each one that has its default value. The checker needs the pinned tools of `SC_EQUIV_TOOLS` and the slang worker (`SC_WORKERS`).\n\n\
            `black_boxes` takes the entries that `elaborate` of the netlist took, with the Liberty files of their cells in `liberty`: a module of the RTL that an entry matches is not mapped, and each of its instances is the cell. The cells are not modelled: both sides read the same output values, and every input bit of a cell is a property. An instance of such a module with no single matching entry is `EQV0195`, and a connection of another width than its pin `EQV0196`. A malformed entry is `RTL0011` and an entry that names a parameter twice `RTL0012`.\n\n\
            `out_dir` is the directory of the run: `bundle.json` (the request of the worker) and `equiv/` with `verdict.json`, `stats.json`, `report.txt` and the models, certificates and traces. The command clears `equiv/` first when an earlier run created it (it holds the marker `.sc-equiv-run`) or it is empty; any other `equiv/` is refused with `EQV0023` and left as it is. The phases are `read`, `miter`, `induct`, `cert`, `ric3` (engines `ric3` and `both`), `bmc` and `cover`, as far as the run gets. The engine `cones` has the phase `cones` after `read`, and `miter` and `bmc` only when a claim fails; it writes the claims to `equiv/points.tsv`.",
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
            "APP1001", "APP1002", "APP1003", "APP1004", "APP1007", "APP1008", "RTL0008",
            "EQV0001", "EQV0002", "EQV0003", "EQV0004", "EQV0005", "EQV0006",
            "EQV0007", "EQV0008", "EQV0009", "EQV0010", "EQV0011", "EQV0012", "EQV0013",
            "EQV0014", "EQV0015", "EQV0017", "EQV0020", "EQV0021", "EQV0022", "EQV0033",
            "EQV0034", "EQV0035", "EQV0036", "EQV0037", "EQV0038", "EQV0195",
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
        .with_optional_phases(sc_equiv::run::OPTIONAL_PHASES)
        .with_progress(&[
            ("read", UNIT),
            ("cones", UNIT),
            ("miter", UNIT),
            ("induct", UNIT),
            ("cert", UNIT),
            ("ric3", UNIT),
            ("bmc", UNIT),
            ("cover", UNIT),
        ])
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
    let out = Path::new(&p.out_dir);
    std::fs::create_dir_all(out).map_err(|e| {
        Diagnostic::new(EQUIV_FILE, format!("cannot create the run directory: {e}"))
    })?;
    write(&out.join("bundle.json"), &bundle, "bundle.json")?;
    for d in default_notes(&ctx.env.knobs) {
        ctx.env.emit(d);
    }
    let mut ast = host.ast(ctx, &bundle)?;
    for d in std::mem::take(&mut ast.notes) {
        ctx.env.emit(d);
    }
    let runner = host.runner(ctx.env.job.clone())?;
    let job = NetlistJob {
        ast_json: ast.json,
        bundle_hash: ast.bundle_hash,
        netlist: p.netlist.clone().into(),
        top: p.top.clone(),
        clock: set.clock.clone(),
        resets: set.resets.clone(),
        reset_steps: set.reset_steps,
        liberty: p.liberty.iter().map(Into::into).collect(),
        black_boxes: gold_black_boxes(&p.black_boxes)?,
        run_dir: out.to_owned(),
        budget: set.budget,
        sim_rounds: set.sim_rounds,
        bmc_depth: set.bmc_depth,
        x_rate_limit: set.x_rate_limit,
        seed: set.seed,
        unroll_cap: set.unroll_cap,
        // The latches and the gates in their cones: the signal correspondence that carries
        // the induction of the register pairs.
        sim_scope: SimScope::Cones,
        engine: set.engine,
        checker: set.checker,
        gold_mul: set.gold_mul,
        record: p.record.as_ref().map(Into::into),
        constants: set.constants.clone(),
        ignored_outputs: set.ignored_outputs.clone(),
        sweep_log: set.sweep_log.clone(),
    };
    check(ctx, p, &job, runner.as_ref())
}

/// The black boxes of the param in the form of the check; checked as `elaborate` checks
/// them (`RTL0011`, `RTL0012`).
fn gold_black_boxes(list: &[BlackBoxParam]) -> Result<Vec<BlackBoxEntry>, Diagnostic> {
    Ok(sc_cmd_synth::elaborate::black_boxes(list)?
        .into_iter()
        .map(|b| BlackBoxEntry {
            module: b.module,
            parameters: b.parameters,
            ignore: b.ignore,
            cell: b.cell,
        })
        .collect())
}

/// Runs the check, shows its phases and progress, and turns the verdict into the result of the
/// command: `Ok` only for `equivalent`.
fn check(
    ctx: &mut Ctx,
    p: &NetlistParams,
    job: &NetlistJob,
    runner: &dyn Runner,
) -> Result<Checked, Diagnostic> {
    let meter = LiveMeter {
        inner: JobMeter::new(ctx.env.job.clone()),
        job: ctx.env.job.clone(),
        live: ctx.env.live.clone(),
    };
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
        for d in report.diagnostics {
            ctx.env.emit(d);
        }
        return Ok(Checked {
            out_dir: p.out_dir.clone(),
            outputs: counts.outputs,
            proved: counts.proved,
        });
    }
    Err(fail(ctx, report.diagnostics, "the netlist check"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::many_single_char_names, reason = "tests")]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use sc_api::knob::KnobValue;
    use sc_db::Db;

    use super::super::frontend::tests::fake;
    use super::super::knobs::all_defs;
    use super::*;

    const RECORD: &[u8] = b"{\"tops\":[\"net_comb\"]}";

    /// The netlist of the recorded gold `net_comb` (`sc-equiv-rtl/tests/ast/net_comb.json`).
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
        // The fake runner records the answers of certifaiger, not of the own checker's tools.
        c.env
            .knobs
            .insert("equiv.checker".into(), KnobValue::Str("certifaiger".into()));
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
            record: None,
            black_boxes: Vec::new(),
            out_dir: dir.to_string_lossy().into_owned(),
        }
    }

    fn host(dir: &Path, cert: Option<&'static str>) -> super::super::frontend::tests::Fake {
        let mut h = fake(dir);
        h.ast = "net_comb";
        h.cert = cert;
        h
    }

    #[test]
    fn an_equal_netlist_is_equivalent() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let h = host(d.path(), Some("accept"));
        let out = run_with(&mut c, &params(d.path(), COMB), &h).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
        assert_eq!(*h.seen.borrow(), RECORD);
        assert_eq!(std::fs::read(d.path().join("bundle.json")).unwrap(), RECORD);
        assert!(d.path().join("equiv/verdict.json").is_file());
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
            &host(d.path(), None),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0002");
    }

    #[test]
    fn missing_bundle_record_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(None, &["none"]);
        let h = host(d.path(), Some("accept"));
        let e = run_with(&mut c, &params(d.path(), COMB), &h).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1008");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
    }

    #[test]
    fn no_liberty_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(RECORD), &["none"]);
        let h = host(d.path(), Some("accept"));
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
        let e = run_with(&mut c, &params(d.path(), COMB), &host(d.path(), None)).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1001");
    }
}
