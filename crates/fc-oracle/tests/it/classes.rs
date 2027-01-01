//! The generator covers the shapes that engines get wrong: each class is counted, and a change
//! that reads the system wrongly must change a verdict on many systems.

use fc_oracle::mutant::{Change, mutate};
use fc_oracle::{Limits, Verdict, check, generate};
use fc_ts::{Cone, Init, Roots, Ts};

const SEEDS: u64 = 3000;

fn depths(ts: &Ts) -> Vec<Option<usize>> {
    check(ts, &Limits::default())
        .expect("small")
        .safety
        .iter()
        .map(|v| match v {
            Verdict::Holds => None,
            Verdict::Fails { depth, .. } => Some(*depth),
        })
        .collect()
}

#[test]
fn the_classes_are_many() {
    let mut deep = 0; // a failure at depth 3 or more
    let mut deep_with_assumption = 0;
    let mut lit_init_deep = 0;
    let mut free_init_deep = 0;
    let mut several_assumptions = 0;
    let mut assume_only_reg = 0;
    let mut assume_only_reg_changes_verdict = 0;
    let mut mixed = 0;
    for seed in 0..SEEDS {
        let g = generate(seed);
        let ts = &g.ts;
        let d = depths(ts);
        let worst = d.iter().flatten().copied().max();
        let has_lit = ts.reg_inits().iter().any(|i| matches!(i, Init::Lit(_)));
        let has_free = ts.reg_inits().iter().any(|i| matches!(i, Init::Free));
        if worst.is_some_and(|w| w >= 3) {
            deep += 1;
            deep_with_assumption += usize::from(!ts.assumptions().is_empty());
        }
        if worst.is_some_and(|w| w >= 2) {
            lit_init_deep += usize::from(has_lit);
            free_init_deep += usize::from(has_free);
        }
        several_assumptions += usize::from(ts.assumptions().len() > 1);
        mixed += usize::from(d.iter().any(Option::is_some) && d.iter().any(Option::is_none));
        // A register that only an assumption reads.
        if !ts.assumptions().is_empty() && !ts.safety().is_empty() {
            let all: Vec<u32> = (0..ts.safety().len() as u32).collect();
            let with = Cone::of(
                ts,
                &Roots {
                    safety: all,
                    justice: vec![],
                },
            )
            .expect("cone");
            // The cone of the properties alone is the cone without assumptions: the mutant that
            // drops them has it.
            let bare = mutate(ts, Change::DropAssumptions);
            let all: Vec<u32> = (0..bare.safety().len() as u32).collect();
            let without = Cone::of(
                &bare,
                &Roots {
                    safety: all,
                    justice: vec![],
                },
            )
            .expect("cone");
            if with.reg_indices().count() > without.reg_indices().count() {
                assume_only_reg += 1;
                assume_only_reg_changes_verdict += usize::from(depths(&bare) != d);
            }
        }
    }
    assert!(deep >= 400, "deep failures: {deep}");
    assert!(
        deep_with_assumption >= 130,
        "deep failures with an assumption: {deep_with_assumption}"
    );
    assert!(
        lit_init_deep >= 120,
        "literal init with depth: {lit_init_deep}"
    );
    assert!(
        free_init_deep >= 160,
        "free init with depth: {free_init_deep}"
    );
    assert!(
        several_assumptions >= 200,
        "several assumptions: {several_assumptions}"
    );
    assert!(
        assume_only_reg >= 150,
        "assumption-only registers: {assume_only_reg}"
    );
    assert!(
        assume_only_reg_changes_verdict >= 130,
        "an assumption-only register changes a verdict: {assume_only_reg_changes_verdict}"
    );
    assert!(mixed >= 190, "properties with mixed verdicts: {mixed}");
}

#[test]
fn wrong_readings_change_verdicts_on_many_systems() {
    let changes = [
        (Change::DropAssumptions, 330),
        (Change::NegateAssumptions, 390),
        (Change::FreeAsZero, 190),
        (Change::LitAsFree, 140),
        (Change::LitAsZero, 110),
    ];
    let mut counts = [0usize; 5];
    for seed in 0..SEEDS {
        let ts = generate(seed).ts;
        let d = depths(&ts);
        for (slot, (c, _)) in counts.iter_mut().zip(&changes) {
            *slot += usize::from(depths(&mutate(&ts, *c)) != d);
        }
    }
    for ((c, least), n) in changes.iter().zip(counts) {
        assert!(
            n >= *least,
            "{c:?} changes a verdict on {n} systems, wanted {least}"
        );
    }
}
