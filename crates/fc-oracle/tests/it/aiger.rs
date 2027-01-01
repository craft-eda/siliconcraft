//! The AIGER import checked against a reading of its own: `check_aig` reads `sc_aiger::Aig`
//! directly (AIGER 1.9 and Beyond: reset section 1, constraints section 3, justice and fairness
//! section 4), and its verdicts are compared with the search on `Ts::from_aig`.

use fc_oracle::{Limits, LiveVerdict, Report, Verdict, check, check_aig, generate};
use fc_ts::Ts;

type Summary = (Vec<Option<usize>>, Vec<bool>, bool);

fn summary(r: &Report) -> Summary {
    (
        r.safety
            .iter()
            .map(|v| match v {
                Verdict::Holds => None,
                Verdict::Fails { depth, .. } => Some(*depth),
            })
            .collect(),
        r.liveness
            .iter()
            .map(|v| matches!(v, LiveVerdict::Fails { .. }))
            .collect(),
        r.vacuous,
    )
}

fn via_ts(text: &str) -> Summary {
    let aig = sc_aiger::read(text.as_bytes(), "t.aag").expect("reads");
    let (ts, _) = Ts::from_aig(&aig).expect("converts");
    summary(&check(&ts, &Limits::default()).expect("checks"))
}

fn direct(text: &str) -> Summary {
    let aig = sc_aiger::read(text.as_bytes(), "t.aag").expect("reads");
    summary(&check_aig(&aig, &Limits::default()).expect("checks"))
}

/// Both readings, which must agree, and the answer.
fn both(text: &str) -> Summary {
    let (a, b) = (via_ts(text), direct(text));
    assert_eq!(a, b, "the import and the direct reading differ on\n{text}");
    a
}

#[test]
fn the_report_example_constraint_makes_the_bad_state_unreachable() {
    // Section 3 of the report: bad = latch, constraint = !input. The latch needs input = 1 to set.
    let with = "aag 5 1 1 0 3 1 1\n2\n4 10 0\n4\n3\n6 5 3\n8 4 2\n10 9 7\n";
    let (safe, _, _) = both(with);
    assert_eq!(
        safe,
        [None],
        "the constraint rules out every way to set the latch"
    );
    // The same without the constraint fails.
    let without = "aag 5 1 1 0 3 1\n2\n4 10 0\n4\n6 5 3\n8 4 2\n10 9 7\n";
    let (safe, _, _) = both(without);
    assert_eq!(safe, [Some(1)]);
}

#[test]
fn every_reset_form() {
    // A latch that keeps its value, bad when it is 1: reset 0 holds, reset 1 fails at depth 0,
    // uninitialised (the literal itself) fails at depth 0 as well.
    assert_eq!(both("aag 1 0 1 0 0 1\n2 2\n2\n").0, [None]);
    assert_eq!(both("aag 1 0 1 0 0 1\n2 2 1\n2\n").0, [Some(0)]);
    assert_eq!(both("aag 1 0 1 0 0 1\n2 2 2\n2\n").0, [Some(0)]);
}

#[test]
fn constraints_cut_a_path_and_a_dead_end_ends_it() {
    // A toggling latch, constraint = latch is 0. The first cycle is allowed; the next has the
    // latch on and is not, so a bad state at depth 1 is not reached, but one at depth 0 is.
    let toggle = |bad: &str| format!("aag 1 0 1 0 0 1 1\n2 3\n{bad}\n3\n");
    assert_eq!(
        both(&toggle("3")).0,
        [Some(0)],
        "bad = !latch holds at once"
    );
    assert_eq!(
        both(&toggle("2")).0,
        [None],
        "bad = latch needs a second allowed cycle"
    );
}

#[test]
fn justice_with_fairness() {
    // Latch toggles from 0; justice {latch}; fairness {!latch}: the loop makes both true
    // infinitely often, so the justice property fails. Fairness {false} rules every loop out.
    assert_eq!(both("aag 1 0 1 0 0 0 0 1 1\n2 3\n1\n2\n3\n").1, [true]);
    assert_eq!(both("aag 1 0 1 0 0 0 0 1 1\n2 3\n1\n2\n0\n").1, [false]);
}

#[test]
fn outputs_are_bad_states_only_without_bad_and_justice() {
    // One output that is the latch (it toggles from 0, so it is reached at depth 1).
    assert_eq!(both("aag 1 0 1 1 0\n2 3\n2\n").0, [Some(1)]);
    // With a bad-state property beside it, the output is not a property.
    assert_eq!(both("aag 1 0 1 1 0 1\n2 3\n2\n0\n").0, [None]);
    // With a justice property beside it, the output is not a property either.
    let (safe, live, _) = both("aag 1 0 1 1 0 0 0 1\n2 3\n2\n1\n2\n");
    assert!(safe.is_empty());
    assert_eq!(live, [true]);
}

#[test]
fn a_model_written_by_to_aig_means_the_same_in_the_direct_reading() {
    // to_aig and from_aig could flip the polarity of a constraint together and agree with each
    // other; the direct reading is a third opinion on the written file.
    let mut checked = 0;
    let mut with_assumptions = 0;
    for seed in 0..3000 {
        let g = generate(seed);
        let Ok(aig) = g.ts.to_aig() else { continue };
        let expected = summary(&check(&g.ts, &Limits::default()).expect("checks"));
        let got = summary(&check_aig(&aig, &Limits::default()).expect("checks"));
        assert_eq!(got, expected, "seed {seed}: the written model differs");
        checked += 1;
        with_assumptions += usize::from(!g.ts.assumptions().is_empty());
    }
    assert!(checked > 1500, "{checked}");
    assert!(with_assumptions > 500, "{with_assumptions}");
}

#[test]
fn the_import_means_the_same_as_the_direct_reading() {
    let mut checked = 0;
    for seed in 0..3000 {
        let g = generate(seed);
        let Ok(aig) = g.ts.to_aig() else { continue };
        let (ts, _) = Ts::from_aig(&aig).expect("converts");
        let a = summary(&check(&ts, &Limits::default()).expect("checks"));
        let b = summary(&check_aig(&aig, &Limits::default()).expect("checks"));
        assert_eq!(a, b, "seed {seed}");
        checked += 1;
    }
    assert!(checked > 1500);
}
