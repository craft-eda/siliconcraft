//! The netlist run on ibex-small: the gold RTL of `ibex_top` against the synthesized netlist,
//! with the pinned certifaiger when the tool manifest is there (`nix develop .#synth`).
//!
//! A measurement, not a check of a result: it runs only when `SC_IBEX_AST` (the AST JSON of
//! `ibex_top`, from `cargo xtask equiv survey --case ibex-small --save-ast <path>`) and
//! `SC_IBEX_NETLIST` are set, with `SC_IBEX_SECS` as the time budget (default 600) and
//! `SC_IBEX_DIR` as the run directory (default a temporary one), `SC_IBEX_SIM_SCOPE`
//! (`latches`, `cones`, the default, or `nodes`) and `SC_IBEX_SIM_ROUNDS` (default 64) for the
//! simulation candidates, `SC_IBEX_GOLD_MUL` (`dadda_bk`, the default, or `array`) for the gold `*`,
//! `SC_IBEX_ENGINE` (`cones`, the default, `induct`, `ric3` or `both`) for the
//! engine of the proof, `SC_IBEX_CHECKER` (`own`, the default, or `certifaiger`, the unmodified
//! reference, for the cross-check) for the certificate checker, and prints the phase times,
//! the peak memory, the sizes of the models, the candidates, the lemmas and the verdict. It needs
//! `SC_SKY130_HD` (`nix develop`). Run it with
//! `cargo nextest run -p sc-app equiv::ibex_smoke --run-ignored only --no-capture`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv::budget::Budget;
use sc_equiv::codes::EQV0008;
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{Engine, NetlistJob, run_netlist};
use sc_equiv::runner::{Invocation, Limits, ProcessResult, Runner, Tool, ToolIdentity};
use sc_equiv::search::signature::SimScope;
use sc_kernel::Job;

use super::meter::JobMeter;

/// The checker named by `SC_IBEX_CHECKER`; the own split checker when it is unset.
fn checker_from(name: Option<&str>) -> sc_equiv::run::Checker {
    name.map_or(sc_equiv::run::Checker::Own, |c| {
        sc_equiv::run::Checker::from_name(c).expect("SC_IBEX_CHECKER")
    })
}

#[test]
fn ibex_checker_defaults_to_own() {
    assert_eq!(checker_from(None), sc_equiv::run::Checker::Own);
    assert_eq!(
        checker_from(Some("certifaiger")),
        sc_equiv::run::Checker::Certifaiger
    );
}
use super::runner::ProcessRunner;

/// The runner without a tool manifest: every tool is unavailable (`EQV0008`).
struct Missing(Diagnostic);

impl Runner for Missing {
    fn identify(&self, _tool: Tool) -> Result<ToolIdentity, Diagnostic> {
        Err(self.0.clone())
    }

    fn run(&self, _inv: &Invocation, _limits: &Limits) -> Result<ProcessResult, Diagnostic> {
        Err(self.0.clone())
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

#[test]
#[ignore = "a measurement on ibex-small; needs SC_IBEX_AST and SC_IBEX_NETLIST"]
fn ibex_small_smoke() {
    let (Some(ast), Some(netlist)) = (env("SC_IBEX_AST"), env("SC_IBEX_NETLIST")) else {
        eprintln!("ibex_small_smoke: SC_IBEX_AST and SC_IBEX_NETLIST are not set, skipped");
        return;
    };
    let secs: u64 = env("SC_IBEX_SECS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let tmp = tempfile::tempdir().unwrap();
    let run_dir = env("SC_IBEX_DIR").map_or_else(|| tmp.path().to_owned(), PathBuf::from);
    let lib = PathBuf::from(env("SC_SKY130_HD").expect("SC_SKY130_HD (run inside nix develop)"))
        .join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let job = NetlistJob {
        ast_json: std::fs::read(ast).unwrap(),
        bundle_hash: "ibex-small".to_owned(),
        netlist: netlist.into(),
        top: "ibex_top".to_owned(),
        clock: ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: 1,
        liberty: vec![lib],
        black_boxes: Vec::new(),
        run_dir,
        budget: Budget {
            time: Duration::from_secs(secs),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 32 << 30,
            conflicts: None,
            jobs: NonZeroUsize::MIN,
        },
        sim_rounds: env("SC_IBEX_SIM_ROUNDS")
            .and_then(|s| s.parse().ok())
            .unwrap_or(64),
        bmc_depth: 8,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: match env("SC_IBEX_SIM_SCOPE").as_deref() {
            Some("latches") => SimScope::Latches,
            Some("nodes") => SimScope::Nodes,
            _ => SimScope::Cones,
        },
        engine: env("SC_IBEX_ENGINE").map_or(Engine::Cones, |e| {
            Engine::from_name(&e).expect("SC_IBEX_ENGINE")
        }),
        checker: checker_from(env("SC_IBEX_CHECKER").as_deref()),
        gold_mul: env("SC_IBEX_GOLD_MUL").map_or_else(Default::default, |m| {
            sc_equiv::model::blast::mul::MulArch::from_name(&m).expect("SC_IBEX_GOLD_MUL")
        }),
        record: None,
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    };
    let runner: Box<dyn Runner> = match ProcessRunner::from_env(Job::default()) {
        Ok(r) => Box::new(r),
        Err(d) => {
            eprintln!("certifaiger: {}", d.message);
            Box::new(Missing(Diagnostic::new(EQV0008, d.message)))
        }
    };
    let r = run_netlist(&job, runner.as_ref(), &JobMeter::new(Job::default()));
    let c = r.verdict.counts();
    eprintln!("load at start: {}", r.stats.load_average);
    eprintln!(
        "peak rss: {} MiB",
        r.stats.peak_rss_bytes.map_or(0, |b| b >> 20)
    );
    eprintln!("sat calls: {}", r.stats.sat_calls);
    eprintln!("count\tvalue");
    for (name, n) in &r.stats.counts {
        eprintln!("{name}\t{n}");
    }
    eprintln!(
        "verdict {}: outputs {} proved {} different {} vacuous {} undecided {} internal {}",
        r.verdict.status().as_str(),
        c.outputs,
        c.proved,
        c.different,
        c.vacuous,
        c.undecided,
        c.internal_errors
    );
    let shown: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|d| !d.code().as_str().starts_with("LIB"))
        .collect();
    eprintln!("diagnostics (not LIB): {}", shown.len());
    for d in shown.iter().take(40) {
        eprintln!("{}: {}", d.code().as_str(), d.message);
    }
}
