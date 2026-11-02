//! The judge of the certifaiger output, on outputs of the pinned `check` captured once (see
//! `tests/fixtures/README`).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use sc_equiv_cert::certifaiger::{
    CertOutcome, CertReport, EXPECT, LratStatus, Obligation, ObligationResult, invocation, judge,
};

fn fx(name: &str) -> (Option<i32>, String, String) {
    let dir = Path::new(manifest_dir()).join("tests/fixtures");
    let read = |ext: &str| std::fs::read_to_string(dir.join(format!("{name}.{ext}"))).unwrap();
    let exit = read("exit").trim().parse().unwrap();
    (Some(exit), read("stdout"), read("stderr"))
}

fn run(exit: Option<i32>, out: &str, err: &str) -> CertReport {
    judge(&EXPECT, exit, out.as_bytes(), err.as_bytes())
}

fn judged(name: &str) -> CertReport {
    let (e, o, r) = fx(name);
    run(e, &o, &r)
}

fn unknown_text(r: &CertReport) -> &str {
    match &r.outcome {
        CertOutcome::Unknown(s) => s,
        other => panic!("expected Unknown, got {other:?}"),
    }
}

/// The output of the accepted run with every line for which `drop` is true removed.
fn accept_without(mut drop: impl FnMut(&str) -> bool) -> (Option<i32>, String, String) {
    let (e, out, err) = fx("accept");
    let kept: Vec<&str> = out.lines().filter(|l| !drop(l)).collect();
    (e, format!("{}\n", kept.join("\n")), err)
}

fn accept_with(f: impl Fn(&str) -> String) -> (Option<i32>, String, String) {
    let (e, out, err) = fx("accept");
    (e, f(&out), err)
}

#[test]
fn invocation_is_model_then_witness() {
    let (args, expect) = invocation(Path::new("/a/m.aig"), Path::new("/a/w.aig"));
    assert_eq!(args, ["/a/m.aig", "/a/w.aig"]);
    assert_eq!(expect, EXPECT);
}

#[test]
fn judge_accepts_only_exact_accept() {
    for name in ["accept", "accept-comb"] {
        let r = judged(name);
        assert_eq!(r.outcome, CertOutcome::Accepted, "{name}");
        assert_eq!(r.obligations.len(), 9);
        assert!(
            r.obligations
                .iter()
                .all(|(_, x)| *x == ObligationResult::Passed)
        );
        assert!(r.lrat.iter().all(|(_, x)| *x == LratStatus::Verified));
    }
}

#[test]
fn every_break_of_the_accept_pattern_is_not_an_accept() {
    let (e, out, err) = fx("accept");
    let cases: Vec<(&str, Option<i32>, String, String, &str)> = vec![
        (
            "no final line",
            e,
            out.replace(": valid witness", ": fine"),
            err.clone(),
            "valid witness",
        ),
        (
            "no passed line",
            e,
            out.replace("Certificate check passed", "done"),
            err.clone(),
            "Certificate check passed",
        ),
        (
            "unsafe",
            e,
            out.replace(": safe\n", ": unsafe\n"),
            err.clone(),
            "`safe`",
        ),
        (
            "stray error on stderr",
            e,
            out.clone(),
            "x: Error: boom\n".to_owned(),
            "boom",
        ),
    ];
    for (what, exit, o, r, needle) in cases {
        let rep = run(exit, &o, &r);
        assert!(
            unknown_text(&rep).contains(needle),
            "{what}: {:?}",
            rep.outcome
        );
    }
}

#[test]
fn an_exit_the_script_does_not_document_is_bad_exit() {
    let (_, out, err) = fx("accept");
    assert_eq!(
        run(Some(3), &out, &err).outcome,
        CertOutcome::BadExit(Some(3))
    );
    assert_eq!(run(None, &out, &err).outcome, CertOutcome::BadExit(None));
    // Also with a failure line in the output.
    let (_, out, err) = fx("reject-safety");
    assert_eq!(
        run(Some(2), &out, &err).outcome,
        CertOutcome::BadExit(Some(2))
    );
}

