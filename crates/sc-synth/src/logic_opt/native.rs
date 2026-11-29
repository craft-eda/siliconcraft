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
//! The sweeping script is `&fraig -x` and then `&dc2` ([`sc_logic::dar::dc2`]); the network goes
//! through the AIG form of `&get -n` and `&put` as the worker does (`Xag::to_aig`).

use sc_api::diag::Diagnostic;
use sc_bit::aiger::Aig;
use sc_kernel::Job;
use sc_logic::dar::{Dc2Params, dc2};
use sc_logic::recipe::{recipe_a, sweep as recipe_sweep};
use sc_logic::{NetError, SweepError, Xag, from_aig};

use super::abc::{Answers, First};
use crate::codes::SYN0223;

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

/// Runs the current script on `x`: [`sc_logic::recipe::recipe_a`], which keeps one network in
/// memory across the commands.
///
/// # Errors
/// `SYN0223` for the error of a pass.
pub fn current_script(x: &Xag) -> Result<Xag, Diagnostic> {
    recipe_a(x).map_err(|e| failed("the current script", e))
}

/// The sweeping script (`&fraig -x -C conflicts; &dc2`), serial.
///
/// # Errors
/// `SYN0223` for a network the sweep cannot hold, and the diagnostic of a cancelled job.
pub fn sweep(x: &Xag, conflicts: u64, job: &Job) -> Result<Xag, Diagnostic> {
    let swept = match recipe_sweep(x, conflicts, job) {
        Ok((s, _)) => s,
        Err(SweepError::Job(d)) => return Err(d),
        Err(e) => return Err(failed("&fraig -x", e)),
    };
    dc2(&swept, Dc2Params::default()).map_err(|e| failed("&dc2", e))
}

/// The answers of the native engine for `recipes` recipes: the current script, and with 2 the
/// sweep after it, with the result of the current script alone as the first answer.
///
/// # Errors
/// `SYN0223`, or the diagnostic of a cancelled job.
pub fn run(job: &Aig, recipes: u32, conflicts: u64, handle: &Job) -> Result<Answers, Diagnostic> {
    handle.check()?;
    let x = xag_of_job(job).map_err(|e| failed("strash", e))?;
    let x = current_script(&x)?;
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
