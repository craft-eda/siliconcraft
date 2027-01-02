//! The netlist run on ibex-small: the gold RTL of `ibex_top` against the synthesized netlist,
//! with the pinned tools when the tool manifest is there (`nix develop .#synth`).
//!
//! A measurement, not a check of a result: it runs only when `SC_IBEX_AST` (the AST JSON of
//! `ibex_top`, from `cargo xtask equiv survey --case ibex-small --save-ast <path>`) and
//! `SC_IBEX_NETLIST` are set, with `SC_IBEX_SECS` as the time budget (default 600) and
//! `SC_IBEX_DIR` as the run directory (default a temporary one), `SC_IBEX_SIM_ROUNDS` (default 64) for
//! the random runs and `SC_IBEX_GOLD_MUL` (`dadda_bk`, the default, or `array`) for the gold `*`, and
//! prints the peak memory, the counts and the verdict. It needs
//! `SC_SKY130_HD` (`nix develop`). Run it with
//! `cargo nextest run -p sc-app equiv::ibex_smoke --run-ignored only --no-capture`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use fc_equiv::budget::Budget;
use fc_equiv::codes::EQV0008;
use fc_equiv::model::ir::{Edge, Level};
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::run::{NetlistJob, run_netlist};
use fc_equiv::runner::{Runner, Tool, ToolIdentity};

use super::meter::JobMeter;

use super::runner::ProcessRunner;

/// The runner without a tool manifest: every tool is unavailable (`EQV0008`).
struct Missing(Diagnostic);

impl Runner for Missing {
    fn identify(&self, _tool: Tool) -> Result<ToolIdentity, Diagnostic> {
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
        cell_lefs: vec![],
        black_boxes: Vec::new(),
        run_dir,
        budget: Budget {
            time: Duration::from_secs(secs),
            bmc_work: u64::MAX,
            conflicts: None,
            jobs: NonZeroUsize::MIN,
        },
        sim_rounds: env("SC_IBEX_SIM_ROUNDS")
            .and_then(|s| s.parse().ok())
            .unwrap_or(64),
        bmc_depth: 8,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: fc_equiv::rtl::map::MapOptions::default().unroll_cap,
        gold_mul: env("SC_IBEX_GOLD_MUL").map_or_else(Default::default, |m| {
            fc_equiv::model::blast::mul::MulArch::from_name(&m).expect("SC_IBEX_GOLD_MUL")
        }),
        record: None,
        constants: vec![],
        ignored_outputs: vec![],
    };
    let runner: Box<dyn Runner> = match ProcessRunner::from_env() {
        Ok(r) => Box::new(r),
        Err(d) => {
            eprintln!("tools: {}", d.message);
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
