//! The script of the `abc` worker of `synth.logic_opt` as one native driver: the commands of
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

use crate::fraig::{FraigParams, fraig};
use crate::net::{NetError, Xag, from_aig};
use crate::refactor::{RefactorParams, refactor};
use crate::resub::{ResubParams, resub};
use crate::rwr::{RewriteParams, rewrite};
use crate::sweep::{SweepError, SweepStats};
use crate::{BalanceParams, balance};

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

/// Runs one command of [`RECIPE_A_COMMANDS`].
///
/// # Errors
/// A network a pass refuses, or a command that is not in the list.
pub fn command(x: &Xag, cmd: &str) -> Result<Xag, NetError> {
    let rw_z = RewriteParams {
        use_zeros: true,
        ..RewriteParams::default()
    };
    Ok(match cmd {
        "balance" => balance(x, None, BalanceParams::default())?,
        "rewrite" => rewrite(x, RewriteParams::default())?.0,
        "rewrite -z" => rewrite(x, rw_z)?.0,
        "refactor" => refactor(x, RefactorParams::default())?.0,
        "refactor -z" => refactor(x, RefactorParams::zeros())?.0,
        "resub -K 6 -N 2" => resub(x, ResubParams::new(6, 2))?.0,
        _ => return Err(NetError(format!("`{cmd}` is not a command of the recipe"))),
    })
}

/// The network after each command of [`RECIPE_A_COMMANDS`], in order.
///
/// # Errors
/// As [`command`].
pub fn recipe_a_steps(x: &Xag) -> Result<Vec<Xag>, NetError> {
    let mut cur = x.clone();
    let mut out = Vec::with_capacity(RECIPE_A_COMMANDS.len());
    for c in RECIPE_A_COMMANDS {
        cur = command(&cur, c)?;
        out.push(cur.clone());
    }
    Ok(out)
}

/// `RECIPE_A` of the worker: the input as the reader strashes it, then the commands.
///
/// # Errors
/// As [`command`].
pub fn recipe_a(x: &Xag) -> Result<Xag, NetError> {
    let mut cur = x.clone();
    for c in RECIPE_A_COMMANDS {
        cur = command(&cur, c)?;
    }
    Ok(cur)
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
