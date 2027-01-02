//! The predicate property.

use fc_ic3::{Config, Limits};
use fc_oracle::generate;
use fc_ts::Outcome;

use crate::common::{bounds, cfg, run};
use crate::sweep::sweep_option;

fn on() -> Config {
    Config {
        pred_prop: true,
        ..cfg()
    }
}

#[test]
fn the_predicate_property_agrees_with_the_oracle() {
    let s = sweep_option(0..1500, &on(), |r| r.statistic.pred_bad);
    println!("pred_prop: {s:?}");
    assert_eq!(s.different, 0);
    assert!(s.holds > 300 && s.fails > 300, "{s:?}");
    assert!(s.effective > 100, "{s:?}");
}

#[test]
fn the_predicate_property_with_the_other_options() {
    for c in [
        Config { ctp: true, ..on() },
        Config { ctg: false, ..on() },
        Config {
            pred_prop: true,
            ..Config {
                self_check: true,
                ..Config::dynamic()
            }
        },
        Config {
            parent_lemma: false,
            ..on()
        },
        Config { seed: 5, ..on() },
        Config {
            limits: Limits {
                renew_after: 1,
                ..bounds()
            },
            ..on()
        },
    ] {
        let s = sweep_option(0..300, &c, |r| r.statistic.pred_bad);
        assert_eq!(s.different, 0, "{c:?}");
        assert!(s.effective > 10, "{s:?}");
    }
}

#[test]
fn the_predicate_property_gives_the_same_result_twice() {
    for seed in 0..200 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            let c = Config {
                property: k,
                ..on()
            };
            let a = run(&g.ts, &c).unwrap();
            let b = run(&g.ts, &c).unwrap();
            assert_eq!(a.0, b.0, "seed {seed}");
            assert_eq!(a.1, b.1, "seed {seed}");
        }
    }
}

/// A bad literal that is true in an initial state is found by the base query, in one cycle; a
/// bad literal that is true one cycle later is found by the query with the unrolling, in two.
#[test]
fn the_base_query_and_the_unrolled_query_find_the_shortest_failures() {
    let ts = |text: &str| {
        let aig = sc_aiger::read(text.as_bytes(), "t.aag").expect("parse");
        fc_ts::Ts::from_aig(&aig).expect("a system").0
    };
    // A latch that starts at 1: bad at once.
    let (out, r) = run(&ts("aag 1 0 1 0 0 1\n2 2 1\n2\n"), &on()).unwrap();
    let Outcome::Fails(t) = out else {
        panic!("fails")
    };
    assert_eq!(t.cycles(), 1);
    assert_eq!(r.statistic.pred_bad, 0);
    // A toggle that starts at 0: bad after one cycle.
    let (out, r) = run(&ts("aag 1 0 1 0 0 1\n2 3\n2\n"), &on()).unwrap();
    let Outcome::Fails(t) = out else {
        panic!("fails")
    };
    assert_eq!(t.cycles(), 2);
    assert_eq!(r.statistic.pred_bad, 1);
}

#[test]
fn internal_signals_and_the_predicate_property_do_not_go_together() {
    let g = generate(1);
    let c = Config {
        inn: true,
        pred_prop: true,
        ..cfg()
    };
    assert!(matches!(run(&g.ts, &c), Err(fc_ic3::Ic3Error::BadInput(_))));
}
