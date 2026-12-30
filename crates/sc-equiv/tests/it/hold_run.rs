//! Sign-off of "a register that only holds its reset value is replaced by its constant": the
//! recorded gold RTL `hold_*` (`sc-equiv-rtl/tests/rtl`) against the hand-written Sky130 netlists
//! `tests/hold/*.v`, where the register and its dead logic are gone. The proofs with the real tools
//! are `hold_real` of `sc-app`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use crate::common::{accepted, checker, netlist_job, no_runner};
use sc_equiv::model::ir::{Edge, Level};
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::{NetlistJob, Report, run_netlist};
use sc_equiv::testing::FakeMeter;
use sc_equiv::verdict::{BitStatus, CoverStatus, RunStatus};

fn netlist(name: &str) -> String {
    let p = Path::new(crate::manifest_dir())
        .join("tests/hold")
        .join(format!("{name}.v"));
    std::fs::read_to_string(p).unwrap()
}

fn job(d: &Path, gold: &str, steps: u32) -> NetlistJob {
    let mut j = netlist_job(d, gold, &netlist(gold));
    j.clock = ClockSpec::One {
        port: "clk_i".to_owned(),
        edge: Edge::Pos,
    };
    j.resets = vec![("rst_ni".to_owned(), Level::Low)];
    j.reset_steps = steps;
    j
}

fn meter() -> FakeMeter {
    FakeMeter::open()
}

/// The run of `gold`, which must be proved: every bit has an accepted certificate and a run that
/// defines it.
fn proved(gold: &str, steps: u32) {
    let d = tempfile::tempdir().unwrap();
    let r = run_netlist(&job(d.path(), gold, steps), &checker(), &meter());
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{gold}: {:?}",
        r.diagnostics
    );
    for b in r.verdict.bits() {
        assert_eq!(
            (b.status, b.cover),
            (BitStatus::Proved, CoverStatus::Covered),
            "{gold} {}",
            b.port
        );
    }
    assert!(accepted(d.path()), "{gold}");
}

#[test]
fn async_hold_only_register_is_proved_constant() {
    proved("hold_async", 1);
}

#[test]
fn sync_hold_only_register_with_reset_cone_is_proved_constant() {
    proved("hold_sync", 1);
}

#[test]
fn and_with_reset_zero_is_proved_constant() {
    proved("hold_and", 1);
}

#[test]
fn constant_zero_enable_is_proved_constant() {
    proved("hold_en0", 1);
}

#[test]
fn constant_d_equal_to_the_reset_value_is_proved_constant() {
    proved("hold_constd", 1);
}

#[test]
fn loop_across_a_module_boundary_is_proved_constant() {
    proved("hold_loop", 1);
}

// A register without an initial value that no reset step sets. The claim is "for every start of the
// implementation some gold start matches" (rule "paired start"), and the constant matches the gold
// start 0.

#[test]
fn hold_only_register_without_reset_starts_at_the_constant() {
    proved("hold_noreset", 1);
}

#[test]
fn async_case_without_reset_steps_starts_at_the_constant() {
    proved("hold_async", 0);
}

#[test]
fn register_with_a_reset_from_internal_logic_starts_at_the_constant() {
    proved("hold_intrst", 1);
}

#[test]
fn sync_reset_hold_register_feeding_an_unreset_register_starts_at_the_constant() {
    proved("hold_syncfeed", 1);
}

/// The constant 1 in place of the 0 that the register holds after its reset: the output is `a_i`
/// where gold is 0, or the other way round.
#[test]
fn the_other_constant_is_different() {
    let tie = "sky130_fd_sc_hd__conb_1 t0 (.LO(";
    let buf = "sky130_fd_sc_hd__buf_1 b0 (.A(a_i), .X(y_o));";
    for gold in [
        "hold_async",
        "hold_sync",
        "hold_intrst",
        "hold_syncfeed",
        "hold_and",
        "hold_en0",
        "hold_constd",
        "hold_loop",
    ] {
        let d = tempfile::tempdir().unwrap();
        let j = job(d.path(), gold, 1);
        let text = netlist(gold);
        let wrong = match gold {
            "hold_syncfeed" => text.replace(tie, "sky130_fd_sc_hd__conb_1 t0 (.HI("),
            "hold_constd" => text.replace(buf, "sky130_fd_sc_hd__conb_1 t0 (.LO(y_o));"),
            "hold_and" | "hold_en0" | "hold_loop" => {
                text.replace(buf, "sky130_fd_sc_hd__conb_1 t0 (.HI(y_o));")
            }
            _ => text.replace("sky130_fd_sc_hd__conb_1 t0 (.LO(y_o));", buf),
        };
        assert_ne!(wrong, text, "{gold}");
        std::fs::write(&j.netlist, wrong).unwrap();
        let r = run_netlist(&j, &checker(), &meter());
        assert_eq!(
            r.verdict.status(),
            RunStatus::Different,
            "{gold}: {:?}",
            r.diagnostics
        );
        assert_eq!(r.verdict.counts().internal_errors, 0, "{gold}");
    }
}

