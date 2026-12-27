//! The equivalence check with the real pinned tools: the certificate checker with `CaDiCaL` and
//! lrat-trim.
//!
//! These tests need the tool manifest of `nix develop .#synth` (or `.#ref`), so they are
//! `#[ignore]`: they show as skipped everywhere else, never as passed. Run them with
//! `nix develop .#synth -c cargo nextest run -p sc-app equiv::cert_real --run-ignored only`.
//! Each test fails when the manifest is missing.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::meter::JobMeter;
use super::runner::{ProcessRunner, TOOLS_VAR};
use sc_equiv::budget::Budget;
use sc_equiv::cones::Fault;
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{FrontendJob, NetlistJob, Report, run_frontend, run_netlist_with_faults};
use sc_equiv::runner::{Runner, Tool};
use sc_equiv::verdict::{BitStatus, RunStatus};
use sc_kernel::Job;

fn runner() -> ProcessRunner {
    ProcessRunner::from_env().unwrap_or_else(|e| {
        panic!("the pinned tools are missing (run under `nix develop .#synth`): {e:?}")
    })
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn pin_check_covers_the_check_script() {
    // The digest in the manifest is the one of `bin/check`. The rest of the closure (the
    // tools the script runs) is fixed by the read-only store path the script lives in.
    let id = runner().identify(Tool::Certifaiger).unwrap();
    assert_eq!(id.version, "10.4.0");
    // The same manifest with another digest for the checker is refused.
    let manifest = std::env::var_os(TOOLS_VAR).expect(TOOLS_VAR);
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(manifest).unwrap()).unwrap();
    json["tools"]["certifaiger"]["blake3"] = "00".repeat(32).into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("equiv-tools.json");
    std::fs::write(&path, json.to_string()).unwrap();
    let e = ProcessRunner::from_manifest(&path).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0008");
    assert!(
        e.message
            .contains("tool `certifaiger` (binary check) does not match its pinned blake3 digest"),
        "{}",
        e.message
    );
}

fn ast(case: &str) -> Vec<u8> {
    let dir = Path::new(crate::manifest_dir()).join("../sc-equiv-rtl/tests/ast");
    std::fs::read(dir.join(format!("{case}.json"))).unwrap()
}

/// The job of the recorded case `case` against the Word IR `word` in the folder `dir`.
fn job(dir: &Path, case: &str, word: &str) -> FrontendJob {
    let word_text = dir.join("impl.wir");
    std::fs::write(&word_text, word).unwrap();
    FrontendJob {
        ast_json: ast(case),
        bundle_hash: case.to_owned(),
        word_text,
        top: case.to_owned(),
        clock: ClockSpec::One {
            port: "clk_i".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst_ni".to_owned(), Level::Low)],
        reset_steps: 1,
        liberty: vec![],
        black_boxes: vec![],
        run_dir: dir.to_owned(),
        budget: Budget {
            time: Duration::from_secs(120),
            bmc_work: u64::MAX,
            conflicts: None,
            jobs: NonZeroUsize::MIN,
        },
        sim_rounds: 4,
        bmc_depth: 4,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        constants: vec![],
        ignored_outputs: vec![],
    }
}

/// The run of [`job`] with the pinned tools has the status `want`, and the checker accepted a
/// certificate when every bit is proved.
fn run_case(case: &str, word: &str, want: RunStatus) {
    let dir = tempfile::tempdir().unwrap();
    let meter = JobMeter::new(Job::default());
    let r = run_frontend(&job(dir.path(), case, word), &runner(), &meter);
    assert_eq!(r.verdict.status(), want, "{case}: {:?}", r.diagnostics);
    assert_eq!(r.verdict.counts().internal_errors, 0, "{case}");
    if want == RunStatus::Equivalent {
        let log = dir.path().join("equiv/cert/checker.log");
        let log = std::fs::read_to_string(log).unwrap();
        assert!(log.contains("outcome: accepted\n"), "{log}");
    }
}

/// Rule "free start": a data register without a reset behind a valid bit.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_free_starts() {
    let word = "sc.word 1\nmodule \"run_valid_data\" {\n  %0 = input \"clk_i\" : i1\n  \
         %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
         %4 = not %1 : i1\n  %5 = const 0x0 : i1\n  %6 = const 0x1 : i1\n  \
         %7 = reg \"valid_q\" %0, %6 en %2 rst async %4, %5 : i1\n  \
         %8 = reg \"data_q[3:0]\" %0, %3 en %2 : i4\n  %9 = const 0x0 : i4\n  \
         %10 = mux %7, %8, %9 : i4\n  output \"q_o\" %10\n}\n";
    run_case("run_valid_data", word, RunStatus::Equivalent);
}

/// Rule "paired start": a register read before its first load. The complement of the data is different
/// after a load, whatever the start.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_paired_starts() {
    let right = "sc.word 1\nmodule \"run_unreset_read\" {\n  %0 = input \"clk_i\" : i1\n  \
         %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
         %4 = reg \"q_o[3:0]\" %0, %3 en %2 : i4\n  output \"q_o\" %4\n}\n";
    run_case("run_unreset_read", right, RunStatus::Equivalent);
    let wrong = right.replace(
        "%4 = reg \"q_o[3:0]\" %0, %3",
        "%5 = not %3 : i4\n  %4 = reg \"q_o[3:0]\" %0, %5",
    );
    assert_ne!(right, wrong);
    run_case("run_unreset_read", &wrong, RunStatus::Different);
}