#[test]
fn judge_names_failed_obligation() {
    let r = judged("reject-safety");
    assert_eq!(
        r.outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Safety]
        }
    );
    let safety = r
        .obligations
        .iter()
        .find(|(o, _)| *o == Obligation::Safety)
        .unwrap();
    assert_eq!(safety.1, ObligationResult::Failed);
    for (name, o) in [
        ("reject-transition", Obligation::Transition),
        ("reject-base", Obligation::Base),
        ("reject-inductive", Obligation::Inductive),
    ] {
        assert_eq!(
            judged(name).outcome,
            CertOutcome::Rejected { failed: vec![o] },
            "{name}"
        );
    }
    // Several failures, in the order of the enum.
    assert_eq!(
        judged("reject-several").outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Safety, Obligation::Base, Obligation::Inductive]
        }
    );
    // Rejected needs the exit status 1.
    let (_, o, e) = fx("reject-safety");
    let r = run(Some(0), &o, &e);
    assert!(
        unknown_text(&r).contains("exit status is 0"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn unknown_output_is_not_an_accept() {
    let r = run(Some(1), "", "");
    assert!(unknown_text(&r).contains("exit status 1 without a failed check"));
    let r = run(Some(0), "hello\n", "");
    assert!(unknown_text(&r).contains("no `safe` line"));
    // A proof the checker rejects is a rejection of that obligation.
    let (_, o, _) = fx("accept");
    let o = format!("{o}Error: Reset proof check failed\n");
    // ... when lrat-trim gave a verdict of its own. A crash or a kill of lrat-trim makes the
    // script print the same line, without it.
    let r = run(Some(1), &o, "");
    assert!(
        unknown_text(&r).contains("1 proof checks failed but lrat-trim reported 0 errors"),
        "{:?}",
        r.outcome
    );
    for verdict in [
        "lrat-trim: error: clause 12 is not RUP\n",
        "lrat-trim: parse error in 'p.lrat' in line 3: bad\n",
    ] {
        let r = run(Some(1), &o, verdict);
        assert_eq!(
            r.outcome,
            CertOutcome::Rejected {
                failed: vec![Obligation::Reset]
            },
            "{verdict}"
        );
    }
    let r = run(Some(1), &o, "lrat-trim: error: x\n");
    let reset = r
        .lrat
        .iter()
        .find(|(o, _)| *o == Obligation::Reset)
        .unwrap();
    assert_eq!(reset.1, LratStatus::Failed);
}

#[test]
fn a_witness_the_checker_cannot_read_is_refused_with_its_message() {
    let r = judged("refuse-cyclic");
    assert_eq!(
        r.outcome,
        CertOutcome::Refused(
            "Error reading witness 'cyclic.aag': cyclic definition for and gate 3; \
             certifaiger failed with exit code 1"
                .to_owned()
        )
    );
    let r = judged("refuse-unreadable");
    match r.outcome {
        CertOutcome::Refused(m) => assert!(m.contains("expected 'a' as first character"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(
        judged("refuse-cyclic")
            .log()
            .starts_with("outcome: refused by the checker: ")
    );
    // The same output with another exit status is not a refusal.
    let (_, o, e) = fx("refuse-cyclic");
    let r = run(Some(0), &o, &e);
    assert!(unknown_text(&r).contains("the checker failed: Error reading witness 'cyclic.aag'"));
}

const REFUSAL_1: &str = ".check_unsat-wrapped: Error: certifaiger failed with exit code 1)\n";

#[test]
fn only_a_witness_the_checker_refuses_is_a_rejection() {
    let refused = |err: &str| run(Some(1), "", err).outcome;
    // The three messages about the witness, with the script line.
    for (msg, needle) in [
        (
            "Error reading witness 'w.aag': bad\n",
            "Error reading witness 'w.aag': bad",
        ),
        (
            "Error: witness 'w.aag' is not reencoded\n",
            "witness 'w.aag' is not reencoded",
        ),
        (
            "Unmapped witness resets not stratified\n",
            "Unmapped witness resets not stratified",
        ),
    ] {
        match refused(&format!("{msg}{REFUSAL_1}")) {
            CertOutcome::Refused(m) => assert!(m.contains(needle), "{m}"),
            other => panic!("{msg}: {other:?}"),
        }
    }
    // The model cannot be read, or is not reencoded: our input, not the certificate.
    for msg in [
        "Error reading model 'm.aag': bad\n",
        "Error: model 'm.aag' is not reencoded\n",
    ] {
        match refused(&format!("{msg}{REFUSAL_1}")) {
            CertOutcome::Unknown(m) => assert!(m.contains("model 'm.aag'"), "{m}"),
            other => panic!("{msg}: {other:?}"),
        }
    }
    // A crash and a kill of certifaiger.
    for code in ["134", "137"] {
        let line = format!(
            "Error reading witness 'w.aag': x\n.check_unsat-wrapped: Error: certifaiger failed with exit code {code})\n"
        );
        match refused(&line) {
            CertOutcome::Unknown(m) => assert!(m.contains(&format!("exit code {code}")), "{m}"),
            other => panic!("{code}: {other:?}"),
        }
        // Also without any message of certifaiger.
        let only =
            format!(".check_unsat-wrapped: Error: certifaiger failed with exit code {code})\n");
        assert!(matches!(refused(&only), CertOutcome::Unknown(_)));
    }
    // A full disk.
    match refused(&format!("Error writing /tmp/x/check.aig\n{REFUSAL_1}")) {
        CertOutcome::Unknown(m) => assert!(m.contains("Error writing check.aig"), "{m}"),
        other => panic!("{other:?}"),
    }
    // The refusal line alone.
    assert!(matches!(refused(REFUSAL_1), CertOutcome::Unknown(_)));
}

#[test]
fn messages_name_files_by_base_name() {
    let err = format!("Error reading witness '/home/u/run/equiv/w.aig': bad line\n{REFUSAL_1}");
    match run(Some(1), "", &err).outcome {
        CertOutcome::Refused(m) => {
            assert!(m.contains("'w.aig': bad line"), "{m}");
            assert!(!m.contains('/'), "{m}");
        }
        other => panic!("{other:?}"),
    }
    let err = format!("Error: witness '/a/b/w.aig' is not reencoded\n{REFUSAL_1}");
    match run(Some(1), "", &err).outcome {
        CertOutcome::Refused(m) => assert!(!m.contains('/'), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failed_check_without_the_sat_answer_is_not_a_rejection() {
    // A solver that was killed or crashed makes the script print the same failure line.
    let (e, out, err) = fx("reject-safety");
    assert_eq!(
        run(e, &out, &err).outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Safety]
        }
    );
    let without = out.replace("s SATISFIABLE", "s UNKNOWN");
    let r = run(e, &without, &err);
    assert!(
        unknown_text(&r).contains("1 checks failed but the solver answered SATISFIABLE 0 times"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn missing_file_has_its_own_message() {
    let r = judged("missing-witness");
    assert_eq!(
        unknown_text(&r),
        "the checker reported an error: missing file no-such-witness.aag"
    );
    let r = judged("missing-model");
    assert_eq!(
        unknown_text(&r),
        "the checker reported an error: missing file no-such-model.aag"
    );
}

#[test]
fn missing_lrat_line_is_not_accept() {
    let first = |prefix: &'static str| {
        let mut dropped = false;
        move |l: &str| {
            if !dropped && l.starts_with(prefix) {
                dropped = true;
                true
            } else {
                false
            }
        }
    };
    let (e, out, err) = accept_without(first("t_check-Base"));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("no LRAT check for Base"),
        "{:?}",
        r.outcome
    );
    let base = r.lrat.iter().find(|(o, _)| *o == Obligation::Base).unwrap();
    assert_eq!(base.1, LratStatus::NotReported);
    let (e, out, err) = accept_without(first("s VERIFIED"));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("8 VERIFIED lines for 9 checks"),
        "{:?}",
        r.outcome
    );
    let (e, out, err) = accept_without(first("s UNSATISFIABLE"));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("8 UNSATISFIABLE"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn a_dropped_solver_line_is_not_accept() {
    let (e, out, err) = accept_without(|l| l.starts_with("t_Safety:"));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("no SAT result for Safety"),
        "{:?}",
        r.outcome
    );
    let safety = r
        .obligations
        .iter()
        .find(|(o, _)| *o == Obligation::Safety)
        .unwrap();
    assert_eq!(safety.1, ObligationResult::NotReported);
}

#[test]
fn an_obligation_removed_or_renamed_is_not_accept() {
    // Removed: every line of Closure.
    let (e, out, err) = accept_without(|l| {
        l.starts_with("Checking Closure")
            || l.starts_with("t_Closure")
            || l.starts_with("t_check-Closure")
    });
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r)
            .contains("the checks are Reset, Transition, Safety, Base, Inductive, Consistent"),
        "{:?}",
        r.outcome
    );
    // Renamed: a check the pinned build does not have.
    let (e, out, err) = accept_with(|o| o.replace("Closure", "Closure2"));
    let r = run(e, &out, &err);
    assert!(unknown_text(&r).contains("Closure2"), "{:?}", r.outcome);
    // An extra check is not part of the pattern either.
    let (e, out, err) = accept_with(|o| {
        o.replacen(
            "s UNSATISFIABLE",
            "Checking Extra\nt_Extra: 0.1\nt_check-Extra: 0.1\ns UNSATISFIABLE",
            1,
        )
    });
    let r = run(e, &out, &err);
    assert!(unknown_text(&r).contains("Extra"), "{:?}", r.outcome);
}

#[test]
fn satisfiable_with_exit_zero_is_not_accept() {
    // Nine UNSATISFIABLE lines stay and one SATISFIABLE line is added.
    let (e, out, err) =
        accept_with(|o| o.replacen("s UNSATISFIABLE", "s SATISFIABLE\ns UNSATISFIABLE", 1));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("1 SATISFIABLE"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn the_vacuous_pass_is_not_accept() {
    // The script prints the closing lines even if no check line came out: keep only those.
    let (e, out, err) = accept_without(|l| {
        l.starts_with("Checking ")
            || l.starts_with("t_")
            || l.starts_with("s ")
            || l.contains("size ")
    });
    assert!(out.contains("Certificate check passed"));
    assert!(out.trim_end().ends_with("valid witness"));
    let r = run(e, &out, &err);
    assert!(
        unknown_text(&r).contains("the checks are"),
        "{:?}",
        r.outcome
    );
    assert_eq!(r.obligations.len(), 0);
}

#[test]
fn log_lists_every_obligation_with_lrat_status() {
    let log = judged("accept").log();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 10, "{log}");
    assert_eq!(lines[0], "outcome: accepted");
    // The order is the order of the enum: the five named checks, then the others by name.
    assert_eq!(lines[1], "Reset: result passed, lrat verified");
    assert_eq!(lines[2], "Transition: result passed, lrat verified");
    assert_eq!(lines[3], "Safety: result passed, lrat verified");
    assert_eq!(lines[4], "Base: result passed, lrat verified");
    assert_eq!(lines[5], "Inductive: result passed, lrat verified");
    assert_eq!(lines[6], "Closure: result passed, lrat verified");
    // Equal runs give equal logs, although the tool output differs in order and times.
    assert_eq!(log, judged("accept-comb").log());
    let rej = judged("reject-safety").log();
    assert!(
        rej.starts_with("outcome: rejected, failed: Safety\n"),
        "{rej}"
    );
    assert!(
        rej.contains("Safety: result failed, lrat not reported\n"),
        "{rej}"
    );
    assert!(
        rej.contains("Reset: result passed, lrat verified\n"),
        "{rej}"
    );
}

#[test]
fn a_stray_certifaiger_error_line_blocks_an_accept() {
    let (e, out, err) = fx("accept");
    for line in [
        "Error: witness 'w.aig' is not reencoded",
        "Error reading witness 'w.aig': bad",
        "Error: model 'm.aig' is not reencoded",
        "Unmapped witness resets not stratified",
    ] {
        // In the middle of standard output, and on standard error.
        let mid = out.replacen("s UNSATISFIABLE", &format!("{line}\ns UNSATISFIABLE"), 1);
        let r = run(e, &mid, &err);
        assert!(
            unknown_text(&r).contains("certifaiger reported an error"),
            "{line}: {:?}",
            r.outcome
        );
        let r = run(e, &out, &format!("{line}\n"));
        assert!(
            unknown_text(&r).contains("certifaiger reported an error"),
            "{line}: {:?}",
            r.outcome
        );
    }
}

#[test]
fn paths_in_unknown_error_lines_are_reduced_to_base_names() {
    let r = run(
        Some(1),
        "",
        "Error: cannot open '/home/u/run/equiv/cert/checker-tmp/x/Base.aig.cnf': no space (/dev/shm/z)\n",
    );
    let m = unknown_text(&r);
    assert!(m.contains("'Base.aig.cnf'"), "{m}");
    assert!(m.contains("(z)"), "{m}");
    assert!(!m.contains('/'), "{m}");
}

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
