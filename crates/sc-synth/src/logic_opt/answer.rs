//! The check of an answer of the worker against its job.
//!
//! [`compare_answer`] compares the answer with the exported job, input and output `k` of one
//! with input and output `k` of the other. With `logic_opt.check` `prove` that is one call of
//! `sc_check::check_comb_stop`; with `simulate`, one call of `sc_check::check_simulated` (no
//! solver); with `off` the shape is the only check. An output that the proof leaves open is no
//! reason to refuse the answer: [`Compared::Undecided`] is a verdict of the check, and the
//! caller uses the answer and says so.
//!
//! # Which circuit is first
//!
//! The answer is the first circuit and the job the second. The first circuit is the one that
//! the check reduces gate against gate before it sweeps the second against it. The answer has
//! been through the worker's SAT sweeping and rewriting, so it is already reduced up to the
//! worker's budget, while the job is the body before optimisation; the redundant gates of the
//! job are then merged onto gates of the answer by the sweep of the second circuit.
//!
//! The verdict does not depend on the order. The two circuits are equal exactly when every
//! pair of outputs is equal, and that relation is symmetric; the check proves each pair
//! exactly (SAT, simulation, local truth tables, hashing) and replays a witness on both
//! circuits before it reports a difference. Nothing else reads the order: the pairs are made
//! with the same key on both sides (`id_key` on ports named by position), so a difference is
//! named by the output of the same position and its counterexample assigns the same inputs;
//! the escalation is 0 and there are no hints, so neither of them reads a side; the stop at the
//! first open output goes in the order of the outputs, which is the same on both sides. The
//! canonical form and the key of the verdict are made from the job alone, before this check.
//! What the order changes is the work, and so which calls the conflict budget of a call
//! leaves open.

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_bit::aiger::{Aig, aig_to_module};
use sc_check::{
    CheckOpts, MEMBER_TRIES, OutStatus, Stop, check_comb_stop, check_simulated, comb_cut, id_key,
    pair,
};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};

use super::{AnswerCheck, LogicOptOpts};

/// The verdict of the self-check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compared {
    /// Every output is proved equal.
    Equal,
    /// The answer is not a circuit of the shape of the job.
    Shape(String),
    /// An output differs.
    Differs(String),
    /// No output differs and an output is open within the budget (`prove`).
    Undecided(String),
    /// No output differs on the random patterns; nothing is proved (`simulate`).
    Simulated,
    /// The answer was not checked (`off`).
    Unchecked,
}

/// The AIG as a combinational circuit without names, so that ports are `i<k>` and `o<k>`.
fn bare(aig: &Aig) -> Aig {
    let mut a = aig.clone();
    a.symbols.clear();
    a.comment = None;
    a
}

/// Compares the answer with the exported job, input and output `k` of one with input and
/// output `k` of the other (see the module for the order of the two circuits).
///
/// # Errors
/// The error of the check (`CHK0102`, `CHK0103`, `KRN0002`, `KRN0003`).
pub fn compare_answer(
    exported: &Aig,
    answer: &Aig,
    opts: &LogicOptOpts,
    seed: u64,
    job: &Job,
) -> Result<Compared, Diagnostic> {
    let mut scratch = BitIr::new();
    let (mj, _) = aig_to_module(&bare(exported), &mut scratch, "job")?;
    let ma = match aig_to_module(&bare(answer), &mut scratch, "answer") {
        Ok((m, _)) => m,
        Err(d) => return Ok(Compared::Shape(d.message)),
    };
    let key = id_key(&scratch);
    let pairs = pair(&comb_cut(&scratch, ma), &comb_cut(&scratch, mj), &key, &key)?;
    if opts.check == AnswerCheck::Off {
        return Ok(Compared::Unchecked);
    }
    let check = CheckOpts {
        sim_words: opts.sim_words,
        budget: Budget::conflicts(opts.conflicts),
        // An open output does not change what is done with the answer, so the check of an
        // answer does not escalate.
        escalation: 0,
        // The complete sweep: a node of the job is asked against the next members of its class
        // and equal nodes of the answer are merged first, so the cones above them close. A stop
        // only leaves outputs open, so `check_comb_stop` runs no second check after it.
        members: MEMBER_TRIES,
        local: true,
        seed,
    };
    let named = |p: &sc_check::CutPoint| key(p);
    if opts.check == AnswerCheck::Simulate {
        let rep = check_simulated((&scratch, ma), (&scratch, mj), &pairs, &check)?;
        return Ok(
            match rep
                .diagnostics(&named)
                .into_iter()
                .find(|d| d.code().as_str() == "CHK0001")
            {
                Some(d) => Compared::Differs(d.message),
                None => Compared::Simulated,
            },
        );
    }
    // The proof stops at the first open output: the answer is used whatever the others are,
    // so the rest of the budget is not spent.
    let stop = Stop {
        first_undecided: true,
    };
    let rep = check_comb_stop(
        (&scratch, ma),
        (&scratch, mj),
        &pairs,
        &check,
        stop,
        &mut BatSolver::new(),
        job,
    )?;
    if let Some(d) = rep
        .diagnostics(&named)
        .into_iter()
        .find(|d| d.code().as_str() == "CHK0001")
    {
        return Ok(Compared::Differs(d.message));
    }
    let open: Vec<String> = rep
        .outputs
        .iter()
        .filter(|(_, s)| *s == OutStatus::Undecided)
        .map(|(p, _)| key(p).unwrap_or_default())
        .collect();
    let Some(first) = open.first() else {
        return Ok(Compared::Equal);
    };
    let how = if rep.stopped {
        format!(
            "the check stopped after {} of {} outputs, the first open is `{first}`",
            rep.asked,
            rep.outputs.len()
        )
    } else {
        format!(
            "{} of {} outputs are open, the first is `{first}`",
            open.len(),
            rep.outputs.len()
        )
    };
    Ok(Compared::Undecided(how))
}
