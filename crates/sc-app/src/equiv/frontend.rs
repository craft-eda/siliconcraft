//! `equiv.frontend`: the RTL of the design checked against the frozen Word IR.
//!
//! The command is a query. It prints the frozen Word IR, runs the pinned slang worker in its
//! `--ast-json` mode on the request bundle of the RTL, and hands both to
//! `sc_equiv::run::run_frontend`. It changes nothing in the design and succeeds only for the
//! status `equivalent`.

use std::path::Path;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::live::Live;
use sc_equiv::budget::Meter;
use sc_equiv::run::{FrontendJob, run_frontend_observed};
use sc_equiv::runner::Runner;
use sc_equiv::verdict::RunStatus;
use sc_frontend::codes::NO_TOP;
use sc_frontend::elab_bundle::{ELAB_BUNDLE, ElabBundle};
use sc_kernel::{Ctx, Job};
use sc_word::{WORD_GOLDEN, WordIr};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::knobs::{default_notes, settings};
use super::meter::JobMeter;
use super::runner::ProcessRunner;
use super::slang::{SlangAst, run as run_slang};
use crate::codes::{EQUIV_FILE, EQUIV_NO_BUNDLE, EQUIV_NO_GOLDEN};
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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

/// The units of progress: every phase counts work units of the search.
const UNIT: &str = "work units";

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
            The clock is the knob `equiv.clock`; it has no default, and a run without it is `APP1001`. `[\"none\"]` is for a design without a register, otherwise give the port and `posedge`. `equiv.resets` maps the reset ports to `high` or `low`; empty means that the design has no reset port. `equiv.constants` holds input ports at 0 or 1 in every step (test ports), and `equiv.ignore_outputs` leaves out outputs that only the implementation has (a scan out); the result names both. The other knobs `equiv.*` (`time_s`, `induct_work`, `bmc_work`, `memory_mb`, `jobs`, `sim_rounds`, `seed`, `bmc_depth`, `x_rate_warn`, `unroll_cap`, `reset_steps`, `engine`, `checker`) have defaults, and a note `APP1003` states each one that has its default value. The checker needs the pinned tools of `SC_EQUIV_TOOLS` and the slang worker (`SC_WORKERS`).\n\n\
            `out_dir` is the directory of the run: `word.golden.txt` (the printed Word IR), `bundle.json` (the request of the worker) and `equiv/` with `verdict.json`, `stats.json`, `report.txt` and the models, certificates and traces. The command clears `equiv/` first when an earlier run created it (it holds the marker `.sc-equiv-run`) or it is empty; any other `equiv/` is refused with `EQV0023` and left as it is. The phases are `read`, `miter`, `induct`, `cert`, `ric3` (engines `ric3` and `both`), `bmc` and `cover`, as far as the run gets. The engine `cones` has the phase `cones` after `read`, and `miter` and `bmc` only when a claim fails; it writes the claims to `equiv/points.tsv`.",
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
            "APP1001", "APP1002", "APP1003", "APP1004", "APP1005", "APP1006", "RTL0008",
            "EQV0001", "EQV0002", "EQV0003", "EQV0004", "EQV0005", "EQV0006",
            "EQV0007", "EQV0008", "EQV0009", "EQV0010", "EQV0011", "EQV0012", "EQV0013",
            "EQV0014", "EQV0015", "EQV0017", "EQV0018", "EQV0020", "EQV0021", "EQV0022",
            "EQV0033", "EQV0034", "EQV0035", "EQV0036", "EQV0037", "EQV0038", "RTL0436",
        ])
        .with_outputs(&["out_dir"])
        .with_plain_strings(&["top"])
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
    fn runner(&self, job: Job) -> Result<Box<dyn Runner>, Diagnostic>;
}

pub(super) struct Real;

impl Host for Real {
    fn ast(&self, ctx: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
        let env = WorkerEnv::of(&ctx.env)?;
        run_slang(&env, bundle)
    }

    fn runner(&self, job: Job) -> Result<Box<dyn Runner>, Diagnostic> {
        Ok(Box::new(ProcessRunner::from_env(job)?))
    }
}

/// A meter that charges the job and reports its progress in the open phase.
pub(super) struct LiveMeter {
    pub(super) inner: JobMeter,
    pub(super) job: Job,
    pub(super) live: Live,
}

impl Meter for LiveMeter {
    fn charge(&self, units: u64) -> Result<(), Diagnostic> {
        self.inner.charge(units)?;
        let p = self.job.progress();
        self.live.progress(p.done, p.total);
        Ok(())
    }

