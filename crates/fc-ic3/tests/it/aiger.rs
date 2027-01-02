//! Models in AIGER text, through `sc-aiger` and `Ts::from_aig`, and the certificates.

use fc_ic3::{Config, check_invariant, witness};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::{Invariant, Outcome, Proof, Ts};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::common::{cfg, run};

fn ts(text: &str) -> Ts {
    let aig = sc_aiger::read(text.as_bytes(), "t.aag").expect("parse");
    Ts::from_aig(&aig).expect("a system").0
}

#[test]
fn a_toggle_fails_after_one_cycle() {
    let t = ts("aag 1 0 1 0 0 1\n2 3\n2\n");
    let (out, _) = run(&t, &cfg()).unwrap();
    let Outcome::Fails(tr) = out else {
        panic!("fails")
    };
    assert_eq!(tr.cycles(), 2);
}

#[test]
fn a_latch_stuck_at_zero_holds() {
    let t = ts("aag 1 0 1 0 0 1\n2 2\n2\n");
    let (out, _) = run(&t, &cfg()).unwrap();
    assert!(matches!(out, Outcome::Holds(Proof::Invariant(_))));
}

#[test]
fn a_constraint_on_the_input_keeps_the_latch_at_zero() {
    let t = ts("aag 2 1 1 0 0 1 1\n2\n4 2\n4\n3\n");
    let (out, _) = run(&t, &cfg()).unwrap();
    assert!(matches!(out, Outcome::Holds(Proof::Invariant(_))));
}

#[test]
fn a_witness_is_a_system_that_holds() {
    // For systems where the engine proves the property, the witness (with the invariant in its
    // property) holds by the oracle, and it is an AIGER model that writes and reads back.
    let mut checked = 0;
    for seed in 0..400 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() {
            let c = Config {
                property: k as u32,
                ..cfg()
            };
            let (out, _) = run(&g.ts, &c).unwrap();
            let Outcome::Holds(Proof::Invariant(inv)) = out else {
                continue;
            };
            let w = witness(&g.ts, k as u32, &inv).unwrap();
            let rep = fc_oracle::check(&w, &OracleLimits::default()).unwrap();
            assert_eq!(rep.safety, vec![Verdict::Holds], "seed {seed} property {k}");
            // The property of a witness is inductive by itself: that is what certifaiger asks.
            let itself = Invariant {
                clauses: vec![vec![!w.safety()[0]]],
            };
            assert_eq!(
                check_invariant(&w, 0, &itself, &BatSolver::new, &Job::default()),
                Ok(()),
                "seed {seed} property {k}"
            );
            if g.ts.init_is_cube() {
                let aig = w.to_aig().unwrap();
                let bytes = sc_aiger::write(&aig, sc_aiger::Format::Ascii).unwrap();
                sc_aiger::read(&bytes, "w.aag").unwrap();
            }
            checked += 1;
        }
    }
    assert!(checked > 100, "{checked}");
}

#[test]
fn the_invariant_check_refuses_a_wrong_invariant() {
    // A register that is 0 and stays: "not r" is the invariant.
    let t = ts("aag 1 0 1 0 0 1\n2 2\n2\n");
    let good = Invariant {
        clauses: vec![vec![fc_ts::Lit::new(1, true)]],
    };
    let make = BatSolver::new;
    let job = Job::default();
    assert_eq!(check_invariant(&t, 0, &good, &make, &job), Ok(()));
    // No clause: the bad literal is not excluded.
    let empty = Invariant::default();
    assert_eq!(
        check_invariant(&t, 0, &empty, &make, &job),
        Err(fc_ic3::InvariantError::NotSafe)
    );
    // "r": excludes the initial state.
    let wrong = Invariant {
        clauses: vec![vec![fc_ts::Lit::new(1, false)]],
    };
    assert_eq!(
        check_invariant(&t, 0, &wrong, &make, &job),
        Err(fc_ic3::InvariantError::InitNotIncluded)
    );
    // A literal that names no node.
    let odd = Invariant {
        clauses: vec![vec![fc_ts::Lit::new(9, true)]],
    };
    assert_eq!(
        check_invariant(&t, 0, &odd, &make, &job),
        Err(fc_ic3::InvariantError::NotANode)
    );
}

#[test]
fn the_invariant_check_refuses_a_step_that_leaves_the_invariant() {
    // r starts at 0 and becomes 1; bad is never true (constant), so "not r" is safe but not
    // inductive.
    let t = ts("aag 1 0 1 0 0 1\n2 1\n0\n");
    let inv = Invariant {
        clauses: vec![vec![fc_ts::Lit::new(1, true)]],
    };
    assert_eq!(
        check_invariant(&t, 0, &inv, &BatSolver::new, &Job::default()),
        Err(fc_ic3::InvariantError::NotInductive)
    );
}
