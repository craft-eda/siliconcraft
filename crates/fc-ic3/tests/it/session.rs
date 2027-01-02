//! More than one call of `Ic3::check`.

use fc_ic3::{Config, Ic3, Limits};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::{Outcome, Ts};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::common::{bounds, cfg};

/// Calls `check` until it knows, one more frame each time, with `between` after each call.
fn step_by_step(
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

fn each_property(seeds: std::ops::Range<u64>, mut f: impl FnMut(u64, &Ts, u32, &Verdict)) {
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