    fn check(&self) -> Result<(), Diagnostic> {
        self.inner.check()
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
    let text = sc_word::text::print(golden, design);
    let bundle = record.bytes();
    let out = Path::new(&p.out_dir);
    std::fs::create_dir_all(out).map_err(|e| {
        Diagnostic::new(EQUIV_FILE, format!("cannot create the run directory: {e}"))
    })?;
    let word_text = out.join("word.golden.txt");
    write(&word_text, text.as_bytes(), "word.golden.txt")?;
    write(&out.join("bundle.json"), &bundle, "bundle.json")?;
    for d in default_notes(&ctx.env.knobs) {
        ctx.env.emit(d);
    }
    let mut ast = host.ast(ctx, &bundle)?;
    for d in std::mem::take(&mut ast.notes) {
        ctx.env.emit(d);
    }
    let runner = host.runner(ctx.env.job.clone())?;
    let job = FrontendJob {
        ast_json: ast.json,
        bundle_hash: ast.bundle_hash,
        word_text,
        top: p.top.clone(),
        clock: set.clock.clone(),
        resets: set.resets.clone(),
        liberty: p.liberty.iter().map(Into::into).collect(),
        run_dir: out.to_owned(),
        budget: set.budget,
        sim_rounds: set.sim_rounds,
        bmc_depth: set.bmc_depth,
        x_rate_limit: set.x_rate_limit,
        seed: set.seed,
        unroll_cap: set.unroll_cap,
        reset_steps: set.reset_steps,
        // Every gate, the candidates the frontend check has always used.
        sim_scope: sc_equiv::search::signature::SimScope::Nodes,
        engine: set.engine,
        checker: set.checker,
        gold_mul: set.gold_mul,
        constants: set.constants.clone(),
        ignored_outputs: set.ignored_outputs.clone(),
        sweep_log: set.sweep_log.clone(),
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
    let meter = LiveMeter {
        inner: JobMeter::new(ctx.env.job.clone()),
        job: ctx.env.job.clone(),
        live: ctx.env.live.clone(),
    };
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
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use sc_api::knob::KnobValue;
    use sc_db::Db;
    use sc_equiv::runner::ProcessResult;
    use sc_equiv::runner::{Tool, ToolIdentity};
    use sc_equiv::testing::FakeRunner;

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

    /// The recorded AST `ast` and a certifaiger with the recorded answer `cert`, or none.
    pub(in crate::equiv) struct Fake {
        pub(in crate::equiv) out: PathBuf,
        pub(in crate::equiv) ast: &'static str,
        pub(in crate::equiv) cert: Option<&'static str>,
        /// rIC3 answers UNSAT and writes a certificate, which certifaiger checks.
        ric3: bool,
        pub(in crate::equiv) seen: std::cell::RefCell<Vec<u8>>,
    }

    pub(in crate::equiv) fn fake(out: &Path) -> Fake {
        Fake {
            out: out.into(),
            ast: "run_mux",
            cert: Some("accept"),
            ric3: false,
            seen: std::cell::RefCell::default(),
        }
    }

    impl Host for Fake {
        fn ast(&self, _: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
            *self.seen.borrow_mut() = bundle.to_vec();
            let p = Path::new(crate::manifest_dir())
                .join(format!("../sc-equiv-rtl/tests/ast/{}.json", self.ast));
            Ok(SlangAst {
                json: std::fs::read(p).unwrap(),
                bundle_hash: super::super::slang::bundle_hash(bundle),
                notes: Vec::new(),
            })
        }

        fn runner(&self, _: Job) -> Result<Box<dyn Runner>, Diagnostic> {
            let Some(name) = self.cert else {
                return Ok(Box::new(FakeRunner::new()));
            };
            let fx = Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures");
            let read = |ext: &str| std::fs::read(fx.join(format!("{name}.{ext}"))).unwrap();
            let result = ProcessResult {
                exit: Some(
                    String::from_utf8(read("exit"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap(),
                ),
                stdout: read("stdout"),
                stderr: read("stderr"),
                truncated: false,
                wall: Duration::ZERO,
                peak_rss_bytes: None,
                stopped: None,
            };
            let eq = std::path::absolute(self.out.join("equiv/cert")).unwrap();
            let id = |name: &str| ToolIdentity {
                path: PathBuf::from(format!("/nix/store/x/bin/{name}")),
                version: "1".to_owned(),
                blake3: "00".repeat(32),
            };
            let witness = if self.ric3 {
                eq.join("witness-ric3.aig")
            } else {
                eq.join("witness.aig")
            };
            let r = FakeRunner::new()
                .with_identity(Tool::Certifaiger, id("check"))
                .with_identity(Tool::Ric3, id("ric3"))
                .with_run(
                    Tool::Certifaiger,
                    [eq.join("model.aig"), witness.clone()],
                    result,
                );
            let r = if self.ric3 {
                r.with_run_writing(
                    Tool::Ric3,
                    sc_equiv::ric3::invocation(&eq.join("model.aig"), &witness),
                    ProcessResult {
                        exit: Some(0),
                        stdout: b"UNSAT\n".to_vec(),
                        stderr: Vec::new(),
                        truncated: false,
                        wall: Duration::ZERO,
                        peak_rss_bytes: None,
                        stopped: None,
                    },
                    vec![(witness, b"cert".to_vec())],
                )
            } else {
                r
            };
            Ok(Box::new(r))
        }
    }

    fn ctx_with(golden: Option<&str>, record: Option<&[u8]>, clock: &[&str]) -> Ctx {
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
        let mut t = c.db.begin();
        if let Some(text) = golden {
            let (ir, _) = sc_word::text::parse(text, "golden.wir", &mut t).unwrap();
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
        let e = run_with(&mut c, &params(d.path()), &fake(d.path())).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1005");
    }

    #[test]
    fn missing_bundle_record_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx_with(Some(MUX), None, &["none"]);
        let h = fake(d.path());
        let e = run_with(&mut c, &params(d.path()), &h).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1006");
        assert!(h.seen.borrow().is_empty(), "the worker must not run");
    }

    #[test]
    fn missing_clock_knob_is_error() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &[]);
        let e = run_with(&mut c, &params(d.path()), &fake(d.path())).unwrap_err();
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
        let out = run_with(&mut c, &params(d.path()), &fake(d.path())).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
    }

    #[test]
    fn liberty_paths_passed() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let mut p = params(d.path());
        p.liberty = vec![d.path().join("absent.lib").to_string_lossy().into_owned()];
        let e = run_with(&mut c, &p, &fake(d.path())).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0005");
        assert!(e.message.contains("absent.lib"), "{e:?}");
    }

    #[test]
    fn defaults_reported_as_notes() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        c.env
            .knobs
            .insert("equiv.bmc_depth".into(), KnobValue::Int(7));
        run_with(&mut c, &params(d.path()), &fake(d.path())).unwrap();
        let notes: Vec<String> = diags(&mut c)
            .into_iter()
            .filter(|x| x.code().as_str() == "APP1003")
            .map(|x| x.message)
            .collect();
        assert_eq!(notes.len(), all_defs().len() - 3, "{notes:?}");
        assert!(
            notes
                .iter()
                .any(|m| m.contains("equiv.time_s") && m.contains("20520"))
        );
        assert!(notes.iter().all(|m| !m.contains("bmc_depth")));
    }

