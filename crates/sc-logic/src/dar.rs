//! `&dc2`: the heavy rewriting of the `dar` package, a port of ABC `&dc2`.
//!
//! Source: ABC `src/base/abcc/abcRewrite.c` (`Abc_CommandAbc9Dc2`: `fUpdateLevel = 1`),
//! `src/aig/gia/giaAig.c` (`Gia_ManCompress2`, `Gia_ManToAig`, `Gia_ManFromAig`),
//! `src/base/abci/abcDar.c` (`Abc_NtkToDar`), `src/opt/dar/darScript.c` (`Dar_ManCompress2`),
//! `darCore.c` (`Dar_ManDefaultRwrParams`, `Dar_ManRewrite`), `darCut.c` (`dar_cut.rs`),
//! `darLib.c` ([`crate::dar_lib`]), `darRefact.c` (`dar_refactor.rs`) and `darBalance.c`
//! (`dar_balance.rs`), with the Aig package of `src/aig/aig` ([`crate::inc::IncAig`],
//! `algo/aigpkg.rs`, [`crate::AigPackage`]), all of `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//! The method is Mishchenko, Chatterjee and Brayton, "DAG-aware AIG rewriting", DAC 2006.
//!
//! What the pass does. The script is `compress2` of ABC: rewrite (without the level rule),
//! refactor, balance, rewrite, rewrite with zero gain, balance, refactor with zero gain, rewrite
//! with zero gain, balance, each step on the network written again in the order of a walk from
//! the outputs. The rewrite step visits the AND nodes in id order; the 4-input cuts of a node
//! (at most 8, kept while the network changes) are matched to the class of their function in
//! the library of subgraphs; every kept subgraph (5 for each class) is priced in the current
//! network, a node that exists counting as free unless it is in the maximum fanout-free cone
//! (MFFC) of the root, and the best gain is taken (at least 1, with zero gain at least 0). The
//! root keeps its id and takes the structure of the replacement.
//!
//! The pass is serial per job: its decisions depend on the state the previous node left, as in
//! the source, so the walk over the nodes is inherently ordered and is not split (it costs time
//! in proportion to the network it is given, which for a whole module is the module; parallel
//! work on a body waits for a host that cuts the body into independent jobs). It is sized by the
//! network; no part grows with the design beyond the walk itself. The conversions of
//! `&get -n; &dc2; &put` are four rebuilds in place in the order of a walk from the outputs
//! ([`crate::AigPackage::aig_dup_dfs`]; `&get -n` and `&put` are the begin and the commit of a
//! rebuild), because the node order is what the pass depends on.
//!
//! [`dc2_in`] is the one copy of the script, on any [`Storage`]: an [`IncAig`] or the session of a
//! Bit IR module ([`crate::BitNet`]). On a session a cut does not cross a region tag, a node a
//! role holds is no root and ends a cone, a root that holds a role is not replaced by a node of
//! another region, and every gate made takes the tag and origin of the root it stands for; an XOR
//! row is a leaf and is copied over the images of its operands. On an `IncAig` none of this
//! changes the result.

use crate::dar_balance::balance_in;
use crate::dar_cut::{Cuts, SLOTS};
use crate::dar_lib::{Best, Eval, Query};
use crate::dar_refactor::{RefactorParams, refactor};
use crate::dec::{may_take_over, skips_root};
use crate::inc::IncAig;
use crate::net::{NetError, Xag};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::rwr::{from_inc, to_inc};
use crate::storage::Storage;

/// The value standing for no limit on the level (`ABC_INFINITY`).
pub(crate) const INFINITY: i32 = 1_000_000_000;

/// The options of `&dc2`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Dc2Params {
    /// Keep the levels (`-l` toggles it; on by default).
    pub update_level: bool,
}

impl Default for Dc2Params {
    fn default() -> Dc2Params {
        Dc2Params { update_level: true }
    }
}

/// The parameters of one rewrite step (`Dar_RwrPar_t` as `Dar_ManCompress2` sets them).
#[derive(Copy, Clone, Debug)]
struct RwrParams {
    update_level: bool,
    use_zeros: bool,
}

/// How often the cut memory is considered for a restart (`% 50000` in the source).
const RECYCLE_EVERY: u32 = 50_000;

/// `Dar_ManRewrite`: one pass over the nodes.
fn rewrite<S: Storage>(aig: &mut S, p: RwrParams, eval: &mut Eval) {
    let min_saved = i32::from(!p.use_zeros);
    aig.aig_cleanup();
    if p.update_level {
        aig.start_reverse_levels();
    }
    let mut cuts = Cuts::default();
    let n_old = aig.num_ids();
    let mut level_best = 0;
    let mut counter = 0u32;
    let mut id = 0;
    while id < aig.num_ids() {
        let cur = id;
        id += 1;
        if !aig.is_and(cur) || skips_root(&*aig, cur) {
            continue;
        }
        if cur > n_old {
            break;
        }
        counter += 1;
        if counter.is_multiple_of(RECYCLE_EVERY) && aig.aig_dag_size(cur) < cuts.nodes.len() / 100 {
            cuts.restart(aig);
        }
        cuts.clear(cur);
        cuts.compute_rec(aig, cur);
        if replace_trivial(aig, &mut cuts, cur, p.update_level) {
            continue;
        }
        let required = if aig.has_reverse_levels() {
            i32::try_from(aig.required_level(cur)).unwrap_or(INFINITY)
        } else {
            INFINITY
        };
        let mut best = Best::new(level_best);
        for cut in cuts.get(cur).map(|s| s.to_vec()).unwrap_or_default() {
            if !cut.used || cut.n < 3 {
                continue;
            }
            let mut leaves = [0u32; 4];
            leaves[..usize::from(cut.n)].copy_from_slice(&cut.leaves[..usize::from(cut.n)]);
            let q = Query {
                root: cur,
                leaves,
                truth: cut.truth,
                required,
                use_zeros: p.use_zeros,
            };
            eval.eval(aig, &q, &mut best);
        }
        level_best = best.level;
        if best.gain < min_saved {
            continue;
        }
        cuts.clear(cur);
        let prov = aig.prov(cur);
        let new = eval.build_best(aig, &best, prov);
        let new = new.not_if(aig.phase_real(new) != aig.phase_real(LocalLit::new(cur, false)));
        aig.aig_replace(cur, new, p.update_level);
    }
    if p.update_level {
        aig.stop_reverse_levels();
    }
}

