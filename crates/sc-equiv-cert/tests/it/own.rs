//! The own split checker with an in-process solver, against the verdicts the pinned
//! certifaiger gave on the same pairs (recorded in `tests/fixtures/*.stdout` and
//! `sc-equiv-search/tests/fixtures/cert/*.check.txt`).

use std::path::Path;

use sc_equiv_cert::aiger::{Aig, read};
use sc_equiv_cert::check::{CheckError, Claim, Kind, Options, Report, check};

use crate::{Dpll, fixture, repo};

fn load(p: &Path) -> Aig {
    read(std::fs::read(p).unwrap().as_slice()).unwrap()
}

pub fn own(model: &Path, witness: &Path, opts: &Options<'_>) -> Result<Report, CheckError> {
    check(&load(model), &load(witness), &Dpll::default(), opts)
}

fn kinds(model: &str, witness: &str) -> Vec<Kind> {
    let mut out = None;
    // The verdict must not depend on the chunk size, the thread count or the shortcut.
    for (threads, chunk, structural, sweep) in [
        (1, 64, true, true),
        (3, 1, false, false),
        (2, 2, true, true),
        (1, 64, true, false),
    ] {
        let o = Options {
            threads,
            chunk,
            structural,
            sweep,
            ..Options::default()
        };
        let r = own(&fixture(model), &fixture(witness), &o).unwrap();
        let k = r.failed_kinds();
        if let Some(prev) = &out {
            assert_eq!(
                prev, &k,
                "{model} {witness} threads {threads} chunk {chunk}"
            );
        }
        out = Some(k);
    }
    out.unwrap()
}

#[test]
fn recorded_verdicts_of_certifaiger() {
    use Kind::{Base, Inductive, Safety, Transition};
    assert_eq!(kinds("model.aag", "witness.aag"), vec![]);
    assert_eq!(kinds("comb-model.aag", "comb-witness.aag"), vec![]);
    assert_eq!(kinds("model.aag", "forged.aag"), vec![Safety]);
    assert_eq!(kinds("model.aag", "transition.aag"), vec![Transition]);
    assert_eq!(kinds("model.aag", "base.aag"), vec![Base]);
    assert_eq!(
        kinds("model.aag", "several.aag"),
        vec![Safety, Base, Inductive]
    );
    assert_eq!(kinds("ind-model.aag", "ind-witness.aag"), vec![Inductive]);
}

#[test]
fn search_certificates_are_accepted() {
    for name in ["two_counters", "x_miter", "x_cover_pair", "x_cover_triple"] {
        let d = repo("crates/sc-equiv-search/tests/fixtures/cert");
        let m = d.join(format!("{name}.model.aag"));
        let w = d.join(format!("{name}.witness.aag"));
        for threads in [1, 4] {
            let o = Options {
                threads,
                ..Options::default()
            };
            let r = own(&m, &w, &o).unwrap();
            assert!(r.accepted(), "{name}: {:?}", r.failed);
        }
    }
}

/// A flipped reset of a shared witness latch fails `Reset` (and only for that latch).
#[test]
fn flipped_reset_is_rejected() {
    let d = repo("crates/sc-equiv-search/tests/fixtures/cert");
    let m = load(&d.join("two_counters.model.aag"));
    let mut w = load(&d.join("two_counters.witness.aag"));
    // Latch 0 of the witness has reset 1 (`first`); make it 0.
    assert_eq!(w.latches[0].reset, 1);
    w.latches[0].reset = 0;
    let r = check(&m, &w, &Dpll::default(), &Options::default()).unwrap();
    assert!(r.failed.contains(&Claim {
        kind: Kind::Reset,
        index: 0
    }));
}

/// A wrong next state of a witness latch fails `Transition` for that latch.
#[test]
fn wrong_witness_latch_is_rejected() {
    let d = repo("crates/sc-equiv-search/tests/fixtures/cert");
    let m = load(&d.join("two_counters.model.aag"));
    let mut w = load(&d.join("two_counters.witness.aag"));
    w.latches[2].next ^= 1;
    // Without the shortcut the wrong claim shares a chunk with correct ones, so the claim by
    // claim recheck of a satisfiable chunk must name it.
    for structural in [true, false] {
        let o = Options {
            structural,
            ..Options::default()
        };
        let r = check(&m, &w, &Dpll::default(), &o).unwrap();
        let trans: Vec<Claim> = r
            .failed
            .iter()
            .copied()
            .filter(|c| c.kind == Kind::Transition)
            .collect();
        assert_eq!(
            trans,
            vec![Claim {
                kind: Kind::Transition,
                index: 2
            }],
            "structural {structural}"
        );
    }
}

