//! Pricing and building of a decomposition graph in a [`Storage`]: the one copy for the passes
//! that replace a cone by a graph (`rewrite`, `refactor`).
//!
//! Source: ABC `src/bool/dec/decAbc.c` (`Dec_GraphToNetworkCount`, `Dec_GraphToNetwork`),
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. A graph is anything with
//! leaves, AND nodes in creation order, and a root edge ([`DecShape`]): the 4-input subgraphs of
//! the rewriting library and the factored forms of [`crate::factor`].

use crate::algo::AigOps;
use crate::algo::aigmffc::AigMffc;
use crate::network::LocalLit;
use crate::storage::{Prov, Storage, is_input_node};
use crate::window::MffcScratch;

/// Whether the root loops of the node ports pass over `id`: a frozen node ([`crate::frozen`]: it
/// is never a root), or a node that nothing reads and a role holds. A replacement would only delete the cone it reads and move the role (`replace` has no
/// reader to change), so the node is no root. Without roles (`IncAig`) it is never true.
#[must_use]
pub fn skips_root<S: Storage>(aig: &S, id: u32) -> bool {
    (aig.num_fanouts(id) == 0 && aig.pinned(id) && !aig.aux().faults.visit_unread_roots)
        || (aig.frozen(id) && !aig.aux().faults.frozen_root_visited)
}

/// Whether `node` may take the place of `root`: no frozen node takes over (the root would merge
/// into it); a root that holds a role is not replaced by a
/// node outside its region tag (the role would move into another region). The constant and the
/// inputs are in no region, so they may take over. Without roles (`IncAig`) it is always true.
///
/// The limit of the rule: it is asked where a root is replaced by a chosen node. A fold inside
/// the cascade of `replace` (for example `L & 1` becoming `L`) can still move a role to a node of
/// another region; that follows from the function and is not refused.
#[must_use]
pub fn may_take_over<S: Storage>(aig: &S, root: u32, node: u32) -> bool {
    if node == 0 || is_input_node(aig, node) {
        return true;
    }
    // a root is never merged into a frozen node ([`crate::frozen`])
    if aig.frozen(node) && !aig.aux().faults.frozen_taken_over {
        return false;
    }
    !aig.pinned(root) || aig.tag(node) == aig.tag(root) || aig.aux().faults.pinned_root_across_tags
}

/// The shape of a decomposition graph. Nodes are numbered leaves first (`0..num_leaves`), then
/// the AND nodes in creation order. An edge is a node and a complement bit.
pub trait DecShape {
    /// The number of leaves.
    fn num_leaves(&self) -> usize;
    /// Whether the graph is a constant (the complement of the root says which).
    fn is_const(&self) -> bool;
    /// The root edge.
    fn root(&self) -> (usize, bool);
    /// The number of AND nodes.
    fn num_and(&self) -> usize;
    /// The two edges of AND node `k`.
    fn and_edges(&self, k: usize) -> [(usize, bool); 2];
}

/// `Dec_GraphToNetworkCount`: the number of nodes the graph adds to `aig` when its leaves are
/// `leaves`, the nodes of the MFFC of the root (labelled in `mffc`, a caller-owned scratch, so
/// nothing is written to the network) counting as new. `None` when more than `node_max` nodes
/// would be added, when a node would be the root itself or when a node would be above
/// `level_max`. A graph that is a constant or a leaf adds nothing.
#[must_use]
pub fn count_new<G: DecShape, S: Storage>(
    aig: &S,
    mffc: &MffcScratch,
    root: u32,
    g: &G,
    leaves: &[LocalLit],
    node_max: i64,
    level_max: i64,
) -> Option<i64> {
    count_new_with(
        aig,
        &|id| mffc.contains(id),
        root,
        g,
        leaves,
        node_max,
        level_max,
    )
    .map(|(n, _)| n)
}

/// [`count_new`] for the Aig package, whose MFFC label is the labels of an [`AigMffc`] walk
/// (the cone, and the visited support under the rule of `Aig_NodeMffcSupp`), with
/// the level the root of the graph would have in the network (0 for a
/// constant or a leaf), as `Dar_RefactTryGraph` leaves it in the root node of the graph.
#[must_use]
pub fn count_new_level<G: DecShape, S: Storage>(
    aig: &S,
    mffc: &AigMffc,
    root: u32,
    g: &G,
    leaves: &[LocalLit],
    node_max: i64,
    level_max: i64,
) -> Option<(i64, i64)> {
    count_new_with(
        aig,
        &|id| mffc.contains(id),
        root,
        g,
        leaves,
        node_max,
        level_max,
    )
}

