//! Running the engine and comparing with the oracle.

use fc_ic3::{Config, Ic3Error, Limits, Report, SolverKind, check};
use fc_oracle::{Limits as OracleLimits, Verdict};
use fc_ts::{Outcome, Proof, Target, Ts, replay};
use sc_kernel::Job;
use sc_sat::BatSolver;

/// The solver of the tests: `FC_IC3_TEST_SOLVER=gip` runs the whole crate on `GipSAT`.
pub(crate) fn solver() -> SolverKind {
    match std::env::var("FC_IC3_TEST_SOLVER").as_deref() {
        Ok("gip") => SolverKind::Gip,
        _ => SolverKind::Bat,
    }
}

/// The configuration of the tests: every lift is checked.
pub(crate) fn cfg() -> Config {
    Config {
        self_check: true,
        recheck_unsat: true,
        limits: bounds(),
        solver: solver(),
        ..Config::default()
    }
}

/// `cfg()` on the solver that the caller gives, for the tests of what the caller's solver may
/// do to a run.
pub(crate) fn bat() -> Config {
    Config {
        solver: SolverKind::Bat,
        ..cfg()
    }
}

/// Every run has a bound on its work: no answer on a small system is a failure.
pub(crate) fn bounds() -> Limits {
    Limits {
        max_queries: Some(20_000),
        max_frames: Some(60),
        ..Limits::default()
    }
}

pub(crate) fn run(ts: &Ts, cfg: &Config) -> Result<(Outcome, Report), Ic3Error> {
    check(ts, cfg, BatSolver::new, &Job::default())
}

/// The answer of the engine for property `k` compared with the oracle: `Ok(true)` holds,
/// `Ok(false)` fails, `Err` a disagreement or an engine error.
pub(crate) fn agree(ts: &Ts, k: u32, cfg: &Config) -> Result<bool, String> {
    agree_report(ts, k, cfg).map(|(v, _)| v)
}

/// [`agree`] with the counts of the run.
pub(crate) fn agree_report(ts: &Ts, k: u32, cfg: &Config) -> Result<(bool, Report), String> {
    let rep = fc_oracle::check(ts, &OracleLimits::default()).map_err(|e| format!("{e:?}"))?;
    let want = &rep.safety[k as usize];
    let cfg = Config {
        property: k,
        ..cfg.clone()
    };
    let (out, report) = run(ts, &cfg).map_err(|e| e.to_string())?;
    match (out, want) {
        (Outcome::Holds(Proof::Invariant(inv)), Verdict::Holds) => {
            // The engine has checked it; the check is made again here, from outside.
            fc_ic3::check_invariant(ts, k, &inv, &sc_sat::BatSolver::new, &Job::default())
                .map_err(|e| format!("invariant: {e:?}"))?;
            Ok((true, report))
        }
        (Outcome::Fails(t), Verdict::Fails { depth, .. }) => {
            replay(ts, Target::Safety(k), &t).map_err(|e| format!("replay: {e}"))?;
            // IC3 does not promise the shortest counterexample, but never a shorter one.
            if t.cycles() < depth + 1 {
                return Err(format!(
                    "depth {} but the oracle says {depth}",
                    t.cycles() - 1
                ));
            }
            Ok((false, report))
        }
        (Outcome::Unknown { bound }, _) => Err(format!("no answer (bound {bound:?})")),
        (o, v) => Err(format!("engine {o:?}, oracle {v:?}")),
    }
}
