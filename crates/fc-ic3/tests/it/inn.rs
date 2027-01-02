//! Internal signals.

use fc_ic3::Config;
use fc_oracle::generate;

use crate::common::{cfg, run};
use crate::sweep::sweep_option;

fn on() -> Config {
    Config { inn: true, ..cfg() }
}

#[test]
fn internal_signals_agree_with_the_oracle() {
    let s = sweep_option(0..1500, &on(), |r| r.statistic.inn_lits);
    println!("inn: {s:?}");
    assert_eq!(s.different, 0);
    assert!(s.holds > 300 && s.fails > 300, "{s:?}");
    // The lemmas of many runs have a literal over an internal signal.
    assert!(s.effective > 100, "{s:?}");
}

#[test]
fn internal_signals_with_the_other_options() {
    for c in [
        Config { ctp: true, ..on() },
        Config { ctg: false, ..on() },
        Config {
            self_check: true,
            ..Config {
                inn: true,
                ..Config::dynamic()
            }
        },
        Config {
            parent_lemma: false,
            ..on()
        },
        Config { seed: 5, ..on() },
    ] {
        let s = sweep_option(0..300, &c, |r| r.statistic.inn_lits);
        assert_eq!(s.different, 0, "{c:?}");
        assert!(s.effective > 10, "{s:?}");
    }
}

#[test]
fn internal_signals_give_the_same_result_twice() {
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

#[test]
fn a_run_with_internal_signals_counts_them() {
    let mut with = 0;
    for seed in 0..100 {
        let g = generate(seed);
        if g.ts.safety().is_empty() {
            continue;
        }
        let (_, r) = run(&g.ts, &on()).unwrap();
        if r.statistic.num_inn > 0 {
            with += 1;
        }
        let (_, off) = run(&g.ts, &cfg()).unwrap();
        assert_eq!(off.statistic.num_inn, 0);
        assert_eq!(off.statistic.inn_lits, 0);
    }
    assert!(with > 50, "{with}");
}
