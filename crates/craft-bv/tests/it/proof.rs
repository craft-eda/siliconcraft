//! The check of an LRAT proof by `craft-lrat`: a true proof is accepted, a wrong one is refused with
//! `SBV0002`. The proofs are written here, so no external solver runs.

use craft_bv::cadical::{PROOF, check};

fn number(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// A step `a id clause 0 hints 0` of the binary form.
fn add(out: &mut Vec<u8>, id: u64, clause: &[i64], hints: &[u64]) {
    out.push(b'a');
    number(out, 2 * id);
    for &l in clause {
        number(out, 2 * l.unsigned_abs() + u64::from(l < 0));
    }
    out.push(0);
    for &h in hints {
        number(out, 2 * h);
    }
    out.push(0);
}

/// The four clauses over two variables that no assignment satisfies.
const SQUARE: &[u8] = b"1 2 0\n1 -2 0\n-1 2 0\n-1 -2 0\n";

fn square_proof(first: &[u64], last: &[u64]) -> Vec<u8> {
    let mut p = Vec::new();
    add(&mut p, 5, &[1], first);
    add(&mut p, 6, &[], last);
    p
}

fn refused(text: &[u8], units: &[i32], proof: &[u8], why: &str) {
    let e = check(text, 2, units, proof).unwrap_err();
    assert_eq!(e.code(), &PROOF);
    assert!(e.message.contains(why), "{}", e.message);
}

#[test]
fn a_true_proof_is_accepted() {
    check(SQUARE, 2, &[], square_proof(&[1, 2], &[5, 3, 4]).as_slice()).unwrap();
}

#[test]
fn the_assumptions_are_clauses_after_the_others() {
    // Clause 3 is the unit -1: 1 is false, so 2 follows from clause 1 and clause 2 fails.
    let mut p = Vec::new();
    add(&mut p, 4, &[], &[3, 1, 2]);
    check(b"1 2 0\n1 -2 0\n", 2, &[-1], p.as_slice()).unwrap();
    // Without the unit the same proof is refused.
    refused(b"1 2 0\n1 -2 0\n", &[], &p, "step 4");
}

#[test]
fn a_changed_hint_is_refused() {
    refused(SQUARE, &[], &square_proof(&[1, 3], &[5, 3, 4]), "step 5");
}

#[test]
fn a_proof_without_its_end_is_refused() {
    let mut p = Vec::new();
    add(&mut p, 5, &[1], &[1, 2]);
    refused(SQUARE, &[], &p, "without the empty clause");
}

#[test]
fn a_proof_for_other_clauses_is_refused() {
    refused(
        b"1 2 0\n1 -2 0\n-1 2 0\n-1 2 0\n",
        &[],
        &square_proof(&[1, 2], &[5, 3, 4]),
        "step 6",
    );
}

#[test]
fn a_rat_step_is_refused() {
    let mut p = Vec::new();
    p.push(b'a');
    number(&mut p, 10);
    number(&mut p, 2);
    p.push(0);
    number(&mut p, 3); // the hint -1
    p.push(0);
    refused(SQUARE, &[], &p, "RAT");
}

#[test]
fn text_that_is_not_a_proof_is_refused() {
    refused(SQUARE, &[], b"not a proof", "not binary LRAT");
}
