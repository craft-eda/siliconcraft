//! The sweep merge: a point is merged only after its own claim holds, and only into the
//! claims that assume the invariant at the first step (`Safety`, `Inductive`). Each test is
//! a certificate that certifaiger rejects (see `agree`) and that a broken sweep would accept:
//! a merge without its claim, a point proved with its own merge, a merge in `Base` or in
//! `Transition`.

use sc_equiv_cert::aiger::{Aig, Lit, read};
use sc_equiv_cert::check::{Kind, Options, Report, check};

use crate::{Dpll, NoValues, ShortValues, fixture};

fn load(name: &str) -> Aig {
    read(std::fs::read(fixture(name)).unwrap().as_slice()).unwrap()
}

fn run(model: &str, witness: &str, points: &[(Lit, Lit)], threads: usize) -> Report {
    let o = Options {
        threads,
        chunk: 2,
        points,
        simulate: true,
        ..Options::default()
    };
    check(&load(model), &load(witness), &Dpll::default(), &o).unwrap()
}

/// The verdict with the sweep on (at 1 and 3 threads, with and without solver values, the
/// same report) and off.
fn kinds(model: &str, witness: &str, points: &[(Lit, Lit)]) -> Vec<Kind> {
    let one = run(model, witness, points, 1);
    assert_eq!(one, run(model, witness, points, 3), "{model} {witness}");
    let o = Options {
        chunk: 2,
        points,
        simulate: true,
        ..Options::default()
    };
    let split = check(&load(model), &load(witness), &NoValues::default(), &o).unwrap();
    assert_eq!(one.failed, split.failed, "{model} {witness}: halves");
    assert_eq!(
        one.stats.merged, split.stats.merged,
        "{model} {witness}: halves"
    );
    let off = Options {
        sweep: false,
        ..Options::default()
    };
    let r_off = check(&load(model), &load(witness), &Dpll::default(), &off).unwrap();
    assert_eq!(
        one.failed, r_off.failed,
        "{model} {witness}: sweep on and off"
    );
    one.failed_kinds()
}

/// The simulation proposes d = c, which holds in every run from reset but not in every
/// state of the invariant "a = b". Merged without its claim (or proved with its own merge)
/// it would make the invariant inductive.
#[test]
fn a_point_that_the_invariant_does_not_imply_is_not_merged() {
    let r = run("sweep-model.aag", "sweep-model.aag", &[], 1);
    assert_eq!(r.failed_kinds(), vec![Kind::Inductive]);
    // The simulation proposes b = a (the invariant itself, merged) and d = c (not merged).
    assert_eq!((r.stats.points, r.stats.merged), (2, 1));
    assert_eq!(
        kinds("sweep-model.aag", "sweep-model.aag", &[]),
        vec![Kind::Inductive]
    );
}

/// With the lemma c = d the point d = c is proved and merged, and the invariant is accepted.
#[test]
fn a_proved_point_is_merged() {
    let r = run("sweep-model.aag", "sweep-witness.aag", &[], 1);
    assert!(r.accepted(), "{:?}", r.failed);
    assert_eq!((r.stats.points, r.stats.merged), (2, 2));
    assert_eq!(
        kinds("sweep-model.aag", "sweep-witness.aag", &[]),
        Vec::<Kind>::new()
    );
}

/// A wrong hint (c = i, an input) only costs its claim.
#[test]
fn a_wrong_hint_cannot_accept() {
    // Literals: i = 2, a = 4, b = 6, c = 8.
    let hint = [(8, 2)];
    let r = run("hint-model.aag", "hint-model.aag", &hint, 1);
    assert_eq!(r.failed_kinds(), vec![Kind::Inductive]);
    assert_eq!(
        kinds("hint-model.aag", "hint-model.aag", &hint),
        vec![Kind::Inductive]
    );
}

/// A true hint (b = a holds in every state of the invariant "a = b") is merged, but not
/// into `Base`: the reset state is not a state of the invariant.
#[test]
fn a_merge_does_not_reach_base() {
    let hint = [(4, 2)];
    let r = run("merge-model.aag", "merge-model.aag", &hint, 1);
    assert!(r.stats.merged >= 1);
    assert_eq!(r.failed_kinds(), vec![Kind::Base]);
    assert_eq!(
        kinds("merge-model.aag", "merge-model.aag", &hint),
        vec![Kind::Base]
    );
}

/// Nor into `Transition`, which holds over every state.
#[test]
fn a_merge_does_not_reach_transition() {
    let hint = [(4, 2)];
    let r = run("pair-model.aag", "pair-transition.aag", &hint, 1);
    assert!(r.stats.merged >= 1);
    assert_eq!(r.failed_kinds(), vec![Kind::Transition]);
    assert_eq!(
        kinds("pair-model.aag", "pair-transition.aag", &hint),
        vec![Kind::Transition]
    );
}

