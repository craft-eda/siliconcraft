//! The netlist run end to end: recorded gold ASTs (`net_*`), hand-written netlists of Sky130
//! cells (needs `SC_SKY130_HD`, set by `nix develop`).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::fmt::Write as _;
use std::path::Path;

use common::{accepted, checker, netlist_job, no_runner};
use fc_equiv::aig::read_trace;
use fc_equiv::codes::{EQV0005, EQV0007, EQV0008};
use fc_equiv::model::ir::{Edge, Level};
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::run::{
    BlackBoxEntry, NetlistJob, Report, run_netlist, run_netlist_corrupting_traces,
};
use fc_equiv::testing::FakeMeter;
use fc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn meter() -> FakeMeter {
    FakeMeter::open()
}

fn codes(r: &Report) -> Vec<String> {
    r.diagnostics
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn has(r: &Report, code: &craft_api::diag::Code) -> bool {
    r.diagnostics.iter().any(|d| d.code() == code)
}

const COMB: &str = "module net_comb (a, b, c, y, z);
  input a, b, c;
  output y, z;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
  sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(b), .Y(z));
endmodule
";

/// `u0` is an or2 instead of an and2.
fn comb_mutant() -> String {
    COMB.replace("and2_1", "or2_1")
}

const FF: &str = "module net_ff (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni, d_i;
  output q_o;
  wire n;
  sky130_fd_sc_hd__xor2_1 x0 (.A(q_o), .B(d_i), .X(n));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(clk_i), .D(n), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

const GATE: &str = "module net_gate (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gclk), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

/// The library clock gate of [`GATE`] against the RTL gate of `net_gate_rtl` (latch and and).
fn gate_rtl() -> String {
    GATE.replace("module net_gate ", "module net_gate_rtl ")
}

/// `net_qn` with its flop read through the inverted output: the flop stores the complement of
/// the next value and `Q_N` drives `q_o`, so the flop is named after `q_o`, inverted.
const QN: &str = "module net_qn (clk_i, rst_ni, ld_i, d_i, q_o);
  input clk_i, rst_ni, ld_i, d_i;
  output q_o;
  wire nx, dn;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o), .A1(d_i), .S(ld_i), .X(nx));
  sky130_fd_sc_hd__inv_1 i0 (.A(nx), .Y(dn));
  sky130_fd_sc_hd__dfxbp_1 ff (.CLK(clk_i), .D(dn), .Q(), .Q_N(q_o));
endmodule
";

fn clocked(d: &Path, gold: &str, text: &str) -> NetlistJob {
    let mut j = netlist_job(d, gold, text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j
}

/// The count `name` of a run.
fn count(r: &Report, name: &str) -> u64 {
    let found = r.stats.counts.iter().find(|(n, _)| n == name);
    found
        .unwrap_or_else(|| panic!("no count {name}: {:?}", r.stats.counts))
        .1
}

/// The register map of the proof of `text`, which must succeed: each row is a gold bit with its entry
/// and where that comes from.
fn register_map(gold: &str, text: &str) -> Vec<(String, String)> {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&clocked(d.path(), gold, text), &checker(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let t = std::fs::read_to_string(d.path().join("equiv/points.tsv")).unwrap();
    let rows = t.lines().map(|l| l.split('\t').collect::<Vec<_>>());
    rows.filter(|c| c[0] == "register")
        .map(|c| (c[1].to_owned(), c[4].to_owned()))
        .collect()
}

/// The entries `gold` to `flop`, by name.
fn by_name(pairs: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let row = |(g, i)| (format!("gold.{g}"), format!("{i} (name)"));
    pairs.into_iter().map(row).collect()
}

fn assert_equivalent(gold: &str, text: &str, clocked_run: bool) {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
    let j = if clocked_run {
        clocked(d.path(), gold, text)
    } else {
        netlist_job(d.path(), gold, text)
    };
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_ne!(r.verdict.counts().outputs, 0);
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered),
            "{}",
            b.port
        );
    }
    assert!(accepted(d.path()));
    let eq = d.path().join("equiv");
    for f in [
        "verdict.json",
        "cert/step.aig",
        "cert/step.claims",
        "cert/cones.cert",
        "cover/cover.aig",
    ] {
        assert!(eq.join(f).exists(), "{f}");
    }
    let v = std::fs::read_to_string(eq.join("verdict.json")).unwrap();
    assert!(v.contains("netlist"), "the netlist is an input hash: {v}");
}

#[test]
fn equal_comb_netlist_equivalent() {
    assert_equivalent("net_comb", COMB, false);
}

#[test]
fn async_reset_flop_on_dfrtp_equivalent() {
    assert_equivalent("net_ff", FF, true);
}

#[test]
fn clock_gated_register_equivalent() {
    assert_equivalent("net_gate", GATE, true);
}

/// The cell gate is a `ClockGate` node and its instance has no pin left, so gold needs no
/// instance of that name: the enables are compared through the clocked registers.
#[test]
fn library_clock_gate_against_rtl_gate_equivalent() {
    assert_equivalent("net_gate_rtl", &gate_rtl(), true);
}

/// The clock gate of `net_gate_rtl` as a latch cell and an and cell: `dlxtn_1` is transparent
/// while the clock is low, its output is read only by the `and2_1` with the clock.
const LATCH_GATE: &str = "module net_gate_rtl (clk_i, rst_ni, en_i, d_i, q_o);
  input clk_i, rst_ni, en_i, d_i;
  output q_o;
  wire gclk, en_l;
  sky130_fd_sc_hd__dlxtn_1 g0_lat (.D(en_i), .GATE_N(clk_i), .Q(en_l));
  sky130_fd_sc_hd__and2_1 g0_and (.A(en_l), .B(clk_i), .X(gclk));
  sky130_fd_sc_hd__dfrtp_1 q_o_reg (.CLK(gclk), .D(d_i), .RESET_B(rst_ni), .Q(q_o));
endmodule
";

#[test]
fn latch_cell_clock_gate_against_rtl_gate_equivalent() {
    assert_equivalent("net_gate_rtl", LATCH_GATE, true);
}

