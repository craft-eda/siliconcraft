//! The native engine of a job: the script of the worker run in process on [`sc_logic`].
//!
//! The job AIG of the export is one [`Xag`] (`sc_logic::from_aig`, which is `strash` of the
//! script) and the answer is `Xag::to_aig`: these two calls are the one conversion between
//! the job and the network of the passes ([`xag_of_job`], [`job_of_xag`]), and no second
//! network type is made. The passes are the ports of ABC `balance`, `rewrite`, `refactor` and
//! `resub` and the sweep of `&fraig -x` of `sc-logic`, in the order of
//! [`RECIPE_A`](super::RECIPE_A).
//!
//! The engine of one job is `logic_opt.engine = native`, the default: the windows and the
//! parallel schedule of the jobs are those of the worker engine. A job
//! is run serially here (the jobs are the unit of parallel work), so the answer does not depend
//! on the thread count. Memory: the networks of one job, as for the worker.
//!
//! [`run_session`] is the same script in one scratch session of a job-local Bit IR (`sc_logic::recipe::script_in`),
//! with no conversion between the networks; it gives the same answers byte for byte
//! (`tests/it/native_session.rs`) and is not the default yet.
//!
//! The sweeping script is `&fraig -x` and then `&dc2` ([`sc_logic::dar::dc2`]); the network goes
//! through the AIG form of `&get -n` and `&put` as the worker does (`Xag::to_aig`).

use sc_api::diag::Diagnostic;
use sc_bit::BModuleId;
use sc_bit::BitIr;
use sc_bit::aiger::Aig;
use sc_bit::aiger::aig_to_module;
use sc_bit::flat::Serial;
use sc_kernel::Job;
use sc_logic::dar::{Dc2Params, dc2};
use sc_logic::plain::{ReadFaults, abc_read_order_with};
use sc_logic::recipe::{ScriptError, script_in};
use sc_logic::recipe::{recipe_a, sweep as recipe_sweep};
use sc_logic::{BitNet, Faults, NetError, OpenReport, SweepError, Xag, from_aig};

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

/// The answers of the native engine in a scratch session, not the default yet: the job goes
/// through [`abc_read_order_with`] (the node order of ABC after `read_aiger; strash`), is built into a
/// job-local Bit IR, opened as a session ([`BitNet::open`], serial; the open must report nothing:
/// the job is strashed, so a duplicate, a tie or a kept gate is a bug, `SYN0223`), the whole
/// script runs in that one session ([`script_in`]), the answers are read back and the session is
/// dropped with no commit. The IR is the job's own: one module of the size of the job, so the
/// cost of a job is the cost by the job and no array has the size of the design.
///
/// # Errors
/// `SYN0223`, or the diagnostic of a cancelled job.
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
    let read = abc_read_order_with(job, read_faults).map_err(|e| failed("strash", e))?;
    let mut ir = BitIr::new();
    let m = job_module(&read, &mut ir)?;
    // the model of the job is not needed once the module has it
    drop(read);
    let mut net = open_job(&mut ir, m, faults)?;
    let (first, last) = script_in(&mut net, recipes, conflicts, handle).map_err(script_failed)?;
    Ok(Answers {
        last: Ok(last),
        first: first.map(|a| First::Answer(Ok(a))),
    })
}

/// The module of a job model in the job-local Bit IR.
fn job_module(model: &Aig, ir: &mut BitIr) -> Result<BModuleId, Diagnostic> {
    aig_to_module(model, ir, "job")
        .map(|(m, _)| m)
        .map_err(|d| failed("module", d.message))
}

/// The scratch session on the module of a job ([`BitNet::open_scratch_with`]: the answers are
/// read from the network and nothing is committed, so the session keeps no log of its edits).
/// The job is strashed, so the open reports nothing; a duplicate, a tie or a kept gate is
/// `SYN0223`.
fn open_job(
    ir: &mut BitIr,
    m: BModuleId,
    faults: Faults,
) -> Result<BitNet<&mut BitIr>, Diagnostic> {
    let (net, report) =
        BitNet::open_scratch_with(ir, m, &Serial, faults).map_err(|d| failed("open", d.message))?;
    if report != OpenReport::default() {
        return Err(failed(
            "open",
            format!("the job is not strashed: {report:?}"),
        ));
    }
    Ok(net)
}

/// The diagnostic of a script that stopped: the job's own for a cancelled job, else `SYN0223`.
fn script_failed(e: ScriptError) -> Diagnostic {
    match e {
        ScriptError::Sweep(SweepError::Job(d)) => d,
        ScriptError::Sweep(e) => failed("&fraig -x", e),
        ScriptError::Commands(e) => failed("the current script", e),
    }
}
