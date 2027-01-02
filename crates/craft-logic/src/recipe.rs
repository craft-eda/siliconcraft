//! The script of the stage `logic_opt` as one native driver on a session:
//! the commands of `RECIPE_A` in order, each one the
//! port of its ABC command ([`command_in`]), and the whole script ([`script_in`]).
//!
//! The script, as ABC runs it after `read_aiger` (which strashes):
//! `balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z;
//! balance; resub -K 6 -N 2`, then `&get -n; &fraig -x -C <conflicts>; &dc2; &put`.

use craft_aiger::Aig;
use craft_kernel::Job;

use crate::balance::{BalanceParams, balance_in};
use crate::fraig::FraigParams;
use crate::net::NetError;
use crate::par_sweep::{ParParams, ParStats};
use crate::prelude::*;
use crate::refactor::RefactorParams;
use crate::resub::ResubParams;
use crate::rwr::RewriteParams;
use crate::storage::Storage;
use crate::sweep::SweepError;

/// The script of the logic optimisation as ABC runs it: structural hashing, then the passes of
/// `resyn2` of ABC (balance, rewrite, refactor, in the order and with the zero-cost variants of
/// Mishchenko et al.), then resubstitution with 6 cut leaves and 2 added nodes. It has no
/// SAT-based command. The reference script of the oracle commands of `xtask`.
pub const RECIPE_A: &str = "strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; \
                            balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2";

/// The SAT sweeping script of the oracle commands, run on the result of [`RECIPE_A`]: the network
/// goes into the gia package of ABC (`&get -n`), SAT sweeping merges the nodes that compute the
/// same function (`&fraig -x -C conflicts`), heavy rewriting of the AIG follows (`&dc2`), and the
/// result goes back to the classic network (`&put`). `&fraig -C` bounds the conflicts that ABC
/// spends on one node pair; a sweep without a bound is what must not run.
#[must_use]
pub fn sat_sweep(conflicts: u64) -> String {
    format!("&get -n; &fraig -x -C {}; &dc2; &put", conflicts.max(1))
}

/// The commands of `RECIPE_A` after the `strash` of the reader, as ABC prints them.
pub const RECIPE_A_COMMANDS: [&str; 11] = [
    "balance",
    "rewrite",
    "refactor",
    "balance",
    "rewrite",
    "rewrite -z",
    "balance",
    "refactor -z",
    "rewrite -z",
    "balance",
    "resub -K 6 -N 2",
];

/// Runs one command of [`RECIPE_A_COMMANDS`] on the network in memory, as ABC hands it from
/// one command to the next: `balance` makes a new network (its nodes in the order they were
/// made), `rewrite`, `refactor` and `resub` change theirs in place and end with the ids of
/// `Abc_NtkReassignIds`, so the next command visits the nodes in that order and reads the
/// operands as they are stored.
///
/// # Errors
/// A network a pass refuses, or a command that is not in the list.
#[cfg(any(test, feature = "testing"))]
pub fn command_net(a: &crate::inc::IncAig, cmd: &str) -> Result<crate::inc::IncAig, NetError> {
    command_owned(a.clone(), cmd)
}

/// [`command_net`] on a network it consumes: no copy of the network is made for the command.
///
/// # Errors
/// As [`command_net`].
#[cfg(any(test, feature = "testing"))]
pub fn command_owned(a: crate::inc::IncAig, cmd: &str) -> Result<crate::inc::IncAig, NetError> {
    use crate::refactor::refactor_net;
    use crate::resub::resub_net;
    use crate::rwr::rewrite_net;
    let rw_z = RewriteParams {
        use_zeros: true,
        ..RewriteParams::default()
    };
    Ok(match cmd {
        "balance" => {
            let mut a = a;
            balance_in(&mut a, BalanceParams::default());
            a
        }
        "rewrite" => rewrite_net(a, RewriteParams::default()).0,
        "rewrite -z" => rewrite_net(a, rw_z).0,
        "refactor" => refactor_net(a, RefactorParams::default())?.0,
        "refactor -z" => refactor_net(a, RefactorParams::zeros())?.0,
        "resub -K 6 -N 2" => resub_net(a, ResubParams::new(6, 2))?.0,
        _ => return Err(NetError(format!("`{cmd}` is not a command of the recipe"))),
    })
}