/// A cut that is a constant or a single other node replaces the node at once.
fn replace_trivial<S: Storage>(aig: &mut S, cuts: &mut Cuts, id: u32, update_level: bool) -> bool {
    let Some(set) = cuts.get(id) else {
        return false;
    };
    let hit = set.iter().take(SLOTS).find(|c| {
        c.used
            && (c.n == 0
                || (c.n == 1
                    && c.leaves[0] != id
                    && aig.is_live(c.leaves[0])
                    && may_take_over(&*aig, id, c.leaves[0])))
    });
    let Some(c) = hit.copied() else {
        return false;
    };
    let new = if c.n == 0 {
        LocalLit::FALSE.not_if(c.truth != 0)
    } else {
        LocalLit::new(c.leaves[0], c.truth == 0x5555)
    };
    cuts.clear(id);
    aig.aig_replace(id, new, update_level);
    true
}

/// `Dar_ManCompress2`: the script on a network in the order of a walk from the outputs.
fn compress2<S: Storage>(a: &mut S, update_level: bool) {
    let mut eval = Eval::new();
    let mut step = |a: &mut S, level: bool, zeros: bool| {
        rewrite(
            a,
            RwrParams {
                update_level: level,
                use_zeros: zeros,
            },
            &mut eval,
        );
        a.aig_dup_dfs();
    };
    let refac = |a: &mut S, zeros: bool| {
        refactor(
            a,
            RefactorParams {
                update_level,
                use_zeros: zeros,
            },
        );
        a.aig_dup_dfs();
    };
    a.aig_dup_dfs();
    step(a, false, false);
    refac(a, false);
    balance_in(a, update_level);
    step(a, update_level, false);
    step(a, update_level, true);
    balance_in(a, update_level);
    refac(a, true);
    step(a, update_level, true);
    balance_in(a, update_level);
}

/// One of the steps of `Dar_ManCompress2` on the network as it is, the way the script runs it
/// (the level rule as given, no `Abc_NtkToDar` copy before it): `Dar_ManRewrite`,
/// `Dar_ManRefactor` or `Dar_ManBalance`, each followed by the copy in the order of a walk from the
/// outputs that the script makes after it, except the balance (it makes the new network). The
/// session labels `Dar_ManRewrite [-z]`, `Dar_ManRefactor [-z]` and `Dar_ManBalance` name these
/// steps; they are not ABC commands. A balance on its own first deletes what nothing reads, so
/// the counts of readers are those of the live network (in the script nothing is unread there).
#[cfg(any(test, feature = "testing"))]
pub fn dar_step_in<S: Storage>(a: &mut S, step: DarStep, update_level: bool, use_zeros: bool) {
    match step {
        DarStep::Rewrite => {
            rewrite(
                a,
                RwrParams {
                    update_level,
                    use_zeros,
                },
                &mut Eval::new(),
            );
            a.aig_dup_dfs();
        }
        DarStep::Refactor => {
            refactor(
                a,
                RefactorParams {
                    update_level,
                    use_zeros,
                },
            );
            a.aig_dup_dfs();
        }
        DarStep::Balance => {
            a.aig_cleanup();
            balance_in(a, update_level);
        }
    }
}

/// A step of `Dar_ManCompress2`, run alone by [`dar_step_in`].
#[cfg(any(test, feature = "testing"))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DarStep {
    /// `Dar_ManRewrite`.
    Rewrite,
    /// `Dar_ManRefactor`.
    Refactor,
    /// `Dar_ManBalance`.
    Balance,
}

/// `&get -n; &dc2; &put` (`Gia_ManCompress2`) on the network of `s` in place: heavy rewriting of
/// an AIG. `&get -n` and `&put` are the begin and the commit of a rebuild: the network is copied
/// three times in the order of a walk from the outputs before the script (`Abc_NtkToDar`,
/// `Gia_ManFromAig`, `Gia_ManToAig`; the script makes the fourth copy) and the script ends with a balance that makes the network
/// `&put` writes. On a session the caller commits.
pub fn dc2_in<S: Storage>(s: &mut S, params: Dc2Params) {
    s.aig_dup_dfs();
    s.aig_dup_dfs();
    s.aig_dup_dfs();
    compress2(s, params.update_level);
}

/// `&get -n; &dc2; &put` (`Gia_ManCompress2`): heavy rewriting of an AIG.
///
/// # Errors
/// A network with an XOR gate (the pass reads and writes AIGs; use [`crate::Xag::to_aig`]).
pub fn dc2(x: &Xag, params: Dc2Params) -> Result<Xag, NetError> {
    let mut a: IncAig = to_inc(x)?;
    dc2_in(&mut a, params);
    Ok(from_inc(&a))
}
