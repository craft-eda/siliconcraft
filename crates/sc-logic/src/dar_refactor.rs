//! The refactoring of the `dar` package (the second step of `&dc2`): the cone of the maximum
//! fanout-free cone of a node, collapsed, covered and factored, in both polarities.
//!
//! Source: ABC `src/opt/dar/darRefact.c` (`Dar_ManDefaultRefParams`, `Dar_ManRefactor`,
//! `Dar_ManRefactorTryCuts`, `Dar_RefactTryGraph`, `Dar_RefactBuildGraph`), `src/aig/aig/aigMffc.c`
//! (`Aig_NodeMffcSupp`, `Aig_NodeMffcLabelCut`), `aigWin.c` (`Aig_ManFindCut`, here
//! [`crate::cut::reconv_cut`], the same procedure), `aigDfs.c` (`Aig_ObjCollectCut`),
//! `aigTruth.c` (`Aig_ManCutTruth`), `src/bool/kit/kitIsop.c`, `kitFactor.c` and `kitGraph.c`
//! (here [`crate::isop`] and [`crate::factor`]), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! What the pass does. Each AND node, in id order and once, is looked at when the cone it frees
//! (its MFFC, not looking more than 10 levels below it) has at least 2 nodes. The leaves of that
//! cone are the cut; a cut of more than 12 leaves is replaced by a reconvergence-driven cut of
//! 12. The function of the cone is covered (the function and its complement) and each cover is
//! factored into a graph; each graph is priced in the network like a rewriting subgraph; the
//! best gain wins, a shallower graph breaking a tie. A constant cone is replaced at once. The
//! root is replaced when the gain is at least 1 (with zero gain at least 0).
//!
//! Not ported: the extension of cuts (`fExtend`, off in `&dc2`) and the bi-decomposition manager
//! (not used).

use crate::dar::INFINITY;
use crate::dec::{self, DecShape};
use crate::factor::{DecGraph, factor};
use crate::isop::isop;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::refactor::cone_truth;
use crate::storage::Storage;

/// The smallest MFFC that is refactored (`nMffcMin`).
const MFFC_MIN: u32 = 2;
/// The most leaves of a cut (`nLeafMax`).
const LEAF_MAX: usize = 12;
/// The levels below the node the MFFC is followed (`Abc_MaxInt( 0, Aig_ObjLevel(pObj) - 10 )`).
const LEVELS_BELOW: u32 = 10;
/// The fanout limit of the reconvergence-driven cut.
const FANOUT_LIMIT: usize = 50;

/// The options of one refactoring step (`Dar_RefPar_t` as `Dar_ManCompress2` sets them).
#[derive(Copy, Clone, Debug)]
pub(crate) struct RefactorParams {
    pub update_level: bool,
    pub use_zeros: bool,
}

struct Best {
    gain: i64,
    graph: Option<DecGraph>,
    /// The level of the root of the graph in the network (`Kit_GraphRootLevel`).
    level: i64,
}

/// What a graph is priced against (`nNodesSaved`, its bound and the level limit).
#[derive(Copy, Clone)]
struct Pricing {
    saved: i64,
    node_max: i64,
    level_max: i64,
}

/// The factored form of a cover of `t` in one polarity, priced; keeps it in `best` when it wins.
fn try_polarity<S: Storage>(
    aig: &S,
    root: u32,
    leaves: &[LocalLit],
    t: &crate::tt::Tt,
    complemented: bool,
    q: Pricing,
    best: &mut Best,
) {
    let Some(cover) = isop(t, false) else {
        return;
    };
    let n = u8::try_from(leaves.len()).unwrap_or(u8::MAX);
    let graph = factor(&cover.cubes, complemented, n);
    let Some((added, level)) =
        dec::count_new_level(aig, root, &graph, leaves, q.node_max, q.level_max)
    else {
        return;
    };
    let gain = q.saved - added;
    let wins = best.gain < gain || (best.gain == gain && (graph.is_const() || level < best.level));
    if wins {
        best.gain = gain;
        best.level = level;
        best.graph = Some(graph);
    }
}

/// `Dar_ManRefactorTryCuts` for the one cut: the best graph and its gain.
fn try_cut<S: Storage>(
    aig: &mut S,
    root: u32,
    cut: &[u32],
    saved: u32,
    required: i64,
    use_zeros: bool,
) -> Best {
    let leaves: Vec<LocalLit> = cut.iter().map(|&i| LocalLit::new(i, false)).collect();
    let t = cone_truth(aig, root, cut);
    let mut best = Best {
        gain: -1,
        graph: None,
        level: 0,
    };
    if t.is_zero() || t.is_one() {
        let (size, _) = aig.aig_mffc_supp(root, 0);
        let mut g = if t.is_zero() {
            DecGraph::const0()
        } else {
            DecGraph::const1()
        };
        g.leaves = u32::try_from(cut.len()).unwrap_or(0);
        best.gain = i64::from(size);
        best.graph = Some(g);
        return best;
    }
    let q = Pricing {
        saved: i64::from(saved),
        node_max: i64::from(saved) - i64::from(!use_zeros),
        level_max: required,
    };
    try_polarity(aig, root, &leaves, &t, false, q, &mut best);
    try_polarity(aig, root, &leaves, &!t.clone(), true, q, &mut best);
    best
}

/// `Dar_ManRefactor`: one pass over the nodes.
pub(crate) fn refactor<S: Storage>(aig: &mut S, p: RefactorParams) {
    aig.aig_cleanup();
    if p.update_level {
        aig.start_reverse_levels();
    }
    let n_old = aig.num_ids();
    let mut id = 0;
    while id < aig.num_ids() {
        let cur = id;
        id += 1;
        if !aig.is_and(cur) || dec::skips_root(&*aig, cur) {
            continue;
        }
        if cur > n_old {
            break;
        }
        refactor_node(aig, cur, p);
    }
    if p.update_level {
        aig.stop_reverse_levels();
    }
    aig.aig_cleanup();
}

fn refactor_node<S: Storage>(aig: &mut S, cur: u32, p: RefactorParams) {
    let level_min = aig.level(cur).saturating_sub(LEVELS_BELOW);
    let (mut saved, mut cut) = aig.aig_mffc_supp(cur, level_min);
    if saved < MFFC_MIN {
        return;
    }
    if cut.len() > LEAF_MAX {
        let Some(c) = crate::cut::reconv_cut(aig, cur, LEAF_MAX, FANOUT_LIMIT) else {
            return;
        };
        cut = c;
        saved = aig.aig_mffc_label(cur, &cut);
    }
    if cut.is_empty() {
        return;
    }
    let required = if aig.has_reverse_levels() {
        aig.required_level(cur)
    } else {
        i64::from(INFINITY)
    };
    let best = try_cut(aig, cur, &cut, saved, required, p.use_zeros);
    let Some(graph) = best.graph else {
        return;
    };
    if !(best.gain > 0 || (best.gain == 0 && p.use_zeros)) {
        return;
    }
    let leaves: Vec<LocalLit> = cut.iter().map(|&i| LocalLit::new(i, false)).collect();
    let prov = aig.prov(cur);
    let new = dec::build(aig, &graph, &leaves, false, prov);
    aig.aig_replace(cur, new, p.update_level);
}