/// The body of [`count_new_level`]: `in_mffc` says which nodes the replacement frees.
fn count_new_with<G: DecShape, S: Storage>(
    aig: &S,
    in_mffc: &dyn Fn(u32) -> bool,
    root: u32,
    g: &G,
    leaves: &[LocalLit],
    node_max: i64,
    level_max: i64,
) -> Option<(i64, i64)> {
    if g.is_const() {
        return Some((0, 0));
    }
    if g.root().0 < g.num_leaves() {
        // the root is replaced by a leaf
        return may_take_over(aig, root, leaves[g.root().0].node()).then_some((0, 0));
    }
    // Gates are looked up in the tag of the root: an equal gate of another region is not reused.
    let tag = if aig.aux().faults.build_in_tag0 {
        0
    } else {
        aig.tag(root)
    };
    let nl = g.num_leaves();
    let n = nl + g.num_and();
    // One row per graph node: its literal in the network (when it exists) and its level.
    let mut rows: Vec<(Option<LocalLit>, i64)> = vec![(None, 0); n];
    for i in 0..nl {
        rows[i] = (Some(leaves[i]), i64::from(aig.level(leaves[i].node())));
    }
    let mut counter = 0i64;
    for k in 0..g.num_and() {
        let [(i0, c0), (i1, c1)] = g.and_edges(k);
        let mut and = None;
        let (mut a0, mut a1) = (LocalLit::FALSE, LocalLit::FALSE);
        if let (Some(f0), Some(f1)) = (rows[i0].0, rows[i1].0) {
            a0 = f0.not_if(c0);
            a1 = f1.not_if(c1);
            and = aig.and_lookup_in(a0, a1, tag);
            if and.is_some_and(|l| l.node() == root) && !aig.aux().faults.root_not_refused {
                return None;
            }
        }
        if and.is_none_or(|l| in_mffc(l.node())) {
            counter += 1;
            if counter > node_max {
                return None;
            }
        }
        let mut new_level = 1 + rows[i0].1.max(rows[i1].1);
        if let Some(l) = and {
            if l.node() == 0 {
                new_level = 0;
            } else if l.node() == a0.node() {
                new_level = i64::from(aig.level(a0.node()));
            } else if l.node() == a1.node() {
                new_level = i64::from(aig.level(a1.node()));
            }
        }
        if new_level > level_max {
            return None;
        }
        rows[nl + k] = (and, new_level);
    }
    // the root of the graph is a node that exists: it takes the place of the root
    if let Some(l) = rows[g.root().0].0
        && !may_take_over(aig, root, l.node())
    {
        return None;
    }
    Some((counter, rows[g.root().0].1))
}

/// `Dec_GraphToNetwork`: builds the graph over `leaves` in `aig` (hashing, so existing nodes
/// are reused) and returns the root, complemented when `compl`. The gates it makes take `prov`,
/// the tag and origin of the root it replaces, and are looked up in that tag.
pub fn build<G: DecShape, S: Storage>(
    aig: &mut S,
    g: &G,
    leaves: &[LocalLit],
    compl: bool,
    prov: Prov,
) -> LocalLit {
    let prov = if aig.aux().faults.build_in_tag0 {
        Prov { tag: 0, ..prov }
    } else {
        prov
    };
    let (r, rc) = g.root();
    let rc = rc ^ compl;
    if g.is_const() {
        return LocalLit::TRUE.not_if(rc);
    }
    if r < g.num_leaves() {
        return leaves[r].not_if(rc);
    }
    let mut func: Vec<LocalLit> = leaves[..g.num_leaves()].to_vec();
    for k in 0..g.num_and() {
        let [(i0, c0), (i1, c1)] = g.and_edges(k);
        let a = func[i0].not_if(c0);
        let b = func[i1].not_if(c1);
        let l = aig.and_prov(a, b, prov);
        func.push(l);
    }
    func[r].not_if(rc)
}
