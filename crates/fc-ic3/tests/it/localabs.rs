//! Local abstraction of the transition relation and of the assumptions.

use fc_ic3::{Config, Limits};
use fc_oracle::generate;

use crate::common::{agree, bounds, cfg, run};
use crate::sweep::sweep_option;

fn trans() -> Config {
    Config {
        abs_trans: true,
        ..cfg()
    }
}

fn cst() -> Config {
    Config {
        abs_cst: true,
        ..cfg()
    }
}

#[test]
fn the_abstraction_of_the_transition_relation_agrees_with_the_oracle() {
    let s = sweep_option(0..1500, &trans(), |r| r.statistic.abs_refine);
    println!("abs_trans: {s:?}");
    assert_eq!(s.different, 0);
    assert!(s.holds > 300 && s.fails > 300, "{s:?}");
    // Runs where a path of the abstraction was refused and refined.
    assert!(s.effective > 100, "{s:?}");
}

#[test]
fn the_abstraction_of_the_assumptions_agrees_with_the_oracle() {
    let s = sweep_option(0..1500, &cst(), |r| r.statistic.abs_cex);
    println!("abs_cst: {s:?}");
    assert_eq!(s.different, 0);
    assert!(s.holds > 300 && s.fails > 300, "{s:?}");
    // The path of the abstraction is checked in the runs that reach an initial state.
    assert!(s.effective > 50, "{s:?}");
}

#[test]
fn the_abstraction_of_the_assumptions_refines_on_systems_with_assumptions() {
    let mut refined = 0;
    let mut with_assumptions = 0;
    for seed in 0..1500 {
        let g = generate(seed);
        if g.ts.assumptions().is_empty() {
            continue;
        }
        for k in 0..g.ts.safety().len() as u32 {
            let c = Config {
                property: k,
                ..cst()
            };
            let (_, r) = run(&g.ts, &c).unwrap();
            with_assumptions += 1;
            refined += u32::from(r.statistic.abs_refine > 0);
        }
    }
    println!("abs_cst: {refined} of {with_assumptions} runs with assumptions refined");
    assert!(refined > 5, "{refined} {with_assumptions}");
}

#[test]
fn both_abstractions_agree_with_the_oracle() {
    let c = Config {
        abs_cst: true,
        abs_trans: true,
        ..cfg()
    };
    let s = sweep_option(0..1500, &c, |r| r.statistic.abs_refine);
    println!("abs both: {s:?}");
    assert_eq!(s.different, 0);
    assert!(s.effective > 100, "{s:?}");
}

#[test]
fn the_abstractions_with_the_other_options() {
    for c in [
        Config {
            ctp: true,
            ..trans()
        },
        Config {
            ctg: false,
            ..trans()
        },
        Config {
            abs_trans: true,
            ..Config {
                self_check: true,
                ..Config::dynamic()
            }
        },
        Config {
            pred_prop: true,
            ..trans()
        },
        Config {
            pred_prop: true,
            abs_cst: true,
            abs_trans: true,
            ..cfg()
        },
        Config { seed: 5, ..cst() },
        Config {
            limits: Limits {
                renew_after: 1,
                ..bounds()
            },
            ..trans()
        },
    ] {
        let s = sweep_option(0..300, &c, |r| r.statistic.abs_cex);
        assert_eq!(s.different, 0, "{c:?}");
        assert!(s.effective > 5, "{c:?} {s:?}");
    }
}

#[test]
fn the_abstractions_give_the_same_result_twice() {
    for seed in 0..200 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            for c in [trans(), cst()] {
                let c = Config { property: k, ..c };
                let a = run(&g.ts, &c).unwrap();
                let b = run(&g.ts, &c).unwrap();
                assert_eq!(a.0, b.0, "seed {seed}");
                assert_eq!(a.1, b.1, "seed {seed}");
            }
        }
    }
}

#[test]
fn an_abstraction_and_internal_signals_do_not_go_together() {
    let g = generate(1);
    for c in [
        Config {
            inn: true,
            abs_trans: true,
            ..cfg()
        },
        Config {
            inn: true,
            abs_cst: true,
            ..cfg()
        },
    ] {
        assert!(matches!(run(&g.ts, &c), Err(fc_ic3::Ic3Error::BadInput(_))));
    }
}

/// A path of the abstraction may be longer than the one that is checked after it, and no allowed
/// path may reach its last cycle: the assumptions of the cycles after the checked path do not count.
#[test]
fn a_short_path_is_checked_after_a_long_one() {
    // A failure that was lost: the counterexample ends in a state with no allowed cycle after it.
    let mut limits = bounds();
    limits.renew_after = 1;
    let c = Config {
        ctg_max: 6,
        ctg_limit: 4,
        parent_lemma: false,
        seed: 4,
        property: 1,
        limits,
        ..cst()
    };
    assert_eq!(agree(&generate(21405).ts, 1, &c), Ok(false));
}