/// The latch cell holds `d_i` instead of `en_i`: the gated register differs from gold.
#[test]
fn latch_cell_clock_gate_on_the_wrong_enable_is_different() {
    let d = tempfile::tempdir().unwrap();
    let text = LATCH_GATE.replace(".D(en_i)", ".D(d_i)");
    let r = run_netlist(
        &clocked(d.path(), "net_gate_rtl", &text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
}

/// [`LATCH_GATE`] with a latch that `clear` clears.
fn with_clear(clear: &str) -> String {
    let latch = format!("dlrtn_1 g0_lat (.RESET_B({clear}), ");
    LATCH_GATE.replace("dlxtn_1 g0_lat (", &latch)
}

/// A clear that is tied inactive leaves the clock alone in the enable of the latch.
#[test]
fn latch_cell_with_a_tied_clear_is_a_clock_gate() {
    assert_equivalent("net_gate_rtl", &with_clear("1'b1"), true);
}

/// A latch cell outside the clock gate form is refused with `EQV0314`, which names the cell
/// and the instance: its output read as data, and a latch enabled by data instead of the clock.
#[test]
fn latch_cell_not_in_clock_gate_form_is_refused() {
    let read_as_data = LATCH_GATE.replace(".D(d_i), .RESET_B", ".D(en_l), .RESET_B");
    let data_enable = LATCH_GATE.replace(".GATE_N(clk_i)", ".GATE_N(d_i)");
    // A latch with a clear: the model enable is `!GATE_N | !RESET_B`, not the clock, so the gate is
    // refused, not taken as open.
    let with_clear = with_clear("rst_ni");
    for (text, cell) in [
        (read_as_data, "dlxtn_1"),
        (data_enable, "dlxtn_1"),
        (with_clear, "dlrtn_1"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let r = run_netlist(
            &clocked(d.path(), "net_gate_rtl", &text),
            &no_runner(),
            &meter(),
        );
        refused(&r, "EQV0314");
        let m: Vec<&str> = r
            .diagnostics
            .iter()
            .filter(|d| d.code().as_str() == "EQV0314")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(m.len(), 1, "{m:?}");
        assert!(
            m[0].contains(&format!("latch of module `sky130_fd_sc_hd__{cell}`"))
                && m[0].contains("instance `g0_lat`"),
            "{m:?}"
        );
    }
}

/// The gate of the netlist reads `d_i` instead of `en_i`: the register differs from gold.
#[test]
fn library_clock_gate_on_the_wrong_enable_is_different() {
    let d = tempfile::tempdir().unwrap();
    let text = gate_rtl().replace(".GATE(en_i)", ".GATE(d_i)");
    let r = run_netlist(
        &clocked(d.path(), "net_gate_rtl", &text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().internal_errors, 0);
}

#[test]
fn swapped_gate_is_different_with_checked_trace() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &comb_mutant()),
        &rn,
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    assert!(!d.path().join("equiv/cert/checker.log").exists());
    assert_eq!(r.verdict.counts().internal_errors, 0);
    // y = (a & b) ^ c differs from (a | b) ^ c; z agrees.
    let status = |port: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.port == port)
            .unwrap()
            .status
    };
    assert_eq!(status("y"), BitStatus::Different);
    assert_ne!(status("z"), BitStatus::Different);
    let eq = d.path().join("equiv/cex");
    let t = std::fs::read_to_string(eq.join("b0.witness")).unwrap();
    assert!(read_trace(&t).is_ok());
    assert!(eq.join("b0.vcd").exists());
}

#[test]
fn swapped_flop_gate_is_different() {
    // xnor instead of xor in the next-state logic.
    let d = tempfile::tempdir().unwrap();
    let text = FF.replace(
        "xor2_1 x0 (.A(q_o), .B(d_i), .X(n))",
        "xnor2_1 x0 (.A(q_o), .B(d_i), .Y(n))",
    );
    let r = run_netlist(&clocked(d.path(), "net_ff", &text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn unconfirmed_trace_is_eqv0007() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist_corrupting_traces(
        &netlist_job(d.path(), "net_comb", &comb_mutant()),
        &no_runner(),
        &meter(),
        &fc_equiv::model::rules::Rules::exact(),
        common::zero_inputs,
    );
    assert!(has(&r, &EQV0007), "{:?}", codes(&r));
    assert_eq!(r.verdict.status(), RunStatus::InternalError);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Different)
    );
}

#[test]
fn missing_certifaiger_leaves_undecided() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", COMB),
        &no_runner(),
        &meter(),
    );
    assert_ne!(r.verdict.status(), RunStatus::Equivalent);
    assert!(
        r.verdict
            .bits()
            .iter()
            .all(|b| b.status != BitStatus::Proved)
    );
    assert!(has(&r, &EQV0008), "{:?}", codes(&r));
}

fn refused(r: &Report, code: &str) {
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", codes(r));
    assert!(has(r, &EQV0005));
    assert!(
        codes(r).iter().any(|c| c == code),
        "{code} in {:?}",
        codes(r)
    );
    assert_eq!(r.verdict.counts().outputs, 0);
}

#[test]
fn no_liberty_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", COMB);
    j.liberty.clear();
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
    assert!(!d.path().join("equiv/cert/model.aig").exists());
}

#[test]
fn missing_netlist_file_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_comb", COMB);
    j.netlist = d.path().join("nope.v");
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(has(&r, &EQV0005));
}

#[test]
fn syntax_error_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", "module net_comb (a;\nendmodule\n"),
        &no_runner(),
        &meter(),
    );
    refused(&r, "VLG0001");
}

#[test]
fn netlist_without_the_top_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let text = COMB.replace("module net_comb", "module other");
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &text),
        &no_runner(),
        &meter(),
    );
    refused(&r, "EQV0401");
}

#[test]
fn undeclared_net_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let text = COMB.replace(".X(t)", ".X(nowhere)");
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", &text),
        &no_runner(),
        &meter(),
    );
    refused(&r, "EQV0403");
}

#[test]
fn port_missing_in_the_netlist_is_refused() {
    // The gold has the output z; the netlist does not.
    let d = tempfile::tempdir().unwrap();
    let text = "module net_comb (a, b, c, y);
  input a, b, c;
  output y;
  wire t;
  sky130_fd_sc_hd__and2_1 u0 (.A(a), .B(b), .X(t));
  sky130_fd_sc_hd__xor2_1 u1 (.A(t), .B(c), .X(y));
endmodule
";
    let r = run_netlist(
        &netlist_job(d.path(), "net_comb", text),
        &no_runner(),
        &meter(),
    );
    assert_eq!(r.verdict.status(), RunStatus::Refused, "{:?}", codes(&r));
}