/// Runs one command of the recipe on any [`Storage`], in place: `balance`, `rewrite [-z]`,
/// `refactor [-z]` and `resub [-K k] [-N n] [-z]` (defaults `-K 8 -N 1`), each the one copy of
/// its port. On the session of a module it runs the pass on the rows. The ids at the end of each command are those of the command (`rewrite`,
/// `refactor` and `resub` end with `Abc_NtkReassignIds`, `balance` makes the network in the
/// order it made its nodes), so the next command reads what ABC hands on.
///
/// # Errors
/// A command that is not one of these, options outside the ranges of the command, or a network
/// a pass refuses.
pub fn command_in<S: Storage>(net: &mut S, cmd: &str) -> Result<(), NetError> {
    use crate::resub::resub_in;
    match cmd {
        "balance" => balance_in(net, BalanceParams::default()),
        "rewrite" => {
            crate::rwr::rewrite_in(net, RewriteParams::default());
        }
        "rewrite -z" => {
            crate::rwr::rewrite_in(
                net,
                RewriteParams {
                    use_zeros: true,
                    ..RewriteParams::default()
                },
            );
        }
        "refactor" => {
            crate::refactor::refactor_in(net, RefactorParams::default())?;
        }
        "refactor -z" => {
            crate::refactor::refactor_in(net, RefactorParams::zeros())?;
        }
        _ if cmd == "resub" || cmd.starts_with("resub ") => {
            let (mut k, mut n, mut z) = (8, 1, false);
            let mut words = cmd.split_whitespace().skip(1);
            while let Some(w) = words.next() {
                let mut num = |what: &str| {
                    words
                        .next()
                        .and_then(|v| v.parse::<u32>().ok())
                        .ok_or_else(|| NetError(format!("`{cmd}`: {what} needs a number")))
                };
                match w {
                    "-K" => k = num("-K")?,
                    "-N" => n = num("-N")?,
                    "-z" => z = true,
                    _ => return Err(NetError(format!("`{cmd}` has no generic port"))),
                }
            }
            let p = ResubParams::new(k, n);
            resub_in(net, if z { p.zeros() } else { p })?;
        }
        _ => return Err(NetError(format!("`{cmd}` has no generic port"))),
    }
    Ok(())
}

/// Why [`script_in`] stopped.
#[derive(Clone, Debug)]
pub enum ScriptError {
    /// A command of the current script.
    Commands(NetError),
    /// The sweep (`&fraig -x`): a cancelled job or a network the simulation cannot hold.
    Sweep(SweepError),
    /// The answer cannot be read back from the session as an AIG (too many gates to number).
    Answer(NetError),
}

/// The script of the worker on the network of `s`, in one session, and the answers read back:
/// [`RECIPE_A_COMMANDS`] ([`command_in`]), the answer of the current script, and with two
/// `recipes` `&get -n` (`Aig_ManDupDfs`, the order of a walk from the outputs that
/// the sweep reads), `&fraig -x -C <conflicts>` ([`crate::fraig::fraig_in`]) and `&dc2`
/// ([`crate::dar::dc2_in`]). The answers are `(first, last)`: `first` is the answer of the
/// current script when there is a sweep after it, `last` the answer of the whole script. The
/// session is left as the script ends; the caller drops it, nothing is committed.
///
/// # Errors
/// A command that fails, or the sweep (the job's `KRN0002` and `KRN0003` are
/// `SweepError::Job`).
pub fn script_in<S: Storage>(
    s: &mut S,
    recipes: u32,
    conflicts: u64,
    job: &Job,
) -> Result<(Option<Aig>, Aig), ScriptError> {
    let current = current_in(s)?;
    if recipes < 2 {
        return Ok((None, current));
    }
    let last = sweep_in(s, conflicts, job)?;
    Ok((Some(current), last))
}

/// The current script of the worker on the network of `s`: [`RECIPE_A_COMMANDS`]
/// ([`command_in`]) and the answer read back ([`crate::plain::aig_of`]).
///
/// # Errors
/// A command that fails.
pub fn current_in<S: Storage>(s: &mut S) -> Result<Aig, ScriptError> {
    for c in RECIPE_A_COMMANDS {
        command_in(s, c).map_err(ScriptError::Commands)?;
    }
    crate::plain::aig_of(&*s).map_err(ScriptError::Answer)
}

