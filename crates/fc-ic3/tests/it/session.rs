//! More than one call of `Ic3::check`, and lemmas from outside between the calls.

use std::collections::BTreeSet;

use fc_ic3::{Config, Ic3, Limits};
use fc_oracle::{Limits as OracleLimits, Rng, Verdict, generate};
use fc_ts::{Lit, Outcome, Ts};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::common::{bounds, cfg};

/// The states that allowed paths reach, one step after the initial states at least included.
pub(crate) fn reached(ts: &Ts) -> BTreeSet<Vec<bool>> {
    let n = ts.num_regs();
    let mut todo: Vec<Vec<bool>> = (0..1u32 << n)
        .map(|s| (0..n).map(|i| s >> i & 1 == 1).collect::<Vec<bool>>())
        .filter(|s| {
            let forced = ts.forced_init(s).unwrap();
            forced.iter().zip(s).all(|(f, v)| f.is_none_or(|f| f == *v))
        })
        .collect();
    let mut seen: BTreeSet<Vec<bool>> = todo.iter().cloned().collect();
    while let Some(s) = todo.pop() {
        for x in 0..1u32 << ts.num_inputs() {
            let inputs: Vec<bool> = (0..ts.num_inputs()).map(|i| x >> i & 1 == 1).collect();
            let mut values = Vec::new();
            ts.eval(&s, &inputs, &mut values).unwrap();
            let next = ts.next_state(&values);
            if ts.allowed(&values) && seen.insert(next.clone()) {
                todo.push(next);
            }
        }
    }
    seen
}

/// Calls `check` until it knows, one more frame each time, with `between` after each call.
pub(crate) fn step_by_step(
    ts: &Ts,
    conf: &Config,
    want: &Verdict,
    what: &str,
    mut between: impl FnMut(&mut Ic3<BatSolver>),
) {
    let mut ic3 = Ic3::new(ts, conf, BatSolver::new, &Job::default()).unwrap();
    for call in 0..300 {
        let out = ic3
            .check()
            .unwrap_or_else(|e| panic!("{what} call {call}: {e}"));
        match (&out, want) {
            (Outcome::Holds(_), Verdict::Holds) | (Outcome::Fails(_), Verdict::Fails { .. }) => {
                return;
            }
            (Outcome::Unknown { bound }, _) => {
                if let (Some(b), Verdict::Fails { depth, .. }) = (bound, want) {
                    assert!(depth > b, "{what}: bound {b}, least depth {depth}");
                }
                between(&mut ic3);
            }
            _ => panic!("{what}: {out:?} but {want:?}"),
        }
    }
    panic!("{what}: no answer");
}

pub(crate) fn each_property(
    seeds: std::ops::Range<u64>,
    mut f: impl FnMut(u64, &Ts, u32, &Verdict),
) {
    for seed in seeds {
        let ts = generate(seed).ts;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            f(seed, &ts, k as u32, want);
        }
    }
}

#[test]
fn a_run_goes_on_after_a_limit_of_frames() {
    each_property(0..800, |seed, ts, k, want| {
        let conf = Config {
            property: k,
            limits: Limits {
                max_frames: Some(0),
                ..bounds()
            },
            ..cfg()
        };
        step_by_step(
            ts,
            &conf,
            want,
            &format!("seed {seed} property {k}"),
            |_| {},
        );
    });
}

#[test]
fn a_lemma_from_outside_does_not_change_an_answer() {
    // Clauses that every reached state satisfies, and some that are false. A true clause need not
    // be relative inductive, and a false one must not hide a failure.
    let (mut taken, mut refused) = (0, 0);
    each_property(0..1500, |seed, ts, k, want| {
        let states = reached(ts);
        let conf = Config {
            property: k,
            limits: Limits {
                max_frames: Some(0),
                ..bounds()
            },
            ..cfg()
        };
        let mut rng = Rng::new(seed);
        step_by_step(
            ts,
            &conf,
            want,
            &format!("seed {seed} property {k}"),
            |ic3| {
                for _ in 0..4 {
                    let clause: Vec<Lit> = (0..rng.range(1, 4))
                        .map(|_| Lit::new(ts.reg_node(rng.below(ts.num_regs())), rng.chance(50)))
                        .collect();
                    let holds = |s: &Vec<bool>| {
                        clause
                            .iter()
                            .any(|l| s[(l.node() - ts.reg_node(0)) as usize] != l.is_compl())
                    };
                    let is_true = states.iter().all(holds);
                    if is_true || rng.chance(20) {
                        if ic3.import_lemma(&clause).unwrap() {
                            taken += 1;
                        } else {
                            refused += 1;
                        }
                    }
                }
            },
        );
    });
    println!("{taken} taken, {refused} refused");
    assert!(taken > 300 && refused > 300, "{taken} {refused}");
}
