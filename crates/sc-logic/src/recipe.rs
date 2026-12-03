//! The script of the `abc` worker of the stage `logic_opt` as one native driver: the commands of
//! `RECIPE_A` (`crates/sc-synth/src/logic_opt/abc.rs`) in order, each one the port of its ABC
//! command, and the sweep part of the second script without `&dc2`.
//!
//! The script, as ABC runs it after `read_aiger` (which strashes):
//! `balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z;
//! balance; resub -K 6 -N 2`, then `&get -n; &fraig -x -C <conflicts>; &dc2; &put`. `&dc2` has no
//! port yet; [`sweep`] is the script up to it.
//!
//! [`recipe_a_steps`] keeps the network after each command, so a comparison with ABC finds the
//! first command where the two differ (`cargo xtask oracle logic-script`).

use sc_aiger::Aig;
use sc_kernel::Job;

use crate::balance::{BalanceParams, balance_in};
use crate::fraig::{FraigParams, fraig};
use crate::inc::IncAig;
use crate::net::{NetError, Xag, from_aig};
use crate::prelude::*;
use crate::refactor::{RefactorParams, refactor_net};
use crate::resub::{ResubParams, resub_net};
use crate::rwr::{RewriteParams, from_inc, rewrite_net, to_inc};
use crate::storage::Storage;
use crate::sweep::{SweepError, SweepStats};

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
pub fn command_net(a: &IncAig, cmd: &str) -> Result<IncAig, NetError> {
    command_owned(a.clone(), cmd)
}

/// [`command_net`] on a network it consumes: no copy of the network is made for the command.
///
/// # Errors
/// As [`command_net`].
pub fn command_owned(a: IncAig, cmd: &str) -> Result<IncAig, NetError> {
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

/// Runs one command of [`RECIPE_A_COMMANDS`] on `x`, read as `read_aiger; strash` gives it.
///
/// # Errors
/// As [`command_net`].
pub fn command(x: &Xag, cmd: &str) -> Result<Xag, NetError> {
    Ok(from_inc(&command_net(&to_inc(x)?, cmd)?))
}

/// Runs the commands in order on the network in memory ([`command_net`]); the result is the
/// network after the last one.
///
/// # Errors
/// As [`command_net`].
pub fn run_commands(x: &Xag, cmds: &[&str]) -> Result<Xag, NetError> {
    let mut cur = to_inc(x)?;
    for c in cmds {
        cur = command_owned(cur, c)?;
    }
    Ok(from_inc(&cur))
}

/// The network after each command of [`RECIPE_A_COMMANDS`], in order.
///
/// # Errors
/// As [`command`].
pub fn recipe_a_steps(x: &Xag) -> Result<Vec<Xag>, NetError> {
    let mut cur = to_inc(x)?;
    let mut out = Vec::with_capacity(RECIPE_A_COMMANDS.len());
    for c in RECIPE_A_COMMANDS {
        cur = command_owned(cur, c)?;
        out.push(from_inc(&cur));
    }
    Ok(out)
}

/// `RECIPE_A` of the worker: the input as the reader strashes it, then the commands.
///
/// # Errors
/// As [`command`].
pub fn recipe_a(x: &Xag) -> Result<Xag, NetError> {
    let mut cur = to_inc(x)?;
    for c in RECIPE_A_COMMANDS {
        cur = command_owned(cur, c)?;
    }
    Ok(from_inc(&cur))
}

/// [`recipe_a`] with the network written as AIGER and read again after each command, so that the
/// next command sees the node order that `read_aiger; strash` of ABC gives (a walk from the
/// outputs, the lower fanin first). A diagnosis of the order of the nodes that the passes hand on:
/// ABC hands its own order on without a write.
///
/// # Errors
/// As [`command`].
pub fn recipe_a_renumbered(x: &Xag) -> Result<Xag, NetError> {
    let mut cur = x.clone();
    for c in RECIPE_A_COMMANDS {
        cur = from_aig(&command(&cur, c)?.to_aig())?;
    }
    Ok(cur)
}

/// `&get -n; &fraig -x -C <conflicts>; &put` (the sweep script without `&dc2`).
///
/// # Errors
/// The errors of [`fraig`].
pub fn sweep(x: &Xag, conflicts: u64, job: &Job) -> Result<(Xag, SweepStats), SweepError> {
    let p = FraigParams {
        conflicts: Some(conflicts.max(1)),
        ..FraigParams::default()
    };
    let s = fraig(x, &p, job)?;
    Ok((s.xag, s.stats))
}

/// Runs one command of the recipe on any [`Storage`], in place: `balance`, `rewrite [-z]`,
/// `refactor [-z]` and `resub [-K k] [-N n] [-z]` (defaults `-K 8 -N 1`), each the one copy of
/// its port. On an [`IncAig`] it is [`command_owned`] and on the session of a module the same
/// pass on the rows. The ids at the end of each command are those of the command (`rewrite`,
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
}

/// The script of the worker on the network of `s`, in one session, and the answers read back:
/// [`RECIPE_A_COMMANDS`] ([`command_in`]), the answer of the current script, and with two
/// `recipes` `&get -n` (`Aig_ManDupDfs`, the order of a walk from the outputs that
/// `from_inc` gives the sweep), `&fraig -x -C <conflicts>` ([`crate::fraig::fraig_in`]) and `&dc2`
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
    Ok(crate::plain::aig_of(&*s))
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
    use crate::fraig::fraig_in;
    if !s.aux().faults.skip_get_n {
        s.aig_dup_dfs();
    }
    let p = FraigParams {
        conflicts: Some(conflicts.max(1)),
        ..FraigParams::default()
    };
    fraig_in(s, &p, job).map_err(ScriptError::Sweep)?;
    dc2_in(s, Dc2Params::default());
    Ok(crate::plain::aig_of(&*s))
}
