//! `ProcessSolver` with a script in place of `CaDiCaL`: what counts as an answer.

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use sc_equiv_cert::solver::{Answer, Cnf, ProcessSolver, SolveError, Solver};

/// All four clauses over two variables.
const SQUARE: [&[i32]; 4] = [&[1, 2], &[1, -2], &[-1, 2], &[-1, -2]];
/// The proof of it: the clause 5 is `1` by 1 and 2, the clause 6 is empty by 5, 3 and 4.
const PROOF: &[u8] = b"a\x0a\x02\x00\x02\x04\x00a\x0c\x00\x0a\x06\x08\x00";

fn cnf(vars: u32, clauses: &[&[i32]]) -> Cnf {
    let mut c = Cnf {
        vars,
        ..Cnf::default()
    };
    for k in clauses {
        c.clause(k);
    }
    c
}

/// The answer when the solver writes `proof` as its proof and `out` as its output, and exits
/// with `code`.
fn run(
    cnf: &Cnf,
    proof: &[u8],
    out: &str,
    code: i32,
    wanted: &[i32],
) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("proof"), proof).unwrap();
    fs::write(dir.join("out"), out).unwrap();
    let cadical = dir.join("cadical");
    let mut script =
        "#!/bin/sh\nfor last; do :; done\nPATH=/usr/bin:/bin:/run/current-system/sw/bin\n"
            .to_owned();
    let dir_text = dir.display();
    let _ = writeln!(
        script,
        "cat '{dir_text}/out'\ncat '{dir_text}/proof' > \"$last\""
    );
    let _ = writeln!(script, "exit {code}");
    fs::write(&cadical, script).unwrap();
    fs::set_permissions(&cadical, fs::Permissions::from_mode(0o755)).unwrap();
    let mut solver = ProcessSolver::beside(&dir.join("check"), dir.to_owned());
    #[allow(
        clippy::disallowed_methods,
        reason = "a deadline far away, only so that exit code 0 means stopped"
    )]
    let now = Instant::now();
    solver.deadline = Some(now + Duration::from_secs(600));
    solver.solve_values(cnf, 0, wanted)
}

fn refusal(r: Result<(Answer, Option<Vec<bool>>), SolveError>) -> String {
    match r {
        Err(SolveError::Tool(e)) => e,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_right_proof_is_an_answer() {
    let r = run(&cnf(2, &SQUARE), PROOF, "", 20, &[]);
    assert_eq!(r, Ok((Answer::Unsat, None)));
}

#[test]
fn unsat_without_a_right_proof_is_no_answer() {
    let square = cnf(2, &SQUARE);
    let e = refusal(run(&square, b"", "", 20, &[]));
    assert!(e.contains("ends without the empty clause"), "{e}");
    let e = refusal(run(&square, &PROOF[..7], "", 20, &[]));
    assert!(e.contains("ends without the empty clause"), "{e}");
    let e = refusal(run(&square, &PROOF[..9], "", 20, &[]));
    assert!(e.contains("not binary LRAT"), "{e}");
    // The proof for another problem. The rest of it, more than a pipe holds, is read too.
    let mut long = PROOF.to_vec();
    long.resize(1 << 20, b'd');
    let e = refusal(run(&cnf(2, &SQUARE[1..]), &long, "", 20, &[]));
    assert!(e.contains("step 5 is refused"), "{e}");
}

#[test]
fn a_cnf_that_the_checker_refuses_is_no_answer() {
    // A literal without a variable, and a last clause without an end.
    let e = refusal(run(&cnf(1, &SQUARE), PROOF, "", 20, &[]));
    assert!(e.starts_with("the CNF is refused"), "{e}");
    let mut open = cnf(2, &SQUARE);
    open.lits.pop();
    let e = refusal(run(&open, PROOF, "", 20, &[]));
    assert!(e.contains("no end"), "{e}");
}

#[test]
fn the_end_of_the_last_clause_adds_no_empty_clause() {
    // An empty clause too many would refute every problem.
    let e = refusal(run(&cnf(2, &[&[1]]), b"", "", 20, &[]));
    assert!(e.contains("ends without the empty clause"), "{e}");
    let e = refusal(run(&cnf(2, &[]), b"", "", 20, &[]));
    assert!(e.contains("ends without the empty clause"), "{e}");
    let r = run(&cnf(2, &[&[1], &[]]), b"", "", 20, &[]);
    assert_eq!(r, Ok((Answer::Unsat, None)));
}

#[test]
fn a_satisfiable_problem_gives_the_values_that_are_asked_for() {
    // More output than a pipe holds, with a proof that stops in a step.
    let mut out = String::new();
    for v in 1..=40_000 {
        let _ = writeln!(out, "v {}", if v % 2 == 0 { v } else { -v });
    }
    let c = cnf(40_000, &[&[2]]);
    let r = run(&c, b"a\x04", &out, 10, &[1, 2, -40_000]);
    assert_eq!(r, Ok((Answer::Sat, Some(vec![false, true, false]))));
}

#[test]
fn other_exits_are_no_answer() {
    let square = cnf(2, &SQUARE);
    assert_eq!(run(&square, PROOF, "", 0, &[]), Err(SolveError::Stopped));
    let e = refusal(run(&square, PROOF, "", 1, &[]));
    assert_eq!(e, "cadical exited with Some(1)");
    let tmp = tempfile::tempdir().unwrap();
    let missing = ProcessSolver::beside(&tmp.path().join("check"), tmp.path().to_owned());
    let e = missing.solve(&square, 0).unwrap_err().to_string();
    assert!(e.starts_with("cannot start cadical: "), "{e}");
}
