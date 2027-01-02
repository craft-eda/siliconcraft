//! `equiv.frontend`: the RTL of the design checked against the frozen Word IR.
//!
//! The command is a query. It prints the frozen Word IR, runs the pinned slang worker in its
//! `--ast-json` mode on the request bundle of the RTL, and hands both to
//! `fc_equiv::run::run_frontend`. It changes nothing in the design and succeeds only for the
//! status `equivalent`.

use std::path::Path;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_frontend::codes::NO_TOP;
use craft_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use craft_kernel::Ctx;
use craft_word::{WORD_GOLDEN, WordIr};
use craft_worker::WorkerEnv;
use fc_equiv::run::{BlackBoxEntry, FrontendJob, claim_run_dir, run_frontend_observed};
use fc_equiv::runner::Runner;
use fc_equiv::verdict::RunStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::knobs::{default_notes, run_clocks, settings};
use super::meter::JobMeter;
use super::runner::ProcessRunner;
use super::slang::{SlangAst, run as run_slang};
use crate::codes::{EQUIV_FILE, EQUIV_NO_BUNDLE, EQUIV_NO_GOLDEN};
use craft_kernel::fail;
use sc_cmd_synth::elaborate::BlackBoxParam;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(FrontendCmd));
}

/// The parameters of `equiv.frontend`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FrontendParams {
    /// The top module, in the RTL and in the frozen Word IR.
    pub top: String,
    /// Liberty files whose cells the RTL or the Word IR instantiates. Empty for a design
    /// without library cells.
    #[serde(default)]
    pub liberty: Vec<String>,
    /// The modules of the RTL that stand for library cells: the `black_boxes` that
    /// `elaborate` of the frozen Word IR took, whose cells the Liberty files hold.
    #[serde(default)]
    pub black_boxes: Vec<BlackBoxParam>,
    /// The directory of the run. It is created if it is missing. The command writes
    /// `word.golden.txt` and `bundle.json` there and the files of the check below `equiv/`,
    /// which it clears first.
    pub out_dir: String,
}

/// The output of `equiv.frontend`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Checked {
    /// The directory of the run, as given.
    pub out_dir: String,
    /// The output bits compared.
    pub outputs: u64,
    /// The output bits proved and covered.
    pub proved: u64,
}

struct FrontendCmd;

