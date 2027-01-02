//! The options of the engine, and its limits.

use fc_ic3::{Config, Limits};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::Outcome;

use crate::common::{cfg, run};
use crate::random::sweep;

#[test]
fn the_options_agree_with_the_oracle() {
    let variants = [
        (
            "no ctg",
            Config {
                ctg: false,
                ..cfg()
            },
        ),
        ("ctp", Config { ctp: true, ..cfg() }),
        (
            "dynamic",
            Config {
                self_check: true,
                ..Config::dynamic()
            },
        ),
        (
            "no parent lemma",
            Config {
                parent_lemma: false,
                ..cfg()
            },
        ),
        (
            "no drop po",
            Config {
                drop_po: false,
                ..cfg()
            },
        ),
        (
            "ctg 6 and limit 3",
            Config {
                ctg_max: 6,
                ctg_limit: 3,
                ..cfg()
            },
        ),
        (
            "solver renewed at once",
            Config {
                limits: Limits {
                    renew_after: 1,
                    ..crate::common::bounds()
                },
                ..cfg()
            },
        ),
        ("seed 7", Config { seed: 7, ..cfg() }),
        ("seed 99", Config { seed: 99, ..cfg() }),
    ];
    for (name, c) in variants {
        let (holds, fails) = sweep(0..400, &c);
        println!("{name}: {holds} hold, {fails} fail");
        assert!(holds > 0 && fails > 0, "{name}");
    }
}

#[test]
fn a_limit_of_queries_gives_unknown_with_a_sound_bound() {
    let mut unknown = 0;
    for seed in 0..300 {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for k in 0..g.ts.safety().len() {
            let c = Config {
                property: k as u32,
                limits: Limits {
                    max_queries: Some(30),
                    ..crate::common::bounds()
                },
                ..cfg()
            };
            let (out, r) = run(&g.ts, &c).unwrap();
            assert!(r.queries <= 30, "{r:?}");
            if let Outcome::Unknown { bound } = out {
                unknown += 1;
                if let (Some(b), Verdict::Fails { depth, .. }) = (bound, &rep.safety[k]) {
                    assert!(*depth > b, "seed {seed}: bound {b}, least depth {depth}");
                }
            }
        }
    }
    assert!(unknown > 20, "{unknown}");
}

#[test]
fn a_limit_of_frames_stops_at_the_bound() {
    let mut bounded = 0;
    for seed in 0..300 {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for k in 0..g.ts.safety().len() {
            let c = Config {
                property: k as u32,
                limits: Limits {
                    max_frames: Some(2),
                    ..crate::common::bounds()
                },
                ..cfg()
            };
            let (out, _) = run(&g.ts, &c).unwrap();
            if let Outcome::Unknown { bound: Some(b) } = out {
                bounded += 1;
                assert_eq!(b, 2);
                if let Verdict::Fails { depth, .. } = &rep.safety[k] {
                    assert!(*depth > 2, "seed {seed}");
                }
            }
        }
    }
    assert!(bounded > 10, "{bounded}");
}

/// The run stops with the last frame that it may have before a failure of depth `d`: the bound is
/// `d - 1` and not one more, with each option.
#[test]
fn the_bound_just_before_a_failure_is_sharp_with_each_option() {
    let on = |f: fn(&mut Config)| {
        let mut c = cfg();
        f(&mut c);
        c
    };
    let variants = [
        ("default", on(|_| {})),
        ("inn", on(|c| c.inn = true)),
        ("pred_prop", on(|c| c.pred_prop = true)),
        ("abs_trans", on(|c| c.abs_trans = true)),
        ("abs_cst", on(|c| c.abs_cst = true)),
        (
            "pred_prop with both abstractions",
            on(|c| (c.pred_prop, c.abs_trans, c.abs_cst) = (true, true, true)),
        ),
    ];
    for (name, base) in variants {
        let mut bounded = 0;
        for seed in 0..400 {
            let ts = generate(seed).ts;
            let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
            for (k, want) in rep.safety.iter().enumerate() {
                let Verdict::Fails { depth, .. } = *want else {
                    continue;
                };
                // Frame `i` clears depth `i`, and depth `i + 1` with the predicate property.
                let Some(last) = depth.checked_sub(1 + usize::from(base.pred_prop)) else {
                    continue;
                };
                let mut c = base.clone();
                c.property = k as u32;
                c.limits.max_frames = Some(last);
                // A path longer than the count of frames may be found first.
                if let Outcome::Unknown { bound } = run(&ts, &c).unwrap().0 {
                    bounded += 1;
                    assert_eq!(bound, Some(depth - 1), "{name}, seed {seed} property {k}");
                }
            }
        }
        assert!(bounded > 20, "{name}: {bounded}");
    }
}

#[test]
fn a_limit_of_conflicts_is_a_limit_of_work() {
    let mut stopped = 0;
    for seed in 0..100 {
        let g = generate(seed);
        if g.ts.safety().is_empty() {
            continue;
        }
        let c = Config {
            limits: Limits {
                max_conflicts: Some(0),
                conflicts_per_query: Some(0),
                ..crate::common::bounds()
            },
            ..cfg()
        };
        let (out, _) = run(&g.ts, &c).unwrap();
        if matches!(out, Outcome::Unknown { .. }) {
            stopped += 1;
        }
    }
    assert!(stopped > 0);
}
