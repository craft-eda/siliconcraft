//! The judge of the certifaiger output, on outputs of the pinned `check` captured once (see
//! `tests/fixtures/README`).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::path::Path;

use sc_equiv_cert::certifaiger::{
    CertOutcome, EXPECT, LratStatus, Obligation, ObligationResult, invocation, judge,
};

fn fx(name: &str) -> (Option<i32>, String, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let read = |ext: &str| std::fs::read_to_string(dir.join(format!("{name}.{ext}"))).unwrap();
    let exit = read("exit").trim().parse().unwrap();
    (Some(exit), read("stdout"), read("stderr"))
}

fn judged(name: &str) -> sc_equiv_cert::certifaiger::CertReport {
    let (e, o, r) = fx(name);
    judge(e, o.as_bytes(), r.as_bytes())
}

fn unknown_text(r: &sc_equiv_cert::certifaiger::CertReport) -> &str {
    match &r.outcome {
        CertOutcome::Unknown(s) => s,
        other => panic!("expected Unknown, got {other:?}"),
    }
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
    // Each break of the accept pattern gives Unknown, never Accepted.
    let (e, out, err) = fx("accept");
    let cases: Vec<(&str, Option<i32>, String, String, &str)> = vec![
        ("exit 3", Some(3), out.clone(), err.clone(), "exit status 3"),
        ("signal", None, out.clone(), err.clone(), "signal"),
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
        let rep = judge(exit, o.as_bytes(), r.as_bytes());
        assert!(
            unknown_text(&rep).contains(needle),
            "{what}: {:?}",
            rep.outcome
        );
    }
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
    let r = judged("reject-transition");
    assert_eq!(
        r.outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Transition]
        }
    );
    let r = judged("reject-base");
    assert_eq!(
        r.outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Base]
        }
    );
    // Several failures: report order Safety, Base, Inductive.
    let r = judged("reject-inductive");
    assert_eq!(
        r.outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Safety, Obligation::Base, Obligation::Inductive]
        }
    );
    // Rejected needs exit status 1.
    let (_, o, e) = fx("reject-safety");
    let r = judge(Some(0), o.as_bytes(), e.as_bytes());
    assert!(
        unknown_text(&r).contains("exit status is 0"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn unknown_output_is_internal_error() {
    let r = judge(Some(1), b"", b"");
    assert!(unknown_text(&r).contains("exit status 1 without a failed check"));
    let r = judge(Some(0), b"hello\n", b"");
    assert!(unknown_text(&r).contains("no `safe` line"));
    let r = judge(
        Some(1),
        b"Error: certifaiger failed with exit code 3)\n",
        b"",
    );
    assert!(unknown_text(&r).contains("certifaiger failed"));
    // A proof the checker rejects is a rejection of that obligation.
    let (_, o, _) = fx("accept");
    let o = format!("{o}Error: Reset proof check failed\n");
    let r = judge(Some(1), o.as_bytes(), b"");
    assert_eq!(
        r.outcome,
        CertOutcome::Rejected {
            failed: vec![Obligation::Reset]
        }
    );
    let reset = r
        .lrat
        .iter()
        .find(|(o, _)| *o == Obligation::Reset)
        .unwrap();
    assert_eq!(reset.1, LratStatus::Failed);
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
    let (e, out, err) = fx("accept");
    let without = |prefix: &str| -> String {
        let mut dropped = false;
        out.lines()
            .filter(|l| {
                if !dropped && l.starts_with(prefix) {
                    dropped = true;
                    false
                } else {
                    true
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let r = judge(e, without("t_check-Base").as_bytes(), err.as_bytes());
    assert!(
        unknown_text(&r).contains("no LRAT check for Base"),
        "{:?}",
        r.outcome
    );
    let base = r.lrat.iter().find(|(o, _)| *o == Obligation::Base).unwrap();
    assert_eq!(base.1, LratStatus::NotReported);
    let r = judge(e, without("s VERIFIED").as_bytes(), err.as_bytes());
    assert!(
        unknown_text(&r).contains("8 VERIFIED lines for 9 checks"),
        "{:?}",
        r.outcome
    );
    let r = judge(e, without("s UNSATISFIABLE").as_bytes(), err.as_bytes());
    assert!(
        unknown_text(&r).contains("8 UNSATISFIABLE"),
        "{:?}",
        r.outcome
    );
}

#[test]
fn log_lists_every_obligation_with_lrat_status() {
    let log = judged("accept").log();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 10, "{log}");
    assert_eq!(lines[0], "outcome: accepted");
    assert_eq!(lines[1], "Reset: result passed, lrat verified");
    assert_eq!(lines[2], "Transition: result passed, lrat verified");
    assert_eq!(lines[3], "Safety: result passed, lrat verified");
    assert_eq!(lines[4], "Base: result passed, lrat verified");
    assert_eq!(lines[5], "Inductive: result passed, lrat verified");
    assert_eq!(lines[6], "Closure: result passed, lrat verified");
    // Deterministic: the two accepts differ in tool output order and times, not in the log.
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