impl Command<Ctx> for FrontendCmd {
    type Params = FrontendParams;
    type Output = Checked;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "equiv.frontend",
            "Check the RTL against the frozen Word IR",
            CommandKind::Query,
            Stability::Experimental,
            &["equiv", "worker"],
            &["liberty"],
        )
        .with_description(
            "Checks that the RTL of the design and the frozen Word IR (`word.golden`, made by `elaborate`) compute the same value at every output bit of the top module, and that each bit can be defined. The RTL is mapped from slang's own AST, read by the pinned slang worker from the exact request that `elaborate` sent for the frozen Word IR (kept in the design as `slang.bundle`, so the RTL is the one the Word IR came from), and the Word IR from its printed text; both become one model, and an independent checker has to accept the certificate of every proof (`equiv/verdict.json` lists the tools). This is a check of the frontend, not of a netlist.\n\n\
            The command succeeds only for the status `equivalent`. A difference, an output bit with no reachable defined state, an undecided bit, a refused input and an internal error each fail it, with the summary of the verdict (`EQV0001` to `EQV0005`) and the reasons.\n\n\
            The clocks are the ports of `create_clock` in the constraints of the design, and the note `APP1010` names them. The knob `equiv.clock` overrides them: `[\"none\"]` for a design without a register, otherwise a port and `posedge` or `negedge` for each edge that a register uses. A run without both is `APP1001`, and a clock that the design uses and the run does not name is `EQV0317`. With several clocks the check is for every order of their edges. `equiv.resets` maps the reset ports to `high` or `low`; empty means that the design has no reset port. `equiv.constants` holds input ports at 0 or 1 in every step (test ports), and `equiv.ignore_outputs` leaves out outputs that only the implementation has (a scan out); the result names both. The other knobs `equiv.*` have defaults, and a note `APP1003` states each one that has its default value. `run.work_budget` does not limit this command: its searches have limits of their own. The checker needs the pinned tools of `SC_EQUIV_TOOLS` and the slang worker (`SC_WORKERS`).\n\n\
            `black_boxes` takes the entries that `elaborate` of the frozen Word IR took, with the Liberty files of their cells in `liberty`: a module of the RTL that an entry matches is not mapped, and each of its instances is the cell: its function when the Liberty library gives one that the check models, else a black box, for which both sides read the same output values and every input bit is a property. The body of the module, if it has one, is not read: an entry is a statement that the module is the cell. An instance of such a module with no single matching entry is `EQV0195`, and a connection of another width than its pin `EQV0196`. A malformed entry is `RTL0011` and an entry that names a parameter twice `RTL0012`.\n\n\
            `out_dir` is the directory of the run: `word.golden.txt` (the printed Word IR), `bundle.json` (the request of the worker) and `equiv/` with `verdict.json`, `stats.json`, `report.txt` and the models, certificates and traces. The command clears `equiv/` first when an earlier run created it (it holds the marker `.sc-equiv-run`) or it is empty; any other `equiv/` is refused with `EQV0023` and left as it is, and so is, with `EQV0043`, a `word.golden.txt` or `bundle.json` in a directory without that marker. The phases are `read` and `cones` (the claims and their proof, with the checker), then `miter` and `replay` when a run from reset that shows a difference is replayed. `equiv/points.tsv` lists the claims.",
        )
        .with_examples(const { &[
            Example::script(
                "Check a register with an enable and an asynchronous reset",
                r"knob set equiv.clock {clk posedge}
knob set equiv.resets {rst_n low}
lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources crates/sc-app/help/data/sel_reg.sv -compilation_unit single -label rtl
elaborate -top sel_reg -label elaborate
equiv.frontend -top sel_reg -out_dir out/help/equiv -label check
",
            ).with_equiv_tools(),
        ]})
        .with_see_also(&["elaborate", "synth.check", "read"])
        .with_diagnostics(&[
            "APP1001", "APP1002", "APP1003", "APP1004", "APP1010", "APP1011", "APP1005", "APP1006", "RTL0008",
            "EQV0001", "EQV0002", "EQV0003", "EQV0004", "EQV0005", "EQV0006",
            "EQV0007", "EQV0008", "EQV0009", "EQV0010", "EQV0011", "EQV0012", "EQV0013",
            "EQV0015", "EQV0020", "EQV0021", "EQV0022", "EQV0023",
            "EQV0033", "EQV0034", "EQV0035", "EQV0036", "EQV0037", "EQV0038", "EQV0039", "EQV0040", "EQV0041", "EQV0042", "EQV0043", "EQV0195", "EQV0196", "RTL0011", "RTL0012", "RTL0436",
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
        .with_summary(&["equiv.frontend.outputs", "equiv.frontend.proved"])
        .with_facts(&[Fact::Rtl], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: FrontendParams) -> Result<Checked, Diagnostic> {
        run_with(ctx, &p, &Real)
    }
}

/// What the command takes from the host: the worker and the checker tools. A test replaces it.
pub(super) trait Host {
    fn ast(&self, ctx: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic>;
    fn runner(&self) -> Result<Box<dyn Runner>, Diagnostic>;
}

pub(super) struct Real;

impl Host for Real {
    fn ast(&self, ctx: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
        let env = WorkerEnv::of(&ctx.env)?;
        run_slang(&env, bundle)
    }

    fn runner(&self) -> Result<Box<dyn Runner>, Diagnostic> {
        Ok(Box::new(ProcessRunner::from_env()?))
    }
}

pub(super) fn write(path: &Path, bytes: &[u8], shown: &str) -> Result<(), Diagnostic> {
    std::fs::write(path, bytes).map_err(|e| {
        Diagnostic::new(
            EQUIV_FILE,
            format!("cannot write {shown} in the run directory: {e}"),
        )
    })
}

/// The black boxes of the param in the form of the check; checked as `elaborate` checks
/// them (`RTL0011`, `RTL0012`).
pub(super) fn gold_black_boxes(list: &[BlackBoxParam]) -> Result<Vec<BlackBoxEntry>, Diagnostic> {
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

fn run_with(ctx: &mut Ctx, p: &FrontendParams, host: &dyn Host) -> Result<Checked, Diagnostic> {
    let set = settings(&ctx.env.knobs)?;
    if p.top.is_empty() {
        return Err(Diagnostic::new(
            NO_TOP,
            "no top module is given: name it in `top`",
        ));
    }
    ctx.env.job.check()?;
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let Some(golden) = design.ext::<WordIr>(&WORD_GOLDEN) else {
        return Err(Diagnostic::new(
            EQUIV_NO_GOLDEN,
            "the design holds no frozen Word IR: run `elaborate` first",
        ));
    };
    let Some(record) = design.ext::<ElabBundle>(&ELAB_BUNDLE) else {
        return Err(Diagnostic::new(
            EQUIV_NO_BUNDLE,
            "the design holds no record of the request that made the frozen Word IR: run `elaborate` again",
        ));
    };
    let text = craft_word::text::print(golden, design);
    let bundle = record.bytes();
    let (clock, clock_notes) = run_clocks(&set, &snap.design)?;
    let out = Path::new(&p.out_dir);
    std::fs::create_dir_all(out).map_err(|e| {
        Diagnostic::new(EQUIV_FILE, format!("cannot create the run directory: {e}"))
    })?;
    claim_run_dir(out, &["word.golden.txt", "bundle.json"])?;
    let word_text = out.join("word.golden.txt");
    write(&word_text, text.as_bytes(), "word.golden.txt")?;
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
    let job = FrontendJob {
        ast_json: ast.json,
        bundle_hash: ast.bundle_hash,
        word_text,
        top: p.top.clone(),
        clock,
        resets: set.resets.clone(),
        liberty: p.liberty.iter().map(Into::into).collect(),
        black_boxes: gold_black_boxes(&p.black_boxes)?,
        run_dir: out.to_owned(),
        budget: set.budget,
        sim_rounds: set.sim_rounds,
        bmc_depth: set.bmc_depth,
        x_rate_limit: set.x_rate_limit,
        seed: set.seed,
        unroll_cap: set.unroll_cap,
        reset_steps: set.reset_steps,
        gold_mul: set.gold_mul,
        constants: set.constants.clone(),
        ignored_outputs: set.ignored_outputs.clone(),
    };
    check(ctx, p, &job, runner.as_ref())
}

/// Runs the check, shows its phases and progress, and turns the verdict into the result of the
/// command: `Ok` only for `equivalent`.
fn check(
    ctx: &mut Ctx,
    p: &FrontendParams,
    job: &FrontendJob,
    runner: &dyn Runner,
) -> Result<Checked, Diagnostic> {
    let meter = JobMeter::new(ctx.env.job.clone());
    let report = run_frontend_observed(job, runner, &meter, &ctx.env.live);
    let counts = report.verdict.counts();
    #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
    for (name, v) in [
        ("outputs", counts.outputs as f64),
        ("proved", counts.proved as f64),
    ] {
        ctx.env
            .events
            .metric(None, &format!("equiv.frontend.{name}"), v);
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
    Err(fail(ctx, report.diagnostics, "the frontend check"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
pub(super) mod tests {
    use std::sync::Arc;

    use craft_api::knob::KnobValue;
    #[cfg(debug_assertions)]
    use craft_api::live::Live;
    use craft_db::Db;
    use fc_equiv::testing::FakeRunner;

    use super::super::knobs::all_defs;
    use super::*;

    const MUX: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
        %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %1, %2 : i2\n  \
        output \"y\" %3\n}\n";
    const MUX_SWAPPED: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
        %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %2, %1 : i2\n  \
        output \"y\" %3\n}\n";
    const VAC: &str = "sc.word 1\nmodule \"run_vac\" {\n  %0 = input \"a\" : i1\n  \
        output \"y\" %0\n}\n";
    /// What `elaborate` recorded, with a parameter override that nothing else knows.
    const RECORD: &[u8] = b"{\"tops\":[\"run_mux\"],\"params\":[[\"W\",\"8\"]]}";

    /// The recorded AST `ast` and a certificate checker that has its solver in this process, or no
    /// tools.
    pub(in crate::equiv) struct Fake {
        pub(in crate::equiv) ast: &'static str,
        pub(in crate::equiv) tools: bool,
        pub(in crate::equiv) seen: std::cell::RefCell<Vec<u8>>,
    }

    pub(in crate::equiv) fn fake() -> Fake {
        Fake {
            ast: "run_mux",
            tools: true,
            seen: std::cell::RefCell::default(),
        }
    }

    impl Host for Fake {
        fn ast(&self, _: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
            *self.seen.borrow_mut() = bundle.to_vec();
            let p = Path::new(crate::manifest_dir())
                .join(format!("../fc-rtl/tests/ast/{}.json", self.ast));
            Ok(SlangAst {
                json: std::fs::read(p).unwrap(),
                bundle_hash: super::super::slang::bundle_hash(bundle),
                notes: Vec::new(),
            })
        }

        fn runner(&self) -> Result<Box<dyn Runner>, Diagnostic> {
            let r = FakeRunner::new();
            Ok(Box::new(if self.tools { r.checking() } else { r }))
        }
    }

    fn ctx_with(golden: Option<&str>, record: Option<&[u8]>, clock: &[&str]) -> Ctx {
        let mut c = Ctx::new(Db::new());
        for d in all_defs() {
            c.env.knobs.insert(d.name, d.default);
        }
        c.env.knobs.insert(
            "equiv.clock".into(),
            KnobValue::List(clock.iter().map(|s| (*s).to_owned()).collect()),
        );
        let mut t = c.db.begin();
        if let Some(text) = golden {
            let (ir, _) = craft_word::text::parse(text, "golden.wir", &mut t).unwrap();
            t.set_extension(Arc::new(ir.golden())).unwrap();
        }
        if let Some(b) = record {
            t.set_extension(Arc::new(ElabBundle::new(b))).unwrap();
        }
        let _ = t.commit("test");
        c
    }

    fn ctx(golden: Option<&str>, clock: &[&str]) -> Ctx {
        ctx_with(golden, Some(RECORD), clock)
    }

    fn params(dir: &Path) -> FrontendParams {
        FrontendParams {
            top: "run_mux".into(),
            liberty: vec![],
            black_boxes: vec![],
            out_dir: dir.to_string_lossy().into_owned(),
        }
    }

    fn diags(c: &mut Ctx) -> Vec<Diagnostic> {
        c.env
            .events
            .take_sorted()
            .0
            .into_iter()
            .map(|(_, _, d)| d)
            .collect()
    }

    #[test]
    fn missing_word_golden_is_error() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(None, &["none"]);
        let e = run_with(&mut c, &params(d.path()), &fake()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1005");
    }

    #[test]
    fn missing_bundle_record_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx_with(Some(MUX), None, &["none"]);
        let h = fake();
        let e = run_with(&mut c, &params(d.path()), &h).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1006");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
    }

    #[test]
    fn missing_clock_knob_is_error() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &[]);
        let e = run_with(&mut c, &params(d.path()), &fake()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1001");
        assert!(
            !d.path().join("word.golden.txt").exists(),
            "nothing runs without a clock"
        );
    }

    #[test]
    fn clock_none_accepted() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let out = run_with(&mut c, &params(d.path()), &fake()).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
    }

    #[test]
    fn liberty_paths_passed() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let mut p = params(d.path());
        p.liberty = vec![d.path().join("absent.lib").to_string_lossy().into_owned()];
        let e = run_with(&mut c, &p, &fake()).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0005");
        assert!(e.message.contains("absent.lib"), "{e:?}");
    }

    /// The entries of the param reach the mapping of the RTL, and a malformed one is refused as
    /// `elaborate` refuses it.
    #[test]
    fn black_boxes_reach_the_check() {
        const RAMS: &str = "sc.word 1\nlibrary \"MEM8\" {\n  %0 = input \"clk\" : i1\n  \
            %1 = input \"en\" : i1\n  %2 = input \"d\" : i8\n  %3 = output \"q\" : i8\n}\n\
            library \"MEM4\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  \
            %2 = input \"d\" : i4\n  %3 = output \"q\" : i4\n}\nmodule \"net_bbmem\" {\n  \
            %0 = input \"clk_i\" : i1\n  %1 = input \"en_i\" : i1\n  %2 = input \"d_i\" : i8\n  \
            %3 = inst \"MEM8\" \"wide\" (%0, %1, %2) : i8\n  %4 = extract %2, 0 : i4\n  \
            %5 = inst \"MEM4\" \"narrow\" (%0, %1, %4) : i4\n  output \"q_o\" %3\n  \
            output \"w_o\" %5\n}\n";
        let cell = |name: &str, bits: u32| {
            format!(
                "  type (t{bits}) {{ base_type : array; data_type : bit; bit_width : {bits}; \
                 bit_from : {}; bit_to : 0; }}\n  cell ({name}) {{\n    \
                 pin (clk) {{ direction : input; clock : true; }}\n    \
                 pin (en) {{ direction : input; }}\n    \
                 bus (d) {{ bus_type : t{bits}; direction : input; }}\n    \
                 bus (q) {{ bus_type : t{bits}; direction : output; }}\n  }}\n",
                bits - 1
            )
        };
        let entry = |n: &str, cell: &str| BlackBoxParam {
            module: "net_bbmem_ram".into(),
            parameters: vec![format!("N={n}")],
            ignore: vec!["Sim".into()],
            cell: cell.into(),
        };
        let run = |black_boxes: Vec<BlackBoxParam>, golden: &str| {
            let d = tempfile::tempdir().unwrap();
            let lib = d.path().join("mem.lib");
            let text = format!(
                "library (mem) {{\n{}{}}}\n",
                cell("MEM8", 8),
                cell("MEM4", 4)
            );
            std::fs::write(&lib, text).unwrap();
            let mut c = ctx(Some(golden), &["clk_i", "posedge"]);
            let mut h = fake();
            h.ast = "net_bbmem";
            let mut p = params(d.path());
            p.top = "net_bbmem".into();
            p.liberty = vec![lib.to_string_lossy().into_owned()];
            p.black_boxes = black_boxes;
            run_with(&mut c, &p, &h)
                .map(|o| (o.outputs, o.proved))
                .map_err(|e| e.code().as_str().to_owned())
        };
        let entries = || vec![entry("32'd8", "MEM8"), entry("32'd4", "MEM4")];
        assert_eq!(run(entries(), RAMS), Ok((26, 26)));
        // The wrong half of the data goes into the small memory.
        let wrong = RAMS.replace("extract %2, 0 : i4", "extract %2, 4 : i4");
        assert_eq!(run(entries(), &wrong), Err("EQV0002".to_owned()));
        // Without the entries the memory of the RTL is a module without a body.
        assert_eq!(run(vec![], RAMS), Err("EQV0184".to_owned()));
        let mut bad = entries();
        bad[0].parameters = vec!["N".into()];
        assert_eq!(run(bad, RAMS), Err("RTL0011".to_owned()));
    }

    #[test]
    fn defaults_reported_as_notes() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        c.env
            .knobs
            .insert("equiv.bmc_depth".into(), KnobValue::Int(7));
        run_with(&mut c, &params(d.path()), &fake()).unwrap();
        let notes: Vec<String> = diags(&mut c)
            .into_iter()
            .filter(|x| x.code().as_str() == "APP1003")
            .map(|x| x.message)
            .collect();
        assert_eq!(notes.len(), all_defs().len() - 2, "{notes:?}");
        assert!(
            notes
                .iter()
                .any(|m| m.contains("equiv.time_s") && m.contains("20520"))
        );
        assert!(notes.iter().all(|m| !m.contains("bmc_depth")));
    }

    #[test]
    fn exit_status_zero_only_for_equivalent() {
        let run = |golden: &str, ast: &'static str, tools: bool, top: &str| {
            let d = tempfile::tempdir().unwrap();
            let mut c = ctx(Some(golden), &["none"]);
            let mut h = fake();
            h.ast = ast;
            h.tools = tools;
            let mut p = params(d.path());
            p.top = top.into();
            run_with(&mut c, &p, &h).map_err(|e| e.code().as_str().to_owned())
        };
        assert!(run(MUX, "run_mux", true, "run_mux").is_ok());
        // Different: the inputs of the multiplexer are swapped.
        assert_eq!(
            run(MUX_SWAPPED, "run_mux", false, "run_mux").unwrap_err(),
            "EQV0002"
        );
        // Undecided: no tools are available for the proof.
        assert_eq!(
            run(MUX, "run_mux", false, "run_mux").unwrap_err(),
            "EQV0008"
        );
        // Vacuous: the output has no reachable defined state.
        assert_eq!(run(VAC, "run_vac", true, "run_vac").unwrap_err(), "EQV0003");
    }

    /// The command declares the phases of a run that proves the outputs and of one that finds a
    /// difference: a debug build stops at any other.
    #[test]
    #[cfg(debug_assertions)]
    fn the_phases_of_a_run_are_declared() {
        for (golden, ok) in [(MUX, true), (MUX_SWAPPED, false)] {
            let d = tempfile::tempdir().unwrap();
            let mut c = ctx(Some(golden), &["none"]);
            let meta = FrontendCmd.meta();
            c.env.live = Live::for_step(
                0,
                "check".to_owned(),
                "equiv.check",
                meta.phases,
                meta.optional_phases,
                meta.progress,
            );
            let r = run_with(&mut c, &params(d.path()), &fake());
            assert_eq!(r.is_ok(), ok);
        }
    }

    #[test]
    fn word_text_written_to_run_dir() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        run_with(&mut c, &params(d.path()), &fake()).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("word.golden.txt")).unwrap(),
            MUX
        );
        assert!(d.path().join("equiv/verdict.json").is_file());
    }

    /// A refused run writes nothing and changes no file of the user.
    #[test]
    fn the_files_of_another_owner_are_refused_and_kept() {
        for name in ["word.golden.txt", "bundle.json"] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join(name), "mine").unwrap();
            let mut c = ctx(Some(MUX), &["none"]);
            let h = fake();
            let e = run_with(&mut c, &params(d.path()), &h).unwrap_err();
            assert_eq!(e.code().as_str(), "EQV0043", "{name}");
            assert!(e.message.contains(name), "{e:?}");
            assert!(h.seen.borrow().is_empty(), "the worker must not run");
            let left: Vec<_> = std::fs::read_dir(d.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(left, [name]);
            assert_eq!(
                std::fs::read_to_string(d.path().join(name)).unwrap(),
                "mine"
            );
        }
    }

    #[test]
    fn a_foreign_equiv_folder_is_refused_before_any_write() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("equiv")).unwrap();
        std::fs::write(d.path().join("equiv/notes.txt"), "mine").unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let e = run_with(&mut c, &params(d.path()), &fake()).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0023");
        assert!(d.path().join("equiv/notes.txt").is_file());
        assert!(!d.path().join("bundle.json").exists());
        assert!(!d.path().join("word.golden.txt").exists());
    }

    #[test]
    fn a_run_directory_is_used_again() {
        let d = tempfile::tempdir().unwrap();
        for text in [MUX_SWAPPED, MUX] {
            let mut c = ctx(Some(text), &["none"]);
            let r = run_with(&mut c, &params(d.path()), &fake());
            assert_eq!(r.is_ok(), text == MUX);
            assert_eq!(
                std::fs::read_to_string(d.path().join("word.golden.txt")).unwrap(),
                text
            );
        }
    }

    /// The worker gets the bytes that `elaborate` recorded, they are the bundle.json of
    /// the run, and the verdict records their hash.
    #[test]
    fn the_recorded_bundle_is_what_the_check_uses() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let h = fake();
        run_with(&mut c, &params(d.path()), &h).unwrap();
        assert_eq!(*h.seen.borrow(), RECORD);
        assert_eq!(std::fs::read(d.path().join("bundle.json")).unwrap(), RECORD);
        let verdict = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
        let hash = super::super::slang::bundle_hash(RECORD);
        assert!(verdict.contains(&hash), "{verdict}");
    }
}