#[test]
fn verdict_bytes_equal_at_1_and_16_jobs() {
    let bytes = |jobs: usize| {
        let d = tempfile::tempdir().unwrap();
        let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
        j.budget.jobs = std::num::NonZeroUsize::new(jobs).unwrap();
        let _ = run_netlist(&j, &no_runner(), &meter());
        std::fs::read(d.path().join("equiv/verdict.json")).unwrap()
    };
    assert_eq!(bytes(1), bytes(16));
}

#[test]
fn stats_hold_the_sizes_of_the_step_and_the_claims() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
    let (r, paths) = common::with_phase_log(|live| {
        fc_equiv::run::run_netlist_observed(&clocked(d.path(), "net_ff", FF), &rn, &meter(), live)
    });
    // One register bit on each side, paired by name (`q_o` and the flop on the net `q_o`), and one
    // output: two claims.
    assert_eq!(count(&r, "gold-register-bits"), 1);
    assert_eq!(count(&r, "impl-register-bits"), 1);
    assert_eq!(count(&r, "compared-bits"), 1);
    assert_eq!(count(&r, "map-names-and-record"), 1);
    assert_eq!(count(&r, "points"), 2);
    assert_eq!(count(&r, "points-holds"), 2);
    assert!(count(&r, "ands") > 0 && count(&r, "inputs") >= 2);
    for p in ["read/gold", "read/impl", "read", "cones/map", "cones"] {
        assert!(paths.iter().any(|x| x == p), "{p}: {paths:?}");
    }
    assert!(!r.stats.to_json().contains("\"times\""));
}

#[test]
fn unroll_cap_of_the_netlist_job_reaches_the_mapping() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "loop_cap", "module loop_cap (); endmodule\n");
    j.unroll_cap = 5;
    let r = run_netlist(&j, &no_runner(), &meter());
    assert!(
        r.diagnostics
            .iter()
            .any(|x| x.code().as_str() == "EQV0127" && x.message.contains("cap of 5")),
        "{:?}",
        r.diagnostics
    );
}

/// Each search has a budget of work units of its own, never a share of the time left, so
/// where it stops does not depend on how long the earlier steps took. The statistics are on disk
/// with the same counts (they are written at the end of each phase, so a killed run leaves them).
#[test]
fn the_searches_have_work_budgets_not_time_shares() {
    let d = tempfile::tempdir().unwrap();
    // A mutant, so the replay runs too.
    let mut j = netlist_job(d.path(), "net_comb", &comb_mutant());
    j.budget.time = std::time::Duration::from_secs(100);
    j.budget.bmc_work = 2_000_002;
    let r = run_netlist(&j, &checker(), &meter());
    assert_eq!(count(&r, "budget-cover-bmc-work"), 2_000_002);
    assert_eq!(count(&r, "budget-replay-work"), 2_000_002);
    assert_eq!(count(&r, "budget-replay-conflicts"), 100_000);
    assert!(
        !r.stats
            .counts
            .iter()
            .any(|(n, _)| n.ends_with("-ms") && n.starts_with("budget-")),
        "{:?}",
        r.stats.counts
    );
    let on_disk = std::fs::read_to_string(d.path().join("equiv/stats.json")).unwrap();
    assert!(on_disk.contains("\"hunt-replayed\""), "{on_disk}");
}

/// The work a search uses and the bits it proves do not depend on the job count or on the
/// wall time of the run.
#[test]
fn the_work_counts_do_not_depend_on_jobs_or_wall_time() {
    let run = |jobs: usize, secs: u64| {
        let d = tempfile::tempdir().unwrap();
        let mut j = clocked(d.path(), "net_facts", common::NET_FACTS);
        j.budget.jobs = std::num::NonZeroUsize::new(jobs).unwrap();
        j.budget.time = std::time::Duration::from_secs(secs);
        let r = run_netlist(&j, &checker(), &meter());
        let mut counts = r.stats.counts.clone();
        counts.retain(|(n, _)| !n.ends_with("-ms"));
        (counts, r.verdict.to_canonical_json())
    };
    let (a, verdict_a) = run(1, 100);
    let (b, verdict_b) = run(4, 500);
    assert!(a.iter().any(|(n, v)| n == "prove-work" && *v > 0), "{a:?}");
    assert_eq!(a, b);
    assert_eq!(verdict_a, verdict_b);
}

/// The conflicts of a run are those of its questions.
#[test]
fn the_conflicts_are_counted_for_each_question() {
    let d = tempfile::tempdir().unwrap();
    let j = clocked(d.path(), "net_facts", common::NET_FACTS);
    let counts = run_netlist(&j, &checker(), &meter()).stats.counts;
    let sum = |start: &str, end: &str| -> u64 {
        let of = counts.iter();
        of.filter(|(n, _)| n.starts_with(start) && n.ends_with(end))
            .map(|c| c.1)
            .sum()
    };
    assert!(sum("conflicts-", "-claims") > 0, "{counts:?}");
    assert!(sum("conflicts-", "charged") > 0, "{counts:?}");
    for end in ["-charged", "-not-charged", "-spots", "-spots-at-end"] {
        assert_eq!(sum("conflicts-", end), sum("question-", end), "{end}");
    }
}

/// Rule "paired start" with an inverted pair: the netlist flop of `q_o` is read through `Q_N`,
/// so the gold register starts at the complement of the flop start and the run proves.
#[test]
fn inverted_flop_pair_proves() {
    assert_equivalent("net_qn", QN, true);
    let want = by_name([("q_o".to_owned(), "!impl.q_o".to_owned())]);
    assert_eq!(register_map("net_qn", QN), want);
}

