//! The rule of `check_invariant` for a clause over a node that depends on an input: each clause
//! holds in every allowed reachable cycle, state and inputs. The step may use the assumptions
//! of the second cycle.

use fc_ic3::{InvariantError, check_invariant, witness};
use fc_oracle::{Limits, Verdict};
use fc_ts::{Invariant, Lit, Ts};
use sc_kernel::Job;
use sc_sat::BatSolver;

fn ts(text: &str) -> Ts {
    let aig = sc_aiger::read(text.as_bytes(), "t.aag").expect("parse");
    Ts::from_aig(&aig).expect("a system").0
}

fn check(t: &Ts, clauses: Vec<Vec<Lit>>) -> Result<(), InvariantError> {
    check_invariant(
        t,
        0,
        &Invariant { clauses },
        &BatSolver::new,
        &Job::default(),
    )
}

/// Input 1, register 2 (next: the input, initially 0), and gate 3 = register and input.
/// The bad literal is the gate.
const GATE: &str = "aag 3 1 1 0 1 1\n2\n4 2\n6\n6 4 2\n";
/// The same with the constraint that the input is 0.
const GATE_CONSTRAINED: &str = "aag 3 1 1 0 1 1 1\n2\n4 2\n6\n3\n6 4 2\n";

fn not(node: u32) -> Lit {
    Lit::new(node, true)
}

#[test]
fn a_false_clause_over_an_input_is_refused() {
    // The input can be 1 in the first cycle.
    let t = ts(GATE);
    assert_eq!(
        check(&t, vec![vec![not(1)]]),
        Err(InvariantError::InitNotIncluded)
    );
}

#[test]
fn a_false_clause_over_a_gate_that_an_input_reaches_is_refused() {
    // The gate is 0 in the first cycle, and 1 in the second one when the input is 1 twice.
    let t = ts(GATE);
    assert_eq!(
        check(&t, vec![vec![not(3)]]),
        Err(InvariantError::NotInductive)
    );
}

#[test]
fn a_clause_over_an_input_that_the_assumption_forces_is_accepted() {
    // The step holds only because the assumption of the second cycle is used.
    let t = ts("aag 2 1 1 0 0 1 1\n2\n4 2\n4\n3\n");
    assert_eq!(check(&t, vec![vec![not(1)], vec![not(2)]]), Ok(()));
    // Without the clause over the register the property is not excluded.
    assert_eq!(check(&t, vec![vec![not(1)]]), Err(InvariantError::NotSafe));
}

#[test]
fn the_bad_literal_as_a_clause_is_accepted_when_the_assumption_excludes_it_in_the_next_cycle() {
    let t = ts(GATE_CONSTRAINED);
    assert_eq!(check(&t, vec![vec![not(3)]]), Ok(()));
    // The witness of such an invariant holds by the oracle.
    let inv = Invariant {
        clauses: vec![vec![not(3)]],
    };
    let w = witness(&t, 0, &inv).unwrap();
    let rep = fc_oracle::check(&w, &Limits::default()).unwrap();
    assert_eq!(rep.safety, vec![Verdict::Holds]);
}

#[test]
fn the_witness_of_a_false_clause_does_not_hold() {
    // The clause "not input" is false in the system without the constraint: the witness fails.
    let t = ts(GATE);
    let inv = Invariant {
        clauses: vec![vec![not(1)]],
    };
    let w = witness(&t, 0, &inv).unwrap();
    let rep = fc_oracle::check(&w, &Limits::default()).unwrap();
    assert!(
        matches!(rep.safety[0], Verdict::Fails { .. }),
        "{:?}",
        rep.safety
    );
}
