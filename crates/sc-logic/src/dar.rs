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
//! The pass is serial: its decisions depend on the state the previous node left, as in the
//! source. It is sized by the network; no part grows with the design beyond the walk itself.
//! The conversions of `&get -n; &dc2; &put` are reproduced as copies in the order of a walk
//! from the outputs, because the node order is what the pass depends on.

use crate::dar_balance::balance;
use crate::dar_cut::{Cuts, SLOTS};
use crate::dar_lib::{Best, Eval, Query};
use crate::dar_refactor::{RefactorParams, refactor};
use crate::inc::IncAig;
use crate::net::{NetError, Xag};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::rwr::{from_inc, to_inc};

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
fn rewrite(aig: &mut IncAig, p: RwrParams, eval: &mut Eval) {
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
        if !aig.is_and(cur) {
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
        let new = eval.build_best(aig, &best);
        let new = new.not_if(aig.phase_real(new) != aig.phase_real(LocalLit::new(cur, false)));
        aig.aig_replace(cur, new, p.update_level);
    }
    if p.update_level {
        aig.stop_reverse_levels();
    }
}

/// A cut that is a constant or a single other node replaces the node at once.
fn replace_trivial(aig: &mut IncAig, cuts: &mut Cuts, id: u32, update_level: bool) -> bool {
    let Some(set) = cuts.get(id) else {
        return false;
    };
    let hit = set.iter().take(SLOTS).find(|c| {
        c.used && (c.n == 0 || (c.n == 1 && c.leaves[0] != id && aig.is_live(c.leaves[0])))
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
fn compress2(aig: &IncAig, update_level: bool) -> IncAig {
    let mut eval = Eval::new();
    let mut a = aig.aig_dup_dfs_copy();
    let mut step = |a: &mut IncAig, level: bool, zeros: bool| {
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
    let refac = |a: &mut IncAig, zeros: bool| {
        refactor(
            a,
            RefactorParams {
                update_level,
                use_zeros: zeros,
            },
        );
        a.aig_dup_dfs();
    };
    step(&mut a, false, false);
    refac(&mut a, false);
    a = balance(&a, update_level);
    step(&mut a, update_level, false);
    step(&mut a, update_level, true);
    a = balance(&a, update_level);
    refac(&mut a, true);
    step(&mut a, update_level, true);
    balance(&a, update_level)
}

/// `&get -n; &dc2; &put` (`Gia_ManCompress2`): heavy rewriting of an AIG.
///
/// # Errors
/// A network with an XOR gate (the pass reads and writes AIGs; use [`crate::Xag::to_aig`]).
pub fn dc2(x: &Xag, params: Dc2Params) -> Result<Xag, NetError> {
    // `Abc_NtkToDar`, `Gia_ManFromAig` and `Gia_ManToAig` each copy the network in the order of
    // a walk from the outputs
    let mut a = to_inc(x)?;
    a.aig_dup_dfs();
    a.aig_dup_dfs();
    a.aig_dup_dfs();
    let r = compress2(&a, params.update_level);
    Ok(from_inc(&r))
}