/// The sweeping script of the worker on the network of `s`: `&get -n` (`Aig_ManDupDfs`),
/// `&fraig -x -C <conflicts>`, `&dc2`, and the answer read back. The sweep reads the network in
/// the order of a walk from its outputs, which is the order the answer of the current script is
/// written in, so a fresh session opened on that answer is the session this continues.
///
/// # Errors
/// The sweep (the job's `KRN0002` and `KRN0003` are `SweepError::Job`).
pub fn sweep_in<S: Storage>(s: &mut S, conflicts: u64, job: &Job) -> Result<Aig, ScriptError> {
    use crate::dar::{Dc2Params, dc2_in};
    fraig_script_in(s, conflicts, job)?;
    dc2_in(s, Dc2Params::default());
    crate::plain::aig_of(&*s).map_err(ScriptError::Answer)
}

/// The first part of [`sweep_in`]: `&get -n` (`Aig_ManDupDfs`) and `&fraig -x -C <conflicts>`,
/// no answer read back. The grading of the ports against ABC (`cargo xtask oracle logic-script`)
/// reads the network here, between the sweep and `&dc2`.
///
/// # Errors
/// The sweep (the job's `KRN0002` and `KRN0003` are `SweepError::Job`).
pub fn fraig_script_in<S: Storage>(
    s: &mut S,
    conflicts: u64,
    job: &Job,
) -> Result<(), ScriptError> {
    use crate::fraig::fraig_in;
    get_n(s);
    fraig_in(s, &fraig_params(conflicts), job).map_err(ScriptError::Sweep)?;
    Ok(())
}

/// [`fraig_script_in`] with the parallel sweep ([`crate::par_sweep::par_fraig_in`]): the same
/// `&get -n`, the same simulation, classes and SAT calls, the same budget of `conflicts` for
/// each call, and the shards of [`ParParams::default`]. The network is the one of
/// [`fraig_script_in`] where no call is left open, and the same at any thread count. The
/// snapshot of the sweep is the whole body of the session, so the sweep is whole-body by
/// design; the shards in flight bound the rest (see the module `par_sweep`).
///
/// # Errors
/// The sweep (the job's `KRN0002` and `KRN0003` are `SweepError::Job`).
pub fn par_fraig_script_in<S: Storage>(
    s: &mut S,
    conflicts: u64,
    job: &Job,
) -> Result<ParStats, ScriptError> {
    par_fraig_script_with(s, conflicts, ParParams::default().shard_cost, job)
}

/// [`par_fraig_script_in`] with the cost of a shard given (the tests cut the shards small).
///
/// # Errors
/// The sweep (the job's `KRN0002` and `KRN0003` are `SweepError::Job`).
pub fn par_fraig_script_with<S: Storage>(
    s: &mut S,
    conflicts: u64,
    shard_cost: u64,
    job: &Job,
) -> Result<ParStats, ScriptError> {
    use crate::par_sweep::par_fraig_in;
    get_n(s);
    let p = ParParams {
        fraig: fraig_params(conflicts),
        shard_cost,
        ..ParParams::default()
    };
    par_fraig_in(s, &p, job).map_err(ScriptError::Sweep)
}

/// `&get -n`: the network in the order of a walk from its outputs (`Aig_ManDupDfs`).
fn get_n<S: Storage>(s: &mut S) {
    if !s.aux().faults.skip_get_n {
        s.aig_dup_dfs();
    }
}

/// The parameters of `&fraig -x -C <conflicts>`.
fn fraig_params(conflicts: u64) -> FraigParams {
    FraigParams {
        conflicts: Some(conflicts.max(1)),
        ..FraigParams::default()
    }
}

/// Why [`sweep_zero_outputs`] answered nothing.
#[derive(Clone, Debug)]
pub enum ZeroError {
    /// The job was cancelled or went over its budget (`KRN0003`, `KRN0002`): the caller's
    /// diagnostic, to pass on unchanged.
    Job(craft_api::diag::Diagnostic),
    /// The network could not be numbered, opened or swept (a number that does not fit, a job
    /// that is not in order, a simulation graph that is too large). Nothing is proved.
    Failed(String),
}