/// The run of `hold_async` against `text` with a record file `body` (after the header), with the text
/// of `points.tsv`.
fn with_record(text: &str, body: &str) -> (Report, String) {
    let d = tempfile::tempdir().unwrap();
    let rec = d.path().join("equiv-record");
    std::fs::write(&rec, format!("equiv-record 1\n{body}")).unwrap();
    let mut j = job(d.path(), "hold_async", 1);
    std::fs::write(&j.netlist, text).unwrap();
    j.record = Some(rec);
    let r = run_netlist(&j, &checker(), &meter());
    let points = std::fs::read_to_string(d.path().join("equiv/points.tsv")).unwrap();
    let verdict = std::fs::read_to_string(d.path().join("equiv/verdict.json")).unwrap();
    assert!(verdict.contains("\"record\""), "an input hash: {verdict}");
    (r, points)
}

/// The count `name` of the run.
fn count(r: &Report, name: &str) -> Option<u64> {
    r.stats.counts.iter().find(|c| c.0 == name).map(|c| c.1)
}

/// The record gives the entry of a register that the netlist does not have. Lines about a register that
/// gold does not have, and of an unknown kind, change nothing.
#[test]
fn a_record_entry_for_the_removed_register_is_its_entry_in_the_map() {
    for (body, entries, unknown) in [
        ("const q 0\n", 1, 0),
        ("const q 0\nconst nothere 1\nfrob\n", 2, 1),
    ] {
        let (r, points) = with_record(&netlist("hold_async"), body);
        let status = r.verdict.status();
        assert_eq!(status, RunStatus::Equivalent, "{:?}", r.diagnostics);
        assert_eq!(count(&r, "record-entries"), Some(entries));
        assert_eq!(count(&r, "record-unknown-kind"), Some(unknown));
        let row = "register\tgold.q\tholds\t\t0 (record)\t";
        assert!(points.lines().any(|l| l == row), "{points}");
    }
}

/// The record says 1 for a register that every reset sets to 0. The line is left out with a note, and the
/// verdict is that of a run without a record: the right netlist is equivalent, and one that is right
/// only with the 1 is different.
#[test]
fn a_false_record_entry_is_left_out() {
    let right = netlist("hold_async");
    let wrong = right.replace(
        "sky130_fd_sc_hd__conb_1 t0 (.LO(y_o));",
        "sky130_fd_sc_hd__buf_1 b0 (.A(a_i), .X(y_o));",
    );
    assert_ne!(right, wrong);
    for (text, want) in [
        (&right, RunStatus::Equivalent),
        (&wrong, RunStatus::Different),
    ] {
        let (alone, _) = with_record(text, "");
        let (r, points) = with_record(text, "const q 1\n");
        assert_eq!(r.verdict.status(), want, "{:?}", r.diagnostics);
        assert_eq!(alone.verdict.status(), want, "{:?}", alone.diagnostics);
        assert_eq!(r.verdict.bits(), alone.verdict.bits());
        assert_eq!(r.verdict.counts().internal_errors, 0);
        assert_eq!(count(&r, "map-left-out"), Some(1));
        let note = (r.diagnostics.iter()).find(|d| d.code().as_str() == "EQV0039");
        let message = "the register map leaves out wrong entries: `const q 1`";
        assert_eq!(note.map(|d| d.message.as_str()), Some(message));
        assert!(!points.contains("(record)"), "{points}");
    }
}

/// The code and message of each diagnostic of the run of `hold_async` with the record file
/// `text`, header included.
fn record_diags(text: &str) -> Vec<(String, String)> {
    let d = tempfile::tempdir().unwrap();
    let rec = d.path().join("equiv-record");
    std::fs::write(&rec, text).unwrap();
    let rn = checker();
    let mut j = job(d.path(), "hold_async", 1);
    j.record = Some(rec);
    let r = run_netlist(&j, &rn, &meter());
    assert_eq!(r.verdict.status(), RunStatus::Equivalent);
    r.diagnostics
        .iter()
        .map(|x| (x.code().as_str().to_owned(), x.message.clone()))
        .collect()
}

#[test]
fn a_record_with_a_bad_header_or_ignored_lines_is_reported() {
    let has = |diags: &[(String, String)], c: &str| diags.iter().any(|x| x.0 == c);
    let header = record_diags("const q 0\n");
    assert!(has(&header, "EQV0026"), "{header:?}");
    assert!(!has(&header, "EQV0027"), "{header:?}");
    let lines = record_diags("equiv-record 1\nconst q 0\nfrob\nconst [1] 1\nconst q 2\n");
    let note = lines.iter().find(|x| x.0 == "EQV0027").map(|x| &*x.1);
    let want = "has lines that are ignored: 1 with an unknown kind, 1 with a bad name, 1 with a bad value; the first is line 3, with an unknown kind";
    assert!(note.is_some_and(|m| m.ends_with(want)), "{lines:?}");
    assert!(!has(&lines, "EQV0026"), "{lines:?}");
    let good = record_diags("equiv-record 1\nconst q 0\n");
    assert!(!has(&good, "EQV0026") && !has(&good, "EQV0027"), "{good:?}");
}

/// The x rate samples `SIM_STEPS` steps after the reset phase, however long the phase is.
#[test]
fn x_rate_samples_after_a_long_reset_phase() {
    let d = tempfile::tempdir().unwrap();
    let rn = no_runner();
    let r = run_netlist(&job(d.path(), "hold_sync", 20), &rn, &meter());
    for b in r.verdict.bits() {
        assert!(b.sim_steps > 0, "{}: no sampled step", b.port);
    }
}
