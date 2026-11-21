//! The sign-off with held test ports: hand-written Sky130 netlists (needs `SC_SKY130_HD`) against
//! the recorded gold `net_ff` and `net_comb`, and a fake certifaiger. Nothing here reads
//! synthesis or test insertion code: the netlists are written by hand.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use common::{netlist_job, no_runner, runner};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::miter::HeldOn;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist};
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::RunStatus;
use std::path::Path;

/// `net_ff` with a scan flop: `q <= scan_en ? scan_in : q ^ d`, and a scan out that reads `q`.
const SCAN_FF: &str = "module net_ff (clk_i, rst_ni, d_i, scan_in, scan_en, q_o, scan_out);
  input clk_i, rst_ni, d_i, scan_in, scan_en;
  output q_o, scan_out;
  wire n;
  sky130_fd_sc_hd__xor2_1 x0 (.A(q_o), .B(d_i), .X(n));
  sky130_fd_sc_hd__sdfrtp_1 q_o_reg (.CLK(clk_i), .D(n), .SCD(scan_in), .SCE(scan_en), .RESET_B(rst_ni), .Q(q_o));
  sky130_fd_sc_hd__buf_1 so0 (.A(q_o), .X(scan_out));
endmodule
";

/// The gold `net_comb` is `y = (a & b) ^ c`, `z = ~(a | b)`; this netlist has no `c` in `y`.
const NO_C: &str = "module net_comb (a, b, c, y, z);
  input a, b, c;
  output y, z;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(y));
  sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(b), .Y(z));
endmodule
";

/// Makes the job of a case in a run directory.
type Make<'a> = &'a dyn Fn(&Path) -> NetlistJob;

fn meter() -> CountingMeter {
    CountingMeter::new(u64::MAX)
}

fn clocked(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

fn scan_job(d: &Path) -> NetlistJob {
    clocked(d, "net_ff", SCAN_FF)
}

fn codes(r: &Report) -> Vec<String> {
    r.diagnostics
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn note<'a>(r: &'a Report, code: &str) -> &'a str {
    r.diagnostics
        .iter()
        .find(|d| d.code().as_str() == code)
        .unwrap_or_else(|| panic!("{code} not in {:?}", codes(r)))
        .message
        .as_str()
}

#[test]
fn a_scan_netlist_proves_with_scan_enable_held_0() {
    let d = tempfile::tempdir().unwrap();
    let rn = runner(d.path(), "accept");
    let mut j = scan_job(d.path());
    j.constants = vec![("scan_en".to_owned(), false)];
    j.ignored_outputs = vec!["scan_out".to_owned()];
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // Only `q_o` is compared; the scan out is left out and the scan in is free and unread.
    let ports: Vec<&str> = r.verdict.bits().iter().map(|b| b.port.as_str()).collect();
    assert_eq!(ports, vec!["q_o"]);
    let held = r.verdict.held();
    assert_eq!(held.constants.len(), 1);
    assert_eq!(held.constants[0].on, HeldOn::ImplOnly);
    assert_eq!(held.free_impl_inputs, vec!["scan_in".to_owned()]);
}

#[test]
fn the_scan_pair_without_the_constant_is_refused() {
    // The mutation of the scan run: the same pair without `equiv.constants`. The scan data
    // reaches `q_o` through the free scan enable, so no equivalence is claimed: the run is
    // refused, never `equivalent`.
    let d = tempfile::tempdir().unwrap();
    let mut j = scan_job(d.path());
    j.ignored_outputs = vec!["scan_out".to_owned()];
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", codes(&r));
    assert!(codes(&r).contains(&"EQV0360".to_owned()), "{:?}", codes(&r));
}

#[test]
fn an_impl_only_input_without_a_constant_is_an_error() {
    // `scan_en` is held, `scan_in` is not, and the scan data is read once the enable is free:
    // here the enable is the free one.
    let d = tempfile::tempdir().unwrap();
    let mut j = scan_job(d.path());
    j.constants = vec![("scan_in".to_owned(), false)];
    j.ignored_outputs = vec!["scan_out".to_owned()];
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    let e = r
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "EQV0360")
        .unwrap_or_else(|| panic!("{:?}", codes(&r)));
    assert!(
        e.message
            .contains("input port `scan_en` is only in the implementation")
    );
    assert!(
        !r.diagnostics
            .iter()
            .any(|d| d.message.contains("`scan_in`"))
    );
}