/// The outputs of a combinational network that a SAT sweep (`&fraig -x`, serial,
/// [`fraig_script_in`]) proves equal to the constant 0: the network of `n_inputs` inputs (the
/// literals `2, 4, ..`), the gates `ands` (gate `k` is the variable `n_inputs + 1 + k` and reads
/// two literals of lower variables, a literal being `2 * variable + complement`, 0 and 1 the
/// constants) and the `outputs` (literals). Entry `k` of the answer is true when output `k` is
/// the constant 0 after the sweep. Every merge of the sweep is proved (`Cec4_ManSweepNode`: the
/// hashing of the new network, or a SAT call that answered unsatisfiable), and a call that the
/// budget leaves open merges nothing. The budget of a call is `conflicts`, at least 1 (the
/// parameter of the port is `nBTLimit` of ABC, where 0 is no limit, so 0 is never passed on).
///
/// Serial: one solver and one generator, so the answer is the same at any thread count (the
/// parallel sweep is the same only when no call stays open).
///
/// # Errors
/// [`ZeroError::Job`] for a job that stops, [`ZeroError::Failed`] for the rest.
pub fn sweep_zero_outputs(
    n_inputs: u32,
    ands: &[(u32, u32)],
    outputs: &[u32],
    conflicts: u64,
    job: &Job,
) -> Result<Vec<bool>, ZeroError> {
    use crate::plain::{ReadFaults, aig_of, open_job};
    use crate::sweep::SweepError;
    use craft_aiger::AigAnd;
    let too_big = || ZeroError::Failed("the network has too many gates to number".to_owned());
    let mut gates: Vec<AigAnd> = Vec::with_capacity(ands.len());
    for (k, &(a, b)) in ands.iter().enumerate() {
        let var = u32::try_from(k)
            .ok()
            .and_then(|k| n_inputs.checked_add(1)?.checked_add(k))
            .filter(|v| *v <= u32::MAX / 2)
            .ok_or_else(too_big)?;
        gates.push(AigAnd {
            lhs: 2 * var,
            rhs0: a.max(b),
            rhs1: a.min(b),
        });
    }
    let max_var = n_inputs
        .checked_add(u32::try_from(ands.len()).map_err(|_| too_big())?)
        .filter(|v| *v <= u32::MAX / 2)
        .ok_or_else(too_big)?;
    let job_aig = Aig {
        max_var,
        inputs: (1..=n_inputs).map(|i| 2 * i).collect(),
        outputs: outputs.to_vec(),
        ands: gates,
        ..Aig::default()
    };
    let mut net = open_job(
        &job_aig,
        crate::storage::Faults::default(),
        ReadFaults::default(),
    )
    .map_err(|e| ZeroError::Failed(e.to_string()))?;
    drop(job_aig);
    match fraig_script_in(&mut net, conflicts, job) {
        Ok(()) => {}
        Err(ScriptError::Sweep(SweepError::Job(d))) => return Err(ZeroError::Job(d)),
        Err(ScriptError::Sweep(SweepError::Sim(m))) => return Err(ZeroError::Failed(m)),
        Err(e) => return Err(ZeroError::Failed(format!("{e:?}"))),
    }
    let swept = aig_of(&net).map_err(|e| ZeroError::Failed(e.0))?;
    Ok(swept.outputs.iter().map(|&o| o == 0).collect())
}

#[cfg(test)]
mod zero_tests {
    use super::*;

    #[test]
    fn the_scripts_of_the_oracle_are_the_commands_and_the_bounded_sweep() {
        let mut commands = vec!["strash".to_owned()];
        commands.extend(RECIPE_A_COMMANDS.iter().map(|c| (*c).to_owned()));
        assert_eq!(RECIPE_A, commands.join("; "));
        assert_eq!(sat_sweep(3000), "&get -n; &fraig -x -C 3000; &dc2; &put");
        assert_eq!(sat_sweep(0), "&get -n; &fraig -x -C 1; &dc2; &put");
    }

    #[test]
    fn an_output_that_is_always_zero_is_found_and_a_network_out_of_order_proves_nothing() {
        // Variables 1, 2 inputs; 3 = a & b, 4 = a & !b, 5 = (a & b) & (a & !b) = 0, 6 = a ^ b is
        // not 0 (not a gate here: output 3 itself).
        let ands = [(2, 4), (2, 5), (6, 8)];
        let zero = sweep_zero_outputs(2, &ands, &[10, 6, 0, 1], 100, &Job::default()).unwrap();
        assert_eq!(zero, vec![true, false, true, false]);
        // A gate that reads a variable defined later.
        let bad = [(2, 14)];
        let e = sweep_zero_outputs(2, &bad, &[6], 100, &Job::default()).unwrap_err();
        assert!(matches!(e, ZeroError::Failed(_)), "{e:?}");
    }
}