/// `net_struct` as synthesis writes it: the flops of the packed struct register `s_q` are named
/// by vector bit, `s_q_reg[2]` to `s_q_reg[0]`.
const STRUCT: &str = "module net_struct (clk_i, rst_ni, ld_i, d_i, q_o);
  input clk_i, rst_ni, ld_i;
  input [2:0] d_i;
  output [2:0] q_o;
  wire [2:0] n;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(ld_i), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(ld_i), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(q_o[2]), .A1(d_i[2]), .S(ld_i), .X(n[2]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\s_q_reg[2]  (.CLK(clk_i), .D(n[2]), .Q(q_o[2]));
endmodule
";

/// Rule "paired start" for a register of a packed struct type (reduced from `dcsr_q` of
/// cv32e40p): gold names its bits by member, the netlist its flops by vector bit, and the pair
/// by vector bit gives each gold bit the start of its flop.
#[test]
fn struct_register_pairs_by_vector_bit_and_proves() {
    assert_equivalent("net_struct", STRUCT, true);
    let map = register_map("net_struct", STRUCT);
    let flops: Vec<&str> = map.iter().map(|r| r.1.as_str()).collect();
    let want = [0, 1, 2].map(|k| format!("impl.s_q_reg[{k}] (name)"));
    assert_eq!(flops, want, "{map:?}");
}

/// `net_iface_top` as synthesis writes it: the members of the interface port `s` are the ports
/// `\\s.req ` and `\\s.rsp `, one identifier each, where gold has the port and the member.
const IFACE: &str = "module net_iface_top (clk_i, \\s.req , \\s.rsp );
  input clk_i;
  input [1:0] \\s.req ;
  output [1:0] \\s.rsp ;
  wire [1:0] n;
  sky130_fd_sc_hd__inv_1 i0 (.A(\\s.req [0]), .Y(n[0]));
  sky130_fd_sc_hd__inv_1 i1 (.A(\\s.req [1]), .Y(n[1]));
  sky130_fd_sc_hd__dfxtp_1 \\s.rsp_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(\\s.rsp [0]));
  sky130_fd_sc_hd__dfxtp_1 \\s.rsp_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(\\s.rsp [1]));
endmodule
";

