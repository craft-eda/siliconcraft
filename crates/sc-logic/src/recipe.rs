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

use sc_kernel::Job;

use crate::balance::{BalanceParams, balance_in};
use crate::fraig::{FraigParams, fraig};
use crate::inc::IncAig;
use crate::net::{NetError, Xag, from_aig};
use crate::refactor::{RefactorParams, refactor_net};
use crate::resub::{ResubParams, resub_net};
use crate::rwr::{RewriteParams, from_inc, rewrite_net, to_inc};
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
