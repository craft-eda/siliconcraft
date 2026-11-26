//! The hold-constant sign-off cases with the real pinned tools: the gold RTL `hold_*` of
//! `sc-equiv-rtl` against the hand-written netlists of `sc-equiv/tests/hold`, with the own
//! split checker (`CaDiCaL`, lrat-trim) and with certifaiger. The positives must be
//! `Equivalent` with every output bit proved; the negatives must be `Undecided` with
//! `EQV0016` (the trace refutes only its gold start). Each case prints its verdict and wall time.
//!
//! Needs the tool manifest of `nix develop .#synth`, so it is `#[ignore]`:
//! `nix develop .#synth -c cargo nextest run -p sc-app equiv::hold_real --run-ignored only --no-capture`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_equiv::budget::Budget;
use sc_equiv::codes::{EQV0007, EQV0016};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{Checker, Engine, NetlistJob, run_netlist};
use sc_equiv::search::signature::SimScope;
use sc_equiv::verdict::{BitStatus, RunStatus};
use sc_kernel::Job;

use super::meter::JobMeter;
use super::runner::ProcessRunner;

fn root(rel: &str) -> PathBuf {
    Path::new(crate::manifest_dir()).join("..").join(rel)
}

fn job(dir: &Path, case: &str, steps: u32, checker: Checker) -> NetlistJob {
    let lib = PathBuf::from(std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (nix develop)"))
        .join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    NetlistJob {
        ast_json: std::fs::read(root(&format!("sc-equiv-rtl/tests/ast/{case}.json"))).unwrap(),
        bundle_hash: case.to_owned(),
        netlist: root(&format!("sc-equiv/tests/hold/{case}.v")),
        top: case.to_owned(),
        clock: ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: steps,
        liberty: vec![lib],
        black_boxes: Vec::new(),
        run_dir: dir.to_owned(),
        budget: Budget {
            time: Duration::from_secs(120),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 4 << 30,
            conflicts: None,
            jobs: NonZeroUsize::MIN,
        },
        sim_rounds: 64,
        bmc_depth: 8,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: SimScope::Cones,
        engine: Engine::Induct,
        checker,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        record: None,
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    }
}

fn run(case: &str, steps: u32, checker: Checker) -> RunStatus {
    let dir = tempfile::tempdir().unwrap();
    let runner = ProcessRunner::from_env(Job::default())
        .unwrap_or_else(|e| panic!("the pinned tools are missing: {e:?}"));
    let r = run_netlist(
        &job(dir.path(), case, steps, checker),
        &runner,
        &JobMeter::new(Job::default()),
    );
    let status = r.verdict.status();
    eprintln!("{case} steps {steps} {checker:?}: {}", status.as_str());
    let codes: Vec<_> = r.diagnostics.iter().map(|d| d.code().as_str()).collect();
    match status {
        RunStatus::Equivalent => {
            assert_eq!(r.verdict.counts().different, 0, "{case}");
            assert!(
                r.verdict
                    .bits()
                    .iter()
                    .all(|b| b.status == BitStatus::Proved)
            );
        }
        RunStatus::Undecided => {
            assert!(codes.contains(&EQV0016.as_str()), "{case}: {codes:?}");
            assert!(!codes.contains(&EQV0007.as_str()), "{case}: {codes:?}");
            assert_eq!(r.verdict.counts().internal_errors, 0, "{case}");
        }
        _ => panic!("{case}: {codes:?}"),
    }
    status
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn hold_constants_are_proved_with_both_checkers() {
    for case in [
        "hold_async",
        "hold_sync",
        "hold_and",
        "hold_en0",
        "hold_constd",
        "hold_loop",
    ] {
        for checker in [Checker::Own, Checker::Certifaiger] {
            assert_eq!(run(case, 1, checker), RunStatus::Equivalent, "{case}");
        }
    }
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn hold_constants_that_are_not_constant_stay_undecided() {
    for (case, steps) in [
        ("hold_noreset", 1),
        ("hold_async", 0),
        ("hold_intrst", 1),
        ("hold_syncfeed", 1),
    ] {
        assert_eq!(
            run(case, steps, Checker::Own),
            RunStatus::Undecided,
            "{case}"
        );
    }
}