/// Hints out of range or towards the variable itself are not candidates.
#[test]
fn malformed_hints_are_not_candidates() {
    let hint = [(1000, 2), (4, 5), (4, 4)];
    let r = run("hint-model.aag", "hint-model.aag", &hint, 1);
    let plain = run("hint-model.aag", "hint-model.aag", &[], 1);
    assert_eq!(r.stats.points, plain.stats.points);
    assert_eq!(r.failed, plain.failed);
}

/// The hints of `cut-model.aag` (see the fixture README): true points in three waves (a
/// constant one, a chain `u = !v`, `v = r` and two classes) and wrong points that a broken
/// cut would prove.
pub const CUT_HINTS: [(Lit, Lit); 8] = [
    (2, 0),   // c = 0
    (8, 4),   // v = r
    (12, 9),  // u = !v
    (16, 14), // z = p
    (28, 0),  // w = 0
    (28, 4),  // w = r (wrong)
    (24, 0),  // h = 0 (wrong)
    (32, 0),  // y = 0 (wrong)
];

fn hinted(model: &str, hints: &[(Lit, Lit)], threads: usize) -> Report {
    let o = Options {
        threads,
        chunk: 2,
        points: hints,
        ..Options::default()
    };
    check(&load(model), &load(model), &Dpll::default(), &o).unwrap()
}

/// A point claim after earlier merges cuts each class to one free variable with the
/// polarity of its chain, a constant class to its constant, and the root of a class too.
/// A wrong polarity would prove `w = r` (and accept `k`), swapped constants `h = 0` (and
/// accept `f`), one variable for two classes `y = 0` (and accept `m`); a root that is not
/// cut leaves `w = 0` unproved.
#[test]
fn a_cut_keeps_polarity_constants_and_classes() {
    let r = hinted("cut-model.aag", &CUT_HINTS, 1);
    let failed: Vec<(Kind, u32)> = r.failed.iter().map(|c| (c.kind, c.index)).collect();
    // Properties f, k and m (1, 2, 3) are not inductive.
    assert_eq!(
        failed,
        vec![
            (Kind::Inductive, 1),
            (Kind::Inductive, 2),
            (Kind::Inductive, 3)
        ]
    );
    // c, v, u, z and w (by w = 0) are merged.
    assert_eq!((r.stats.points, r.stats.merged), (8, 5));
    assert_eq!(r, hinted("cut-model.aag", &CUT_HINTS, 3));
    let o = Options {
        chunk: 2,
        points: &CUT_HINTS,
        ..Options::default()
    };
    let m = load("cut-model.aag");
    let halves = check(&m, &m, &NoValues::default(), &o).unwrap();
    assert_eq!(halves.failed, r.failed);
    assert_eq!(halves.stats.merged, 5);
    let off = Options {
        sweep: false,
        ..Options::default()
    };
    assert_eq!(
        check(&m, &m, &Dpll::default(), &off).unwrap().failed,
        r.failed
    );
}

/// The hint of `closure-model.aag`: g = r.
pub const CLOSURE_HINT: [(Lit, Lit); 1] = [(12, 10)];

/// The closure retry, the only path that rejects, uses no merge. The proved gate point
/// `g = r` reads `d`, whose property is outside the closure of the claim of `e`; with the
/// merge the retry would fail a claim that holds (certifaiger accepts, see `agree`).
#[test]
fn the_closure_retry_uses_no_merge() {
    let r = hinted("closure-model.aag", &CLOSURE_HINT, 1);
    assert!(r.accepted(), "{:?}", r.failed);
    assert_eq!(r.stats.merged, 1);
    assert!(r.stats.closure_calls >= 1, "{:?}", r.stats);
}

/// Solver values for fewer points than the call has are not used: a point without a value
/// is not merged unless its claim holds. The wrong point h = 0 comes first in its wave, so
/// the one value given is of a point that differs; the wrong y = 0 later in the wave must
/// still be refuted.
#[test]
fn short_solver_values_do_not_merge() {
    let hints = [
        (2, 0),
        (8, 4),
        (24, 0),
        (12, 9),
        (16, 14),
        (28, 0),
        (28, 4),
        (32, 0),
    ];
    let o = Options {
        chunk: 64,
        points: &hints,
        ..Options::default()
    };
    let m = load("cut-model.aag");
    let r = check(&m, &m, &ShortValues::default(), &o).unwrap();
    let failed: Vec<(Kind, u32)> = r.failed.iter().map(|c| (c.kind, c.index)).collect();
    assert_eq!(
        failed,
        vec![
            (Kind::Inductive, 1),
            (Kind::Inductive, 2),
            (Kind::Inductive, 3)
        ]
    );
    assert_eq!(r.stats.merged, 5);
}