#[test]
fn an_interface_port_on_the_top_pairs_with_the_escaped_names_of_a_netlist() {
    let d = tempfile::tempdir().unwrap();
    let mut j = netlist_job(d.path(), "net_iface_top", IFACE);
    j.clock = clocked(d.path(), "net_iface_top", IFACE).clock;
    let r = run_netlist(&j, &checker(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    assert_eq!(r.verdict.counts().outputs, 2);
}

/// `net_pipe` as synthesis writes it: the registers are element 1 of two packed arrays `[0:1]`
/// (element 0 is combinational), so the flops are named by vector bit, `res_q_reg[1:0]` and
/// `op_q_reg[1:0]`; gold names the bits `res_q[1][1]` and `op_q[1][1]`.
const PIPE: &str = "module net_pipe (clk_i, rst_ni, ld_i, d_i, e_i, q_o, r_o);
  input clk_i, rst_ni, ld_i;
  input [1:0] d_i, e_i;
  output [1:0] q_o, r_o;
  wire [1:0] n, m;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(ld_i), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(ld_i), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(r_o[0]), .A1(e_i[0]), .S(ld_i), .X(m[0]));
  sky130_fd_sc_hd__mux2_1 m3 (.A0(r_o[1]), .A1(e_i[1]), .S(ld_i), .X(m[1]));
  sky130_fd_sc_hd__dfxtp_1 \\res_q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\res_q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\op_q_reg[0]  (.CLK(clk_i), .D(m[0]), .Q(r_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\op_q_reg[1]  (.CLK(clk_i), .D(m[1]), .Q(r_o[1]));
endmodule
";

/// A register that is one element of a packed array with an ascending outer range (the pipeline
/// registers of `FPnew`, a logic vector and an enum) pairs with its flops by vector bit.
#[test]
fn an_element_of_a_packed_array_register_pairs_with_its_flops() {
    let mut map = register_map("net_pipe", PIPE);
    map.sort();
    let row = |r, k| {
        let gold = format!("{r}[1][{k}]");
        (gold, format!("impl.{r}_reg[{k}]"))
    };
    let want = [("op_q", 0), ("op_q", 1), ("res_q", 0), ("res_q", 1)];
    assert_eq!(map, by_name(want.map(|(r, k)| row(r, k))));
}

/// `net_pipe_hi` as synthesis writes it: the flops are named by vector bit, `q_reg[11]` to
/// `q_reg[0]`. The reset writes element 2 (`q[2][3:0]`, vector bits 11 to 8); elements 1 and 0
/// hold while it is active.
const PIPE_HI: &str = "module net_pipe_hi (clk_i, rst_ni, d_i, q_o);
  input clk_i, rst_ni;
  input [11:0] d_i;
  output [11:0] q_o;
  wire [7:0] n;
  sky130_fd_sc_hd__mux2_1 m0 (.A0(q_o[0]), .A1(d_i[0]), .S(rst_ni), .X(n[0]));
  sky130_fd_sc_hd__mux2_1 m1 (.A0(q_o[1]), .A1(d_i[1]), .S(rst_ni), .X(n[1]));
  sky130_fd_sc_hd__mux2_1 m2 (.A0(q_o[2]), .A1(d_i[2]), .S(rst_ni), .X(n[2]));
  sky130_fd_sc_hd__mux2_1 m3 (.A0(q_o[3]), .A1(d_i[3]), .S(rst_ni), .X(n[3]));
  sky130_fd_sc_hd__mux2_1 m4 (.A0(q_o[4]), .A1(d_i[4]), .S(rst_ni), .X(n[4]));
  sky130_fd_sc_hd__mux2_1 m5 (.A0(q_o[5]), .A1(d_i[5]), .S(rst_ni), .X(n[5]));
  sky130_fd_sc_hd__mux2_1 m6 (.A0(q_o[6]), .A1(d_i[6]), .S(rst_ni), .X(n[6]));
  sky130_fd_sc_hd__mux2_1 m7 (.A0(q_o[7]), .A1(d_i[7]), .S(rst_ni), .X(n[7]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[0]  (.CLK(clk_i), .D(n[0]), .Q(q_o[0]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[1]  (.CLK(clk_i), .D(n[1]), .Q(q_o[1]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[2]  (.CLK(clk_i), .D(n[2]), .Q(q_o[2]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[3]  (.CLK(clk_i), .D(n[3]), .Q(q_o[3]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[4]  (.CLK(clk_i), .D(n[4]), .Q(q_o[4]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[5]  (.CLK(clk_i), .D(n[5]), .Q(q_o[5]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[6]  (.CLK(clk_i), .D(n[6]), .Q(q_o[6]));
  sky130_fd_sc_hd__dfxtp_1 \\q_reg[7]  (.CLK(clk_i), .D(n[7]), .Q(q_o[7]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[8]  (.CLK(clk_i), .D(d_i[8]), .RESET_B(rst_ni), .Q(q_o[8]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[9]  (.CLK(clk_i), .D(d_i[9]), .RESET_B(rst_ni), .Q(q_o[9]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[10]  (.CLK(clk_i), .D(d_i[10]), .RESET_B(rst_ni), .Q(q_o[10]));
  sky130_fd_sc_hd__dfrtp_1 \\q_reg[11]  (.CLK(clk_i), .D(d_i[11]), .RESET_B(rst_ni), .Q(q_o[11]));
endmodule
";

/// A register that is a higher element of a packed array pairs with the flop of each bit by its
/// vector bit, not by the index inside its element: `q[2][3]` is `q_reg[11]`, never `q_reg[3]`,
/// and the registers of elements 1 and 0 pair by their own vector bits. Every bit pairs and the
/// run is proved.
#[test]
fn a_higher_element_register_pairs_with_the_flops_of_its_own_vector_bits() {
    assert_equivalent("net_pipe_hi", PIPE_HI, true);
    let mut map = register_map("net_pipe_hi", PIPE_HI);
    map.sort();
    let bits = (0..3).flat_map(|e| (0..4).map(move |k| (e, k)));
    let want = bits.map(|(e, k)| (format!("q[{e}][{k}]"), format!("impl.q_reg[{}]", 4 * e + k)));
    assert_eq!(map, by_name(want));
}

/// A library of one cell without a function: a black box whose output both sides share.
const BBOX_LIB: &str = "library (bbox) {
  cell (BBOX) {
    pin (A) { direction : input; }
    pin (Y) { direction : output; }
  }
}
";

/// The impl of `net_bbox` that feeds the black box with `!a`: its output bit `y` still agrees
/// (both sides read the shared cell output), but the cell input bad does not hold.
const BBOX_WRONG_INPUT: &str = "module net_bbox (a, b, y, z);
  input a, b;
  output y, z;
  wire na;
  sky130_fd_sc_hd__inv_1 i0 (.A(a), .Y(na));
  BBOX u (.A(na), .Y(y));
  sky130_fd_sc_hd__inv_1 i1 (.A(b), .Y(z));
endmodule
";

/// The shared output of a cell is sound only while the cell reads the same values on both sides: `y`,
/// which reads it, is not proved, and `z`, which does not, is.
#[test]
fn an_open_cell_input_takes_the_outputs_that_read_the_cell() {
    let d = tempfile::tempdir().unwrap();
    let lib = d.path().join("bbox.lib");
    std::fs::write(&lib, BBOX_LIB).unwrap();
    let mut j = netlist_job(d.path(), "net_bbox", BBOX_WRONG_INPUT);
    j.liberty.push(lib);
    let r = run_netlist(&j, &checker(), &meter());
    let bits: Vec<(&str, BitStatus)> = r
        .verdict
        .bits()
        .iter()
        .map(|b| (b.bit.as_str(), b.status))
        .collect();
    assert_eq!(
        bits,
        [
            ("y", BitStatus::Undecided),
            ("z", BitStatus::Proved),
            ("inst:u.A", BitStatus::Different),
        ],
        "{:?}",
        r.diagnostics
    );
}

/// Memory views: cells without a function, with buses as the generated views have them.
const MEM_LIB: &str = "library (mem) {
  type (byte) { base_type : array; data_type : bit; bit_width : 8; bit_from : 7; bit_to : 0; }
  type (nibble) { base_type : array; data_type : bit; bit_width : 4; bit_from : 3; bit_to : 0; }
  cell (MEM8) {
    pin (clk) { direction : input; clock : true; }
    pin (en) { direction : input; }
    bus (d) { bus_type : byte; direction : input; }
    bus (q) { bus_type : byte; direction : output;
      pin (q[7:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }
  }
  cell (MEM4) {
    pin (clk) { direction : input; clock : true; }
    pin (en) { direction : input; }
    bus (d) { bus_type : nibble; direction : input; }
    bus (q) { bus_type : nibble; direction : output;
      pin (q[3:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }
  }
}
";

/// The netlist of `net_bbmem`, the memories as `elaborate` writes them.
const BBMEM: &str = "module net_bbmem (clk_i, en_i, d_i, q_o, w_o);
  input clk_i, en_i;
  input [7:0] d_i;
  output [7:0] q_o;
  output [3:0] w_o;
  MEM8 wide (.clk(clk_i), .en(en_i), .d(d_i), .q(q_o));
  MEM4 narrow (.clk(clk_i), .en(en_i), .d(d_i[3:0]), .q(w_o));
endmodule
";

/// The job of `net_bbmem` with the entries of the memories.
fn bbmem_job(d: &Path, text: &str) -> NetlistJob {
    let lib = d.join("mem.lib");
    std::fs::write(&lib, MEM_LIB).unwrap();
    let mut j = netlist_job(d, "net_bbmem", text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.liberty.push(lib);
    let entry = |n: &str, cell: &str| BlackBoxEntry {
        module: "net_bbmem_ram".to_owned(),
        parameters: vec![("N".to_owned(), n.to_owned())],
        ignore: vec!["Sim".to_owned()],
        cell: cell.to_owned(),
    };
    j.black_boxes = vec![entry("32'd8", "MEM8"), entry("32'd4", "MEM4")];
    j
}

#[test]
fn a_black_box_is_proved_cell_by_cell() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
    let r = run_netlist(&bbmem_job(d.path(), BBMEM), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // The bits of the outputs and every input bit of each cell are properties; the clock pins
    // are not.
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    for want in [
        "q_o[7]",
        "w_o[0]",
        "inst:wide.d[7]",
        "inst:wide.en",
        "inst:narrow.d[0]",
    ] {
        assert!(bits.contains(&want), "{want} in {bits:?}");
    }
    assert!(!bits.iter().any(|b| b.contains(".clk")), "{bits:?}");
}

/// A netlist of the memories with every bit of a bus pin bound on its own, under its escaped
/// name (a form the loader accepts; `io.write_verilog` writes a bus pin as one connection).
fn bbmem_by_bits(swap: bool) -> String {
    let mut text = String::from(
        "module net_bbmem (clk_i, en_i, d_i, q_o, w_o);
  input clk_i, en_i;
  input [7:0] d_i;
  output [7:0] q_o;
  output [3:0] w_o;
  MEM8 wide (.clk(clk_i), .en(en_i),",
    );
    for k in 0..8 {
        let src = if swap && k < 2 { 1 - k } else { k };
        let _ = write!(text, " .\\d[{k}] (d_i[{src}]), .\\q[{k}] (q_o[{k}]),");
    }
    text.pop();
    text += ");\n  MEM4 narrow (.clk(clk_i), .en(en_i), .d(d_i[3:0]), .q(w_o));\nendmodule\n";
    text
}

#[test]
fn bits_of_a_bus_pin_bound_one_by_one_are_the_bus() {
    let d = tempfile::tempdir().unwrap();
    let rn = checker();
    let r = run_netlist(&bbmem_job(d.path(), &bbmem_by_bits(false)), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // Bit 1 of the pin is bit 1 of the bus: two bits swapped are a difference.
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(
        &bbmem_job(d.path(), &bbmem_by_bits(true)),
        &no_runner(),
        &meter(),
    );
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let diff: Vec<&str> = r
        .verdict
        .bits()
        .iter()
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.as_str())
        .collect();
    assert_eq!(diff, ["inst:wide.d[0]", "inst:wide.d[1]"]);
}

/// The first diagnostic of `code` of a refused run of the memories, for the netlist `text`.
fn bbmem_refusal(text: &str, code: &str) -> String {
    bbmem_refusal_job(&|d: &Path| bbmem_job(d, text), code)
}

/// [`bbmem_refusal`] for the job that `job` builds in a fresh directory.
fn bbmem_refusal_job(job: &dyn Fn(&Path) -> NetlistJob, code: &str) -> String {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&job(d.path()), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    r.diagnostics
        .iter()
        .find(|d| d.code().as_str() == code)
        .unwrap_or_else(|| panic!("{code} in {:?}", r.diagnostics))
        .message
        .clone()
}

/// The bits that the run of the memories on `text` finds different.
fn bbmem_differences(text: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbmem_job(d.path(), text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    r.verdict
        .bits()
        .iter()
        .filter(|b| b.status == BitStatus::Different)
        .map(|b| b.bit.clone())
        .collect()
}

#[test]
fn an_input_bit_left_out_of_a_bus_pin_is_undriven() {
    // A netlist may leave an unconnected bit out; the bus keeps its width.
    let text = bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", "");
    assert_eq!(bbmem_differences(&text), ["inst:wide.d[3]"]);
}

#[test]
fn an_output_bit_left_out_of_a_bus_pin_drives_nothing() {
    let text = bbmem_by_bits(false).replace(" .\\q[5] (q_o[5]),", "");
    // The bit and its known-value companion.
    assert_eq!(bbmem_differences(&text), ["q_o[5].en", "q_o[5]"]);
}

/// `BBMEM` with the bit 5 of the output bus `q` of `wide` open the way `io.write_verilog`
/// writes it: a wire of its own in the concatenation of the bus pin.
fn bbmem_open_output(bit: &str, decl: &str) -> String {
    BBMEM
        .replace("  MEM8 wide", &format!("{decl}  MEM8 wide"))
        .replace(".q(q_o)", &format!(".q({{q_o[7:6], {bit}, q_o[4:0]}})"))
}

#[test]
fn an_open_output_bit_written_as_its_own_wire_drives_nothing() {
    let text = bbmem_open_output("sc_open_0", "  wire sc_open_0;\n");
    // The bit and its known-value companion, as for a bit left out of the pins.
    assert_eq!(bbmem_differences(&text), ["q_o[5].en", "q_o[5]"]);
}

#[test]
fn an_open_output_bit_written_as_z_is_eqv0411() {
    let text = bbmem_open_output("1'bz", "");
    let msg = bbmem_refusal(&text, "EQV0411");
    assert!(
        msg.contains("an output pin is connected to a constant"),
        "{msg}"
    );
}

#[test]
fn an_open_input_bit_written_as_z_is_eqv0311() {
    // The writer never writes it: an open input bit is a wire of its own as well.
    let text = BBMEM.replace(".d(d_i)", ".d({d_i[7:4], 1'bz, d_i[2:0]})");
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    assert!(
        r.diagnostics
            .iter()
            .any(|d| d.code().as_str() == "EQV0311" && d.message.contains("may be z")),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn an_open_input_bit_written_as_its_own_wire_is_undriven() {
    let text = BBMEM
        .replace("  MEM8 wide", "  wire sc_open_0;\n  MEM8 wide")
        .replace(".d(d_i)", ".d({d_i[7:4], sc_open_0, d_i[2:0]})");
    assert_eq!(bbmem_differences(&text), ["inst:wide.d[3]"]);
}

#[test]
fn a_bus_bit_past_the_bus_is_eqv0414() {
    let text =
        bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", " .\\d[3] (d_i[3]), .\\d[8] (en_i),");
    let msg = bbmem_refusal(&text, "EQV0414");
    assert!(
        msg.contains(
            "instance `wide` of `MEM8`, pin `d`: the bit 8 is bound, but the bus has 8 bits"
        ),
        "{msg}"
    );
}

#[test]
fn a_bus_bit_bound_twice_is_eqv0409() {
    let text =
        bbmem_by_bits(false).replace(" .\\d[3] (d_i[3]),", " .\\d[3] (d_i[3]), .\\d[3] (d_i[2]),");
    let msg = bbmem_refusal(&text, "EQV0409");
    assert!(msg.contains("pin `d`: the bit 3 is bound twice"), "{msg}");
}

#[test]
fn a_bus_pin_bound_whole_and_by_bits_is_eqv0409() {
    let text = BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i), .\\d[0] (en_i), .q(q_o)");
    let msg = bbmem_refusal(&text, "EQV0409");
    assert!(
        msg.contains("pin `d`: the pin is bound whole and by bits"),
        "{msg}"
    );
}

#[test]
fn a_bus_pin_of_another_width_is_eqv0413() {
    let msg = bbmem_refusal(
        &BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i[6:0]), .q(q_o)"),
        "EQV0413",
    );
    assert!(
        msg.contains("instance `wide` of `MEM8`, pin `d`: the pin has 8 bits and the connection 7"),
        "{msg}"
    );
    let msg = bbmem_refusal(
        &BBMEM.replace(".d(d_i), .q(q_o)", ".d(d_i), .q(q_o[6:0])"),
        "EQV0413",
    );
    assert!(
        msg.contains("pin `q`: the pin has 8 bits and the connection 7"),
        "{msg}"
    );
    // A scalar pin has one bit.
    let msg = bbmem_refusal(
        &BBMEM.replace(
            "wide (.clk(clk_i), .en(en_i)",
            "wide (.clk(clk_i), .en(d_i[1:0])",
        ),
        "EQV0413",
    );
    assert!(
        msg.contains("pin `en`: the pin has 1 bits and the connection 2"),
        "{msg}"
    );
}

#[test]
fn a_bus_that_runs_up_is_eqv0347() {
    let job = |d: &Path| {
        let j = bbmem_job(d, BBMEM);
        let up = MEM_LIB.replace("bit_from : 7; bit_to : 0;", "bit_from : 0; bit_to : 7;");
        std::fs::write(&j.liberty[j.liberty.len() - 1], up).unwrap();
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0347");
    assert!(
        msg.contains("the bus of the cell does not run down to bit 0"),
        "{msg}"
    );
}

#[test]
fn an_open_clock_pin_is_eqv0345() {
    let text = BBMEM.replace("wide (.clk(clk_i), .en(en_i)", "wide (.en(en_i)");
    let msg = bbmem_refusal(&text, "EQV0345");
    assert!(
        msg.contains("the clock pin `clk` of library cell instance `wide` is not bound"),
        "{msg}"
    );
}

#[test]
fn a_clock_pin_without_a_clock_is_eqv0346() {
    let job = |d: &Path| {
        let mut j = bbmem_job(d, BBMEM);
        j.clock = ClockSpec::None;
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0346");
    assert!(msg.contains("`clk`"), "{msg}");
}

#[test]
fn the_gold_connection_of_another_width_is_eqv0196() {
    // The memory of 4 bits made the cell of 8 bits.
    let job = |d: &Path| {
        let mut j = bbmem_job(d, BBMEM);
        j.black_boxes[1].cell = "MEM8".to_owned();
        j
    };
    let msg = bbmem_refusal_job(&job, "EQV0196");
    assert!(
        msg.contains(
            "instance `narrow` of `MEM8`, pin `d`: the pin has 8 bits and the connection 4"
        ),
        "{msg}"
    );
}

#[test]
fn a_black_box_with_another_input_is_a_difference() {
    let d = tempfile::tempdir().unwrap();
    let text = BBMEM.replace(".d(d_i[3:0]), .q(w_o)", ".d(d_i[7:4]), .q(w_o)");
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let status = |bit: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.bit == bit)
            .unwrap_or_else(|| panic!("{bit}"))
            .status
    };
    assert_eq!(status("inst:narrow.d[0]"), BitStatus::Different);
    assert_ne!(status("inst:wide.d[0]"), BitStatus::Different);
}

/// The netlist of `net_bbgate`: a memory on a gated clock whose enable comes from a register.
const BBGATE: &str = "module net_bbgate (clk_i, on_i, en_i, d_i, q_o);
  input clk_i, on_i, en_i;
  input [3:0] d_i;
  output [3:0] q_o;
  wire on, go, gclk, c0, c1, c2;
  sky130_fd_sc_hd__dfxtp_1 on_q_reg (.CLK(clk_i), .D(on_i), .Q(on));
  sky130_fd_sc_hd__or2_1 g0 (.A(on), .B(en_i), .X(go));
  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(go), .GCLK(gclk));
  sky130_fd_sc_hd__clkinv_1 i0 (.A(gclk), .Y(c0));
  sky130_fd_sc_hd__clkbuf_1 i1 (.A(c0), .X(c1));
  sky130_fd_sc_hd__clkinv_1 i2 (.A(c1), .Y(c2));
  MEM4 mem (.clk(c2), .en(en_i), .d(d_i), .q(q_o));
endmodule
";

fn bbgate_job(d: &Path, text: &str) -> NetlistJob {
    let lib = d.join("mem.lib");
    std::fs::write(&lib, MEM_LIB).unwrap();
    let mut j = netlist_job(d, "net_bbgate", text);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.liberty.push(lib);
    j.black_boxes = vec![BlackBoxEntry {
        module: "net_bbgate_ram".to_owned(),
        parameters: vec![],
        ignore: vec![],
        cell: "MEM4".to_owned(),
    }];
    j
}

/// The enable of the clock of a memory is a compared bit with the name of the pin, and the outputs of the
/// memory rest on it.
#[test]
fn a_memory_on_a_gated_clock_is_proved_with_its_enable() {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbgate_job(d.path(), BBGATE), &checker(), &meter());
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    assert!(bits.contains(&"inst:mem.clk"), "{bits:?}");
}

/// A gate with another enable, and no gate at all: a run shows the edge that one side has alone.
#[test]
fn a_memory_with_another_clock_enable_is_different() {
    let other = BBGATE.replace(".GATE(go)", ".GATE(on)");
    let none = BBGATE.replace(".A(gclk)", ".A(clk_i)");
    for text in [other, none] {
        let d = tempfile::tempdir().unwrap();
        let r = run_netlist(&bbgate_job(d.path(), &text), &no_runner(), &meter());
        let status = r.verdict.status();
        assert_eq!(status, RunStatus::Different, "{:?}", r.diagnostics);
        let of = |bit: &str| {
            r.verdict
                .bits()
                .iter()
                .find(|b| b.bit == bit)
                .unwrap()
                .status
        };
        assert_eq!(of("inst:mem.clk"), BitStatus::Different);
        assert_ne!(of("q_o[0]"), BitStatus::Proved);
    }
}

/// One inverter too many.
#[test]
fn a_memory_on_the_inverse_of_its_clock_is_eqv0366() {
    let text = BBGATE.replace(".clk(c2)", ".clk(c1)");
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&bbgate_job(d.path(), &text), &no_runner(), &meter());
    assert_eq!(r.verdict.status(), RunStatus::Refused);
    let d = { r.diagnostics.iter() }.find(|d| d.code().as_str() == "EQV0366");
    let d = d.unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    assert_eq!(
        d.message,
        "the clock pin `clk` of the cell instance `mem` is on `clk_i` behind a gate that opens when it \
         rises in gold and on the inverse of `clk_i` behind a gate that opens when it rises in impl"
    );
}

/// The error of a netlist whose first memory cell has its clock pin on another net.
fn clock_pin_refusal(wide_clock: &str) -> (String, String) {
    let d = tempfile::tempdir().unwrap();
    let text = BBMEM.replace("wide (.clk(clk_i)", &format!("wide (.clk({wide_clock})"));
    let r = run_netlist(&bbmem_job(d.path(), &text), &no_runner(), &meter());
    let status = r.verdict.status();
    assert_eq!(status, RunStatus::Refused, "{:?}", r.diagnostics);
    let is = |c: &str| matches!(c, "EQV0316" | "EQV0317" | "EQV0344");
    let d = r.diagnostics.iter().find(|d| is(d.code().as_str()));
    let d = d.unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    (d.code().as_str().to_owned(), d.message.clone())
}

#[test]
fn a_clock_pin_off_the_clock_is_eqv0344() {
    let (code, msg) = clock_pin_refusal("en_i");
    assert_eq!(code, "EQV0344");
    assert!(
        msg.contains(
            "clock pin `clk` of library cell instance `wide` is not on a clock of the run"
        ),
        "{msg}"
    );
}

#[test]
fn a_black_box_without_its_entries_is_a_module_without_a_body() {
    let d = tempfile::tempdir().unwrap();
    let mut j = bbmem_job(d.path(), BBMEM);
    j.black_boxes.clear();
    let r = run_netlist(&j, &no_runner(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code().as_str() == "EQV0184")
        .unwrap_or_else(|| panic!("{:?}", r.diagnostics));
    assert!(d.message.contains("`net_bbmem_ram`"), "{}", d.message);
}

/// The netlist of `net_bbloop`: `mem` reads its own output, `arr` is the instance array.
const BBLOOP: &str = "module net_bbloop (clk_i, d_i, q_o, r_o);
  input clk_i;
  input [7:0] d_i;
  output [3:0] q_o;
  output [7:0] r_o;
  MEM4 mem (.clk(clk_i), .d(q_o), .q(q_o));
  MEM4 \\arr[1]  (.clk(clk_i), .d(d_i[7:4]), .q(r_o[7:4]));
  MEM4 \\arr[0]  (.clk(clk_i), .d(d_i[3:0]), .q(r_o[3:0]));
endmodule
";

/// The run of `net_bbloop` with `lib` as the Liberty file of the memories.
fn bbloop_run(lib: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("mem.lib");
    std::fs::write(&path, lib).unwrap();
    let mut j = netlist_job(d.path(), "net_bbloop", BBLOOP);
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.liberty.push(path);
    j.black_boxes = vec![BlackBoxEntry {
        module: "net_bbloop_ram".to_owned(),
        parameters: vec![("N".to_owned(), "32'd4".to_owned())],
        ignore: Vec::new(),
        cell: "MEM4".to_owned(),
    }];
    let rn = checker();
    run_netlist(&j, &rn, &meter())
}

#[test]
fn a_loop_through_a_registered_memory_output_is_no_loop() {
    let r = bbloop_run(MEM_LIB);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // The elements of the instance array are cells of their own on both sides.
    let bits: Vec<&str> = r.verdict.bits().iter().map(|b| b.bit.as_str()).collect();
    assert!(
        bits.iter().any(|b| b.starts_with("inst:arr[1].d")),
        "{bits:?}"
    );
}

#[test]
fn a_loop_through_a_memory_bit_without_an_edge_is_eqv0303() {
    // `q[0]` has no timing group: it may follow `d` in the same step.
    let lib = MEM_LIB.replace(
        "pin (q[3:0]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } } }",
        "pin (q[3:1]) { timing () { related_pin : \"clk\"; timing_type : rising_edge; } }\n      pin (q[0]) { } }",
    );
    assert_ne!(lib, MEM_LIB);
    let r = bbloop_run(&lib);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Refused,
        "{:?}",
        r.diagnostics
    );
    assert!(
        r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0303"),
        "{:?}",
        r.diagnostics
    );
}

#[test]
fn one_type_name_in_two_files_keeps_the_width_of_each_file() {
    // Each memory in its own file, both buses of a type named `w`: 8 bits in one, 4 in the other.
    let one = |cell: &str, n: u32| {
        format!(
            "library ({cell}) {{
  type (w) {{ base_type : array; data_type : bit; bit_width : {n}; bit_from : {}; bit_to : 0; }}
  cell ({cell}) {{
    pin (clk) {{ direction : input; clock : true; }}
    pin (en) {{ direction : input; }}
    bus (d) {{ bus_type : w; direction : input; }}
    bus (q) {{ bus_type : w; direction : output;
      pin (q[{}:0]) {{ timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }} }}
  }}
}}
",
            n - 1,
            n - 1
        )
    };
    let d = tempfile::tempdir().unwrap();
    let mut j = bbmem_job(d.path(), BBMEM);
    j.liberty.pop();
    for (cell, n) in [("MEM8", 8), ("MEM4", 4)] {
        let path = d.path().join(format!("{cell}.lib"));
        std::fs::write(&path, one(cell, n)).unwrap();
        j.liberty.push(path);
    }
    let rn = checker();
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
}

/// Cells with two outputs as the mapper writes them: a full adder, a half adder whose carry is
/// open and a full adder whose sum is open.
const ADDERS: &str = "module net_adders (a, b, c, d, s, co, hs, co2);
  input a, b, c, d;
  output s, co, hs, co2;
  sky130_fd_sc_hd__fa_1 g0 (.A(a), .B(b), .CIN(c), .COUT(co), .SUM(s));
  sky130_fd_sc_hd__ha_1 g1 (.A(c), .B(d), .COUT(), .SUM(hs));
  sky130_fd_sc_hd__fa_1 g2 (.A(a), .B(b), .CIN(d), .COUT(co2), .SUM());
endmodule
";

#[test]
fn cells_with_two_outputs_and_an_open_output_are_equivalent() {
    assert_equivalent("net_adders", ADDERS, false);
}

#[test]
fn a_full_adder_with_its_outputs_exchanged_is_different() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let text = ADDERS.replace(".COUT(co), .SUM(s)", ".COUT(s), .SUM(co)");
    let r = run_netlist(&netlist_job(d.path(), "net_adders", &text), &rn, &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let status = |port: &str| {
        r.verdict
            .bits()
            .iter()
            .find(|b| b.port == port)
            .unwrap()
            .status
    };
    assert_eq!(status("s"), BitStatus::Different);
    assert_eq!(status("co"), BitStatus::Different);
    assert_ne!(status("hs"), BitStatus::Different);
    assert_ne!(status("co2"), BitStatus::Different);
}