/// Dropping every lemma but the model's bads leaves an invariant that is not inductive.
#[test]
fn dropped_lemmas_are_rejected() {
    let d = repo("crates/sc-equiv-search/tests/fixtures/cert");
    let m = load(&d.join("two_counters.model.aag"));
    let mut w = load(&d.join("two_counters.witness.aag"));
    w.props.truncate(m.props.len());
    let r = check(&m, &w, &Dpll::default(), &Options::default()).unwrap();
    assert_eq!(r.failed_kinds(), vec![Kind::Inductive]);
}

#[test]
fn mappings_that_are_not_input_or_latch_pairs_are_refused() {
    let m = load(&fixture("model.aag"));
    let w = load(&fixture("witness.aag"));
    // A gate, a negated literal, a literal mapped twice, and a malformed comment.
    for pairs in [vec![(6, 4)], vec![(5, 4)], vec![(4, 4), (2, 4)]] {
        let mut x = w.clone();
        x.comment_map = Some(Some(pairs.clone()));
        assert_eq!(
            check(&m, &x, &Dpll::default(), &Options::default()),
            Err(CheckError::Mapping),
            "{pairs:?}"
        );
    }
    let mut x = w.clone();
    x.comment_map = Some(None);
    assert_eq!(
        check(&m, &x, &Dpll::default(), &Options::default()),
        Err(CheckError::Mapping)
    );
}

/// A mapping replaces the default one: the witness latch mapped to the model input makes
/// `Transition` fail; mapped to the model latch the pair is accepted; an empty `MAPPING`
/// shares nothing, so the witness invariant alone must imply the model property.
#[test]
fn mappings_replace_the_default() {
    let m = load(&fixture("model.aag"));
    let w = load(&fixture("witness.aag"));
    let run = |pairs: Vec<(u32, u32)>| {
        let mut x = w.clone();
        x.comment_map = Some(Some(pairs));
        check(&m, &x, &Dpll::default(), &Options::default())
            .unwrap()
            .failed_kinds()
    };
    assert_eq!(run(vec![(2, 2), (4, 4)]), vec![]);
    assert_eq!(run(vec![(4, 2), (2, 4)]).first(), Some(&Kind::Reset));
    assert!(run(vec![(4, 2), (2, 4)]).contains(&Kind::Transition));
    assert_eq!(run(vec![]), vec![Kind::Safety]);
    let mut x = w.clone();
    x.symbol_map = vec![(2, 2), (4, 4)];
    assert!(
        check(&m, &x, &Dpll::default(), &Options::default())
            .unwrap()
            .accepted()
    );
}

#[test]
fn the_structural_shortcut_saves_calls() {
    let d = repo("crates/sc-equiv-search/tests/fixtures/cert");
    let m = load(&d.join("two_counters.model.aag"));
    let w = load(&d.join("two_counters.witness.aag"));
    let on = check(&m, &w, &Dpll::default(), &Options::default()).unwrap();
    let off = Options {
        structural: false,
        ..Options::default()
    };
    let off = check(&m, &w, &Dpll::default(), &off).unwrap();
    assert_eq!(on.stats.structural, 5);
    assert_eq!(off.stats.structural, 0);
    assert!(on.accepted() && off.accepted());
}

#[test]
fn a_cancelled_check_does_not_decide() {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let o = Options {
        cancel: Some(&flag),
        ..Options::default()
    };
    assert_eq!(
        own(&fixture("model.aag"), &fixture("witness.aag"), &o),
        Err(CheckError::Cancelled)
    );
}

#[test]
fn an_intervention_mapping_is_refused() {
    let m = load(&fixture("model.aag"));
    let mut w = load(&fixture("witness.aag"));
    w.intervention = true;
    assert_eq!(
        check(&m, &w, &Dpll::default(), &Options::default()),
        Err(CheckError::Mapping)
    );
}

/// A binary header with two billion inputs (they have no lines) does not make the checker
/// allocate by that count.
#[test]
fn a_large_input_count_allocates_nothing_by_it() {
    let m = read(&b"aig 2000000000 2000000000 0 0 0\n"[..]).unwrap();
    let w = read(&b"aig 2000000000 2000000000 0 0 0\n"[..]).unwrap();
    let r = check(&m, &w, &Dpll::default(), &Options::default()).unwrap();
    assert!(r.accepted());
    assert!(r.stats.model_bytes < 1 << 20);
}
