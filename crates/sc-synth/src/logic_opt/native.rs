//! The native engine of a job: the script of the worker run in process on [`sc_logic`], in one
//! scratch session of a job-local Bit IR.
//!
//! The job AIG of the export goes through [`open_job`]: the node order of ABC after
//! `read_aiger; strash` on plain arrays (no network type between the job and the session), a
//! module of its own in a Bit IR that the session owns, and the scratch session on it. The whole
//! script runs in that one session
//! ([`script_in`]): the commands of [`RECIPE_A`](super::RECIPE_A) (the ports of ABC `balance`,
//! `rewrite`, `refactor` and `resub`), and with two recipes `&get -n`, the sweep of `&fraig -x`
//! and `&dc2`. The answers are read back as AIGs ([`sc_logic::plain::aig_of`]: the walk from the
//! outputs, hashed, the operands in the order of the AIGER writer) and the session is dropped;
//! nothing is committed and the session keeps no log of its edits. The job is `cache::Form::to_aig`
//! of the canonical form of the export, in binary order, which `abc_read_order` needs; a job out of
//! order is `SYN0223`.
//! The session owns the Bit IR of the job and frees its rows once it has copied them, so the job
//! is held once.
//!
//! The engine of one job is `logic_opt.engine = native`, the default: the windows and the
//! parallel schedule of the jobs are those of the worker engine. A job is run serially here (the
//! jobs are the unit of parallel work), so the answer does not depend on the thread count. The
//! module is the job's own, one module of the size of the job, so the time and memory of a job
//! are those of the job and no array has the size of the design.

use sc_api::diag::Diagnostic;
use sc_bit::aiger::Aig;
use sc_kernel::Job;
use sc_logic::plain::{JobOpenError, ReadFaults, open_job};
use sc_logic::recipe::{ScriptError, script_in};
use sc_logic::{Faults, SweepError};

use super::abc::{Answers, First};
use crate::codes::{SYN0223, SYN0224};

fn failed(what: &str, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        SYN0223,
        format!("the native engine failed in `{what}`: {e}"),
    )
}

/// The answers of the native engine for `recipes` recipes: the current script, and with 2 the
/// sweep after it, with the result of the current script alone as the first answer.
///
/// # Errors
/// `SYN0223`, `SYN0224`, or the diagnostic of a cancelled job.
pub fn run(job: &Aig, recipes: u32, conflicts: u64, handle: &Job) -> Result<Answers, Diagnostic> {
    run_session(job, recipes, conflicts, handle)
}

/// The answers of the native engine in a scratch session of the job ([`open_job`]: the node order
/// of ABC after `read_aiger; strash`, a Bit IR of the job's own that the session owns, an open
/// that must report nothing because the job is strashed, so a duplicate, a tie or a kept gate is
/// a bug, `SYN0223`). The whole script runs in that one session ([`script_in`]), the answers are
/// read back and the session is dropped with no commit.
///
/// # Errors
/// `SYN0223`, `SYN0224`, or the diagnostic of a cancelled job.
pub fn run_session(
    job: &Aig,
    recipes: u32,
    conflicts: u64,
    handle: &Job,
) -> Result<Answers, Diagnostic> {
    run_session_with(
        job,
        recipes,
        conflicts,
        handle,
        Faults::default(),
        ReadFaults::default(),
    )
}

/// [`run_session`] with the faults of the tests on from the start of the session.
///
/// # Errors
/// As [`run_session`].
pub fn run_session_with(
    job: &Aig,
    recipes: u32,
    conflicts: u64,
    handle: &Job,
    faults: Faults,
    read_faults: ReadFaults,
) -> Result<Answers, Diagnostic> {
    handle.check()?;
    let mut net = open_job(job, faults, read_faults)
        .map_err(|JobOpenError { step, message }| failed(step, message))?;
    let (first, last) = script_in(&mut net, recipes, conflicts, handle).map_err(script_failed)?;
    Ok(Answers {
        last: Ok(last),
        first: first.map(|a| First::Answer(Ok(a))),
    })
}

/// The diagnostic of a script that stopped: the job's own for a cancelled job, `SYN0224` for an
/// answer that cannot be written, else `SYN0223`.
fn script_failed(e: ScriptError) -> Diagnostic {
    match e {
        ScriptError::Sweep(SweepError::Job(d)) => d,
        ScriptError::Sweep(e) => failed("&fraig -x", e),
        ScriptError::Commands(e) => failed("the current script", e),
        ScriptError::Answer(e) => Diagnostic::new(
            SYN0224,
            format!("the native engine could not write the answer of the script: {e}"),
        ),
    }
}
