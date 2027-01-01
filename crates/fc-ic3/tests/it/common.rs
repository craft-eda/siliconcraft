//! Running the engine and comparing with the oracle.

use fc_ic3::{Config, Ic3Error, Report, check};
use fc_oracle::{Limits, Verdict};
use fc_ts::{Outcome, Proof, Target, Ts, replay};
use sc_kernel::Job;
use sc_sat::BatSolver;

/// The configuration of the tests: every lift is checked.
pub(crate) fn cfg() -> Config {
    Config {
        self_check: true,
        ..Config::default()
    }
}

pub(crate) fn run(ts: &Ts, cfg: &Config) -> Result<(Outcome, Report), Ic3Error> {
    check(ts, cfg, BatSolver::new, &Job::default())
}

/// The answer of the engine for property `k` compared with the oracle: `Ok(true)` holds,
/// `Ok(false)` fails, `Err` a disagreement or an engine error.
pub(crate) fn agree(ts: &Ts, k: u32, cfg: &Config) -> Result<bool, String> {
    let rep = fc_oracle::check(ts, &Limits::default()).map_err(|e| format!("{e:?}"))?;
    let want = &rep.safety[k as usize];
    let cfg = Config {
        property: k,
        ..cfg.clone()
    };
    let (out, _) = run(ts, &cfg).map_err(|e| e.to_string())?;
    match (out, want) {
        (Outcome::Holds(Proof::Invariant(_)), Verdict::Holds) => Ok(true),
        (Outcome::Fails(t), Verdict::Fails { depth, .. }) => {
            replay(ts, Target::Safety(k), &t).map_err(|e| format!("replay: {e}"))?;
            // IC3 does not promise the shortest counterexample, but never a shorter one.
            if t.cycles() < depth + 1 {
                return Err(format!("depth {} but the oracle says {depth}", t.cycles() - 1));
            }
            Ok(false)
        }
        (o, v) => Err(format!("engine {o:?}, oracle {v:?}")),
    }
}