#[test]
fn an_ignored_scan_out_is_counted() {
    let d = tempfile::tempdir().unwrap();
    let mut j = scan_job(d.path());
    j.constants = vec![("scan_en".to_owned(), false)];
    j.ignored_outputs = vec!["scan_out".to_owned()];
    let r = run_netlist(&j, &runner(d.path(), "accept"), &meter());
    assert_eq!(
        note(&r, "EQV0029"),
        "1 output of impl only is not compared: scan_out"
    );
    assert_eq!(
        note(&r, "EQV0030"),
        "1 input of impl only is free and no compared output depends on it: scan_in"
    );
    // Without the knob the output of impl only is the old error, never skipped silently.
    let d = tempfile::tempdir().unwrap();
    let mut j = scan_job(d.path());
    j.constants = vec![("scan_en".to_owned(), false)];
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(
        r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0323"
            && d.message.contains("output port `scan_out` is in impl only")),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn a_constant_on_a_shared_port_holds_on_both_sides() {
    // `c` is an input of both. The netlist leaves it out of `y`, so the pair is equal at
    // `c` = 0 only. Held at 0 it is equivalent: gold reads the 0 as well (a constant on the
    // netlist side alone would leave gold's `c` free and give `different`).
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", NO_C);
    j.constants = vec![("c".to_owned(), false)];
    let r = run_netlist(&j, &runner(d.path(), "accept"), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.held().constants[0].on, HeldOn::Both);
    // Held at 1 the gold `y` is the complement: different, so the constant acts on gold.
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", NO_C);
    j.constants = vec![("c".to_owned(), true)];
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", codes(&r));
}

#[test]
fn without_the_constant_it_is_different() {
    // The mutation proof of the constant: the same pair as above without `equiv.constants`.
    let d = tempfile::tempdir().unwrap();
    let j = netlist_job(d.path(), "net_comb", NO_C);
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Different, "{:?}", codes(&r));
    assert!(r.verdict.held().is_empty());
    assert!(!codes(&r).contains(&"EQV0028".to_owned()));
}

#[test]
fn the_claim_names_the_constants() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", NO_C);
    j.constants = vec![("c".to_owned(), false)];
    let r = run_netlist(&j, &runner(d.path(), "accept"), &meter());
    assert_eq!(
        note(&r, "EQV0028"),
        "1 input port is held constant in every step: c=0 (both sides)"
    );
    // The summary of the verdict carries them.
    assert!(
        note(&r, "EQV0001").ends_with("; held constant: c=0 (both sides)"),
        "{}",
        note(&r, "EQV0001")
    );
    let v = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    assert!(
        v.contains(r#""held":{"constants":[{"on":"both","port":"c","value":0}]"#),
        "{v}"
    );
    // A run without constants has no `held` key: its bytes are the ones of before.
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", NO_C),
        &no_runner(),
        &meter(),
    );
    let _ = r;
    let v = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    assert!(!v.contains("held"), "{v}");
}

/// The certificates of the runs with held inputs are the files `scan-*.{model,witness}.aig` of
/// `sc-equiv-cert`, which both checkers must accept (`agree.rs` there, real tools). With
/// `SC_UPDATE_FIXTURES=1` the test rewrites them.
#[test]
fn scan_cert_fixtures_are_current() {
    let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
    let fixtures = Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures");
    let scan = |d: &Path| {
        let mut j = scan_job(d);
        j.constants = vec![("scan_en".to_owned(), false)];
        j.ignored_outputs = vec!["scan_out".to_owned()];
        j
    };
    let shared = |d: &Path| {
        let mut j = netlist_job(d, "net_comb", NO_C);
        j.constants = vec![("c".to_owned(), false)];
        j
    };
    let cases: [(&str, Make<'_>); 2] = [("scan-ff", &scan), ("scan-comb", &shared)];
    for (name, make) in cases {
        let d = tempfile::tempdir().unwrap();
        let rn = runner(d.path(), "accept");
        let r = run_netlist(&make(d.path()), &rn, &meter());
        assert_eq!(
            r.verdict.status(),
            RunStatus::Equivalent,
            "{name}: {:?}",
            r.diagnostics
        );
        for kind in ["model", "witness"] {
            let bytes = std::fs::read(d.path().join(format!("equiv/cert/{kind}.aig"))).unwrap();
            let path = fixtures.join(format!("{name}.{kind}.aig"));
            if update {
                std::fs::write(&path, &bytes).unwrap();
            }
            let held = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                held == bytes,
                "{} differs from what the code writes",
                path.display()
            );
        }
    }
}
