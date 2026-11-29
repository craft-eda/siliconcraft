//! The native engine of a job: the script of the worker run in process on [`sc_logic`].
//!
//! The job AIG of the export is one [`Xag`] (`sc_logic::from_aig`, which is `strash` of the
//! script) and the answer is `Xag::to_aig`: these two calls are the one conversion between
//! the job and the network of the passes ([`xag_of_job`], [`job_of_xag`]), and no second
//! network type is made. The passes are the ports of ABC `balance`, `rewrite`, `refactor` and
//! `resub` and the sweep of `&fraig -x` of `sc-logic`, in the order of
//! [`RECIPE_A`](super::RECIPE_A).
//!
//! Only the engine of one job changes with `logic_opt.engine = native`: the windows, the
//! parallel schedule of the jobs, the check and the fallbacks are those of the worker. A job
//! is run serially here (the jobs are the unit of parallel work), so the answer does not depend
//! on the thread count. Memory: the networks of one job, as for the worker.
//!
//! The script has one command that is not ported yet: `&dc2`, the last command of the sweeping
//! script. [`PLACEHOLDERS`] names it, the native engine leaves it out, and the run says so
//! once (`SYN0224`).

use sc_api::diag::Diagnostic;
use sc_bit::aiger::Aig;
use sc_kernel::Job;
use sc_logic::balance::{BalanceParams, balance};
use sc_logic::fraig::{FraigParams, fraig};
use sc_logic::refactor::{RefactorParams, refactor};
use sc_logic::resub::{ResubParams, resub};
use sc_logic::rwr::{RewriteParams, rewrite};
use sc_logic::{NetError, SweepError, Xag, from_aig};

use super::abc::{Answers, First};
use crate::codes::SYN0223;

/// The commands of the worker script that the native engine leaves out until their port lands.
pub const PLACEHOLDERS: &[&str] = &["&dc2"];

/// One command of the current script after `strash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// `balance`.
    Balance,
    /// `rewrite`.
    Rewrite,
    /// `rewrite -z`.
    RewriteZ,
    /// `refactor`.
    Refactor,
    /// `refactor -z`.
    RefactorZ,
    /// `resub -K 6 -N 2`.
    Resub,
}

impl Step {
    /// The command as the script writes it.
    #[must_use]
    pub fn command(self) -> &'static str {
        match self {
            Step::Balance => "balance",
            Step::Rewrite => "rewrite",
            Step::RewriteZ => "rewrite -z",
            Step::Refactor => "refactor",
            Step::RefactorZ => "refactor -z",
            Step::Resub => "resub -K 6 -N 2",
        }
    }
}

/// The current script after `strash`, in the order of [`RECIPE_A`](super::RECIPE_A) (a test
/// compares the two texts).
pub const STEPS: [Step; 11] = [
    Step::Balance,
    Step::Rewrite,
    Step::Refactor,
    Step::Balance,
    Step::Rewrite,
    Step::RewriteZ,
    Step::Balance,
    Step::RefactorZ,
    Step::RewriteZ,
    Step::Balance,
    Step::Resub,
];

/// The network of a job: `strash` of the script.
///
/// # Errors
/// A job that is not a combinational AIG (it has latches or properties, a loop or an undefined
/// variable).
pub fn xag_of_job(job: &Aig) -> Result<Xag, NetError> {
    from_aig(job)
}

/// The AIG of a network, as the answer of an engine: the inputs and outputs of the job in
/// order, each XOR as its three ANDs.
#[must_use]
pub fn job_of_xag(x: &Xag) -> Aig {
    x.to_aig()
}

fn failed(what: &str, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        SYN0223,
        format!("the native engine failed in `{what}`: {e}"),
    )
}

/// Runs the current script on `x`.
///
/// # Errors
/// `SYN0223` for the error of a pass.
pub fn current_script(x: Xag) -> Result<Xag, Diagnostic> {
    let mut x = x;
    for step in STEPS {
        let zeros = RewriteParams {
            use_zeros: true,
            ..RewriteParams::default()
        };
        x = match step {
            Step::Balance => balance(&x, None, BalanceParams::default()),
            Step::Rewrite => rewrite(&x, RewriteParams::default()).map(|r| r.0),
            Step::RewriteZ => rewrite(&x, zeros).map(|r| r.0),
            Step::Refactor => refactor(&x, RefactorParams::default()).map(|r| r.0),
            Step::RefactorZ => refactor(&x, RefactorParams::zeros()).map(|r| r.0),
            Step::Resub => resub(&x, ResubParams::new(6, 2)).map(|r| r.0),
        }
        .map_err(|e| failed(step.command(), e))?;
    }
    Ok(x)
}

/// The sweep of the second script (`&fraig -x -C conflicts`), serial.
///
/// # Errors
/// `SYN0223` for a network the sweep cannot hold, and the diagnostic of a cancelled job.
pub fn sweep(x: &Xag, conflicts: u64, job: &Job) -> Result<Xag, Diagnostic> {
    let p = FraigParams {
        conflicts: Some(conflicts.max(1)),
        ..FraigParams::default()
    };
    match fraig(x, &p, job) {
        Ok(s) => Ok(s.xag),
        Err(SweepError::Job(d)) => Err(d),
        Err(e) => Err(failed("&fraig -x", e)),
    }
}

/// The answers of the native engine for `recipes` recipes: the current script, and with 2 the
/// sweep after it, with the result of the current script alone as the first answer.
///
/// # Errors
/// `SYN0223`, or the diagnostic of a cancelled job.
pub fn run(job: &Aig, recipes: u32, conflicts: u64, handle: &Job) -> Result<Answers, Diagnostic> {
    handle.check()?;
    let x = xag_of_job(job).map_err(|e| failed("strash", e))?;
    let x = current_script(x)?;
    if recipes < 2 {
        return Ok(Answers {
            last: Ok(job_of_xag(&x)),
            first: None,
        });
    }
    let first = job_of_xag(&x);
    let swept = sweep(&x, conflicts, handle)?;
    Ok(Answers {
        last: Ok(job_of_xag(&swept)),
        first: Some(First::Answer(Ok(first))),
    })
}