    #[test]
    fn exit_status_zero_only_for_equivalent() {
        let run = |golden: &str, ast: &'static str, cert: Option<&'static str>, top: &str| {
            let d = tempfile::tempdir().unwrap();
            let mut c = ctx(Some(golden), &["none"]);
            let mut h = fake(d.path());
            h.ast = ast;
            h.cert = cert;
            let mut p = params(d.path());
            p.top = top.into();
            run_with(&mut c, &p, &h).map_err(|e| e.code().as_str().to_owned())
        };
        assert!(run(MUX, "run_mux", Some("accept"), "run_mux").is_ok());
        // Different: the inputs of the multiplexer are swapped.
        assert_eq!(
            run(MUX_SWAPPED, "run_mux", None, "run_mux").unwrap_err(),
            "EQV0002"
        );
        // Undecided: no certifaiger is available for the proof.
        assert_eq!(run(MUX, "run_mux", None, "run_mux").unwrap_err(), "EQV0008");
        // Vacuous: the output has no reachable defined state.
        assert_eq!(
            run(VAC, "run_vac", Some("accept"), "run_vac").unwrap_err(),
            "EQV0003"
        );
        // Internal error: the checker rejects the certificate.
        assert_eq!(
            run(MUX, "run_mux", Some("reject-safety"), "run_mux").unwrap_err(),
            "EQV0006"
        );
    }

    /// The engine `ric3` opens its phase `ric3` (a phase the command does not declare stops a
    /// debug build) and proves the bits with the certificate of rIC3.
    #[test]
    #[cfg(debug_assertions)]
    fn engine_ric3_runs_its_phase() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        c.env
            .knobs
            .insert("equiv.engine".into(), KnobValue::Str("ric3".into()));
        let meta = FrontendCmd.meta();
        c.env.live = Live::for_step(
            0,
            "check".to_owned(),
            "equiv.check",
            meta.phases,
            meta.optional_phases,
            meta.progress,
        );
        let mut h = fake(d.path());
        h.ric3 = true;
        let out = run_with(&mut c, &params(d.path()), &h).unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
        assert!(d.path().join("equiv/cert/witness-ric3.aig").is_file());
        assert!(d.path().join("equiv/cert/ric3-checker.log").is_file());
    }

    #[test]
    fn word_text_written_to_run_dir() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        run_with(&mut c, &params(d.path()), &fake(d.path())).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("word.golden.txt")).unwrap(),
            MUX
        );
        assert!(d.path().join("equiv/verdict.json").is_file());
    }

    /// The worker gets the bytes that `elaborate` recorded, they are the bundle.json of
    /// the run, and the verdict records their hash.
    #[test]
    fn the_recorded_bundle_is_what_the_check_uses() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let h = fake(d.path());
        run_with(&mut c, &params(d.path()), &h).unwrap();
        assert_eq!(*h.seen.borrow(), RECORD);
        assert_eq!(std::fs::read(d.path().join("bundle.json")).unwrap(), RECORD);
        let verdict = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
        let hash = super::super::slang::bundle_hash(RECORD);
        assert!(verdict.contains(&hash), "{verdict}");
    }
}
