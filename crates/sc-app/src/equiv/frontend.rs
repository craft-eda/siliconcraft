//! `equiv.frontend`: the RTL of the design checked against the frozen Word IR.
//!
//! The command is a query. It prints the frozen Word IR, runs the pinned slang worker in its
//! `--ast-json` mode on the request bundle of the RTL, and hands both to
//! `sc_equiv::run::run_frontend`. It changes nothing in the design and succeeds only for the
//! status `equivalent`.

use std::cell::RefCell;
use std::path::Path;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::live::{Live, PhaseGuard};
use sc_equiv::budget::Meter;
use sc_equiv::run::{FrontendJob, run_frontend_observed};
use sc_equiv::runner::Runner;
use sc_equiv::verdict::RunStatus;
use sc_frontend::codes::{NO_RTL, NO_TOP, PARAM_OVERRIDE};
use sc_frontend::exchange::bundle::SlangOptions;
use sc_frontend::rtl::{RTL, Rtl};
use sc_frontend::slang;
use sc_kernel::{Ctx, Job};
use sc_synth::codes::SYN0532;
use sc_word::{WORD_GOLDEN, WordIr};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::knobs::{default_notes, settings};
use super::meter::JobMeter;
use super::runner::ProcessRunner;
use super::slang::{SlangAst, run as run_slang};
use crate::builtin::fail;
use crate::codes::EQUIV_FILE;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(FrontendCmd));
}