/// `run_x_load` (a register that a kill input sets to x) against a Word IR text that stores
/// 5 or 0 where gold stores x.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_any_value_for_a_stored_x() {
    for stored in [5, 0] {
        let word = format!(
            "sc.word 1\nmodule \"run_x_load\" {{\n  %0 = input \"clk_i\" : i1\n  \
             %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
             %3 = input \"kill_i\" : i1\n  %4 = input \"d_i\" : i4\n  %5 = not %1 : i1\n  \
             %6 = const 0x0 : i4\n  %7 = const 0x{stored:x} : i4\n  %8 = mux %3, %7, %4 : i4\n  \
             %9 = or %3, %2 : i1\n  \
             %10 = reg \"q_o[3:0]\" %0, %8 en %9 rst async %5, %6 : i4\n  output \"q_o\" %10\n}}\n"
        );
        run_case("run_x_load", &word, RunStatus::Equivalent);
    }
}

/// The netlist of `net_facts`: the output register reads the high state bit where gold compares the
/// state with its last value, so the proof needs a fact about the state and the solver.
const FACTS: &str = "module net_facts (clk_i, rst_ni, y_o);
  input clk_i, rst_ni;
  output y_o;
  wire n0, n1;
  wire [1:0] s_q;
  sky130_fd_sc_hd__nor2_1 g0 (.A(s_q[0]), .B(s_q[1]), .Y(n0));
  sky130_fd_sc_hd__and2b_1 g1 (.A_N(s_q[1]), .B(s_q[0]), .X(n1));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[0]  (.CLK(clk_i), .D(n0), .RESET_B(rst_ni), .Q(s_q[0]));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[1]  (.CLK(clk_i), .D(n1), .RESET_B(rst_ni), .Q(s_q[1]));
  sky130_fd_sc_hd__dfrtp_1 y_q_reg (.CLK(clk_i), .D(s_q[1]), .RESET_B(rst_ni), .Q(y_o));
endmodule
";

/// The run of [`FACTS`] with the seeded errors `faults`.
fn run_facts(dir: &tempfile::TempDir, faults: &[Fault]) -> Report {
    let netlist = dir.path().join("impl.v");
    std::fs::write(&netlist, FACTS).unwrap();
    let lib = PathBuf::from(std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (nix develop)"));
    let f = job(dir.path(), "net_facts", "");
    let j = NetlistJob {
        ast_json: f.ast_json,
        bundle_hash: f.bundle_hash,
        netlist,
        top: f.top,
        clock: f.clock,
        resets: f.resets,
        reset_steps: f.reset_steps,
        liberty: vec![lib.join("sky130_fd_sc_hd__tt_025C_1v80.lib")],
        cell_lefs: vec![],
        black_boxes: vec![],
        run_dir: f.run_dir,
        budget: f.budget,
        sim_rounds: f.sim_rounds,
        bmc_depth: f.bmc_depth,
        x_rate_limit: f.x_rate_limit,
        seed: f.seed,
        unroll_cap: f.unroll_cap,
        gold_mul: f.gold_mul,
        record: None,
        constants: vec![],
        ignored_outputs: vec![],
    };
    let meter = JobMeter::new(Job::default());
    run_netlist_with_faults(&j, &runner(), &meter, &Rules::exact(), faults)
}

/// The solver answers claims, and lrat-trim checks its proofs.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn accepts_a_certificate_with_a_fact_that_the_solver_decides() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_facts(&dir, &[]);
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    let asked = r.stats.counts.iter().find(|c| c.0 == "cert-asked");
    assert!(asked.is_some_and(|c| c.1 > 0), "{:?}", r.stats.counts);
}

/// The same certificate without its proof steps.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn refuses_a_certificate_without_its_steps() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_facts(&dir, &[Fault::LostSteps]);
    assert_eq!(
        r.verdict.status(),
        RunStatus::InternalError,
        "{:?}",
        r.diagnostics
    );
    assert!(r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0006"));
    let bits = r.verdict.bits();
    assert!(bits.iter().all(|b| b.status != BitStatus::Proved));
}

/// The real solver stops at the time limit, and that is no answer.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn the_time_limit_stops_the_solver() {
    let dir = tempfile::tempdir().unwrap();
    run_facts(&dir, &[]);
    let cert = dir.path().join("equiv/cert");
    let script = runner().identify(Tool::Certifaiger).unwrap().path;
    let check = |time| {
        sc_equiv::cert::check_cones(
            (&script, &runner()),
            [
                &cert.join("step.aig"),
                &cert.join("step.claims"),
                &cert.join("cones.cert"),
            ],
            &cert.join("again.log"),
            time,
            (1, &false.into()),
            &[true],
        )
    };
    check(Duration::from_secs(60)).unwrap();
    let e = check(Duration::ZERO).unwrap_err();
    assert_eq!(e.code().as_str(), "EQV0010");
}