/// The parameters of `equiv.frontend`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FrontendParams {
    /// The top module, in the RTL and in the frozen Word IR.
    pub top: String,
    /// Parameter overrides of the top module that `synth.elaborate` was given, each
    /// `NAME=VALUE`.
    #[serde(default)]
    pub parameters: Vec<String>,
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
            &["equiv", "frontend", "worker"],
            &["liberty"],
        )
        .with_description(
            "Checks that the RTL of the design and the frozen Word IR (`word.golden`, made by `synth.elaborate`) compute the same value at every output bit of the top module, and that each bit can be defined. The RTL is mapped from slang's own AST, read by the pinned slang worker with the settings of `rtl.read` and the `frontend.*` knobs, and the Word IR from its printed text; both become one model, and an independent checker has to accept the certificate of every proof (`equiv/verdict.json` lists the tools). This is a check of the frontend, not of a netlist.\n\n\
            The command succeeds only for the status `equivalent`. A difference, an output bit with no reachable defined state, an undecided bit, a refused input and an internal error each fail it, with the summary of the verdict (`EQV0001` to `EQV0005`) and the reasons.\n\n\
            The clock is the knob `equiv.clock`; it has no default, and a run without it is `APP1001`. `[\"none\"]` is for a design without a register, otherwise give the port and `posedge`. `equiv.resets` maps the reset ports to `high` or `low`; empty means that the design has no reset port. The other knobs `equiv.*` (`time_s`, `memory_mb`, `jobs`, `sim_rounds`, `seed`, `bmc_depth`, `x_rate_warn`, `unroll_cap`) have defaults, and a note `APP1003` states each one that has its default value. The checker needs the pinned tools of `SC_EQUIV_TOOLS` and the slang worker (`SC_WORKERS`).\n\n\
            `out_dir` is the directory of the run: `word.golden.txt` (the printed Word IR), `bundle.json` (the request of the worker) and `equiv/` with `verdict.json`, `stats.json`, `report.txt` and the models, certificates and traces. The command clears `equiv/` first. The phases are `read`, `miter`, `induct`, `cert`, `bmc` and `cover`, as far as the run gets.",
        )
        .with_examples(const { &[
            Example::flow(
                "Check a register with an enable and an asynchronous reset",
                r#"[knobs.equiv]
clock = ["clk", "posedge"]
resets = { rst_n = "low" }

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "check"
command = "equiv.frontend"
params = { top = "sel_reg", out_dir = "out/help/equiv" }
"#,
            ).with_equiv_tools(),
        ]})
        .with_see_also(&["synth.elaborate", "synth.check", "rtl.read"])
        .with_diagnostics(&[
            "APP1001", "APP1002", "APP1003", "APP1004", "RTL0008", "RTL0009", "RTL0010",
            "SYN0532", "EQV0001", "EQV0002", "EQV0003", "EQV0004", "EQV0005", "EQV0006",
            "EQV0007", "EQV0008", "EQV0009", "EQV0010", "EQV0011", "EQV0012", "EQV0013",
            "EQV0014", "EQV0015",
        ])
        .with_outputs(&["out_dir"])
        .with_plain_strings(&["top", "parameters"])
        .with_phases(&["read"])
        .with_optional_phases(&["miter", "induct", "cert", "bmc", "cover"])
        .with_progress(&[
            ("read", UNIT),
            ("miter", UNIT),
            ("induct", UNIT),
            ("cert", UNIT),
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
trait Host {
    fn ast(&self, ctx: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic>;
    fn runner(&self, job: Job) -> Result<Box<dyn Runner>, Diagnostic>;
}

struct Real;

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
struct LiveMeter {
    inner: JobMeter,
    job: Job,
    live: Live,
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

fn write(path: &Path, bytes: &[u8], shown: &str) -> Result<(), Diagnostic> {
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
    let overrides = parameters(&p.parameters)?;
    ctx.env.job.check()?;
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let Some(golden) = design.ext::<WordIr>(&WORD_GOLDEN) else {
        return Err(Diagnostic::new(
            SYN0532,
            "the design holds no frozen Word IR: run `synth.elaborate` first",
        ));
    };
    let Some(rtl) = design.ext::<Rtl>(&RTL) else {
        return Err(Diagnostic::new(
            NO_RTL,
            "the design holds no RTL sources: run `rtl.read` first",
        ));
    };
    let options = SlangOptions::from_knobs(&ctx.env.knobs)?;
    let text = sc_word::text::print(golden, design);
    let bundle = slang::request(rtl, std::slice::from_ref(&p.top), &overrides, &options);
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
    let ast = host.ast(ctx, &bundle)?;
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
    };
    check(ctx, p, &job, runner.as_ref())
}

fn parameters(list: &[String]) -> Result<Vec<(String, String)>, Diagnostic> {
    list.iter()
        .map(|o| match o.split_once('=') {
            Some((n, v)) if crate::synth::is_identifier(n) => Ok((n.to_owned(), v.to_owned())),
            _ => Err(Diagnostic::new(
                PARAM_OVERRIDE,
                format!("parameter override `{o}` is not `NAME=VALUE` with an identifier as NAME"),
            )),
        })
        .collect()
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
    let slot: RefCell<Option<PhaseGuard>> = RefCell::new(None);
    let live = ctx.env.live.clone();
    let report = run_frontend_observed(job, runner, &meter, &|name| {
        // The old phase ends before the next begins: phases are serial siblings.
        *slot.borrow_mut() = None;
        *slot.borrow_mut() = Some(live.phase(name));
    });
    drop(slot);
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
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use sc_api::knob::{KnobValue, Knobs};
    use sc_db::Db;
    use sc_equiv::runner::ProcessResult;
    use sc_equiv::runner::{Tool, ToolIdentity};
    use sc_equiv::testing::FakeRunner;
    use sc_frontend::exchange::bundle::CompilationUnit;
    use sc_frontend::rtl::RtlInput;
    use sc_frontend::{FrontendKnobs, SlangKnobs};

    use super::super::knobs::EquivKnobs;
    use super::*;

    const MUX: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
        %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %1, %2 : i2\n  \
        output \"y\" %3\n}\n";
    const MUX_SWAPPED: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
        %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %2, %1 : i2\n  \
        output \"y\" %3\n}\n";

    /// The recorded AST of `run_mux` and a certifaiger that accepts.
    struct Fake {
        out: PathBuf,
    }

    impl Host for Fake {
        fn ast(&self, _: &Ctx, bundle: &[u8]) -> Result<SlangAst, Diagnostic> {
            let p = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../sc-equiv-rtl/tests/ast/run_mux.json");
            Ok(SlangAst {
                json: std::fs::read(p).unwrap(),
                bundle_hash: super::super::slang::bundle_hash(bundle),
            })
        }

        fn runner(&self, _: Job) -> Result<Box<dyn Runner>, Diagnostic> {
            let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-equiv-cert/tests/fixtures");
            let read = |ext: &str| std::fs::read(fx.join(format!("accept.{ext}"))).unwrap();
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
            Ok(Box::new(
                FakeRunner::new()
                    .with_identity(
                        Tool::Certifaiger,
                        ToolIdentity {
                            path: PathBuf::from("/nix/store/x/bin/check"),
                            version: "10.4.0".to_owned(),
                            blake3: "00".repeat(32),
                        },
                    )
                    .with_run(
                        Tool::Certifaiger,
                        [eq.join("model.aig"), eq.join("witness.aig")],
                        result,
                    ),
            ))
        }
    }

    fn ctx(golden: Option<&str>, clock: &[&str]) -> Ctx {
        let mut c = Ctx::new(Db::new());
        for d in EquivKnobs::defs()
            .into_iter()
            .chain(FrontendKnobs::defs())
            .chain(SlangKnobs::defs())
        {
            c.env.knobs.insert(d.name, d.default);
        }
        c.env.knobs.insert(
            "equiv.clock".into(),
            KnobValue::List(clock.iter().map(|s| (*s).to_owned()).collect()),
        );
        if let Some(text) = golden {
            let rtl = Rtl::new(RtlInput {
                sources: vec![("run_mux.sv".into(), "module run_mux; endmodule".into())],
                headers: vec![],
                include_dirs: vec![],
                defines: vec![],
                unit: CompilationUnit::Single,
            })
            .unwrap();
            let mut t = c.db.begin();
            let (ir, _) = sc_word::text::parse(text, "golden.wir", &mut t).unwrap();
            t.set_extension(Arc::new(rtl)).unwrap();
            t.set_extension(Arc::new(ir.golden())).unwrap();
            let _ = t.commit("test");
        }
        c
    }

    fn params(dir: &Path) -> FrontendParams {
        FrontendParams {
            top: "run_mux".into(),
            parameters: vec![],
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
        let e = run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "SYN0532");
    }

    #[test]
    fn missing_clock_knob_is_error() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &[]);
        let e = run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap_err();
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
        let out = run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap();
        assert_eq!((out.outputs, out.proved), (2, 2));
    }

    #[test]
    fn liberty_paths_passed() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        let mut p = params(d.path());
        p.liberty = vec![d.path().join("absent.lib").to_string_lossy().into_owned()];
        let e = run_with(
            &mut c,
            &p,
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap_err();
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
        run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap();
        let notes: Vec<String> = diags(&mut c)
            .into_iter()
            .filter(|x| x.code().as_str() == "APP1003")
            .map(|x| x.message)
            .collect();
        assert_eq!(notes.len(), EquivKnobs::defs().len() - 2, "{notes:?}");
        assert!(
            notes
                .iter()
                .any(|m| m.contains("equiv.time_s") && m.contains("600"))
        );
        assert!(notes.iter().all(|m| !m.contains("bmc_depth")));
    }

    #[test]
    fn exit_status_zero_only_for_equivalent() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        assert!(
            run_with(
                &mut c,
                &params(d.path()),
                &Fake {
                    out: d.path().into()
                }
            )
            .is_ok()
        );
        // The same RTL against a Word IR with the inputs swapped: a difference.
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX_SWAPPED), &["none"]);
        let e = run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0002");
    }

    #[test]
    fn word_text_written_to_run_dir() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(Some(MUX), &["none"]);
        run_with(
            &mut c,
            &params(d.path()),
            &Fake {
                out: d.path().into(),
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("word.golden.txt")).unwrap(),
            MUX
        );
        assert!(d.path().join("bundle.json").is_file());
        assert!(d.path().join("equiv/verdict.json").is_file());
    }
}
