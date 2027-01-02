//! Priority k-feasible cuts with truth tables.
//!
//! A cut of a node is a set of at most `k` nodes (its leaves) such that every path from an
//! input to the node passes a leaf; its table is the function of the node over the leaves, with
//! leaf `i` (the leaves are sorted by node number) as variable `i`. The cuts of a gate are the
//! merges of one cut of each fanin that have at most `k` leaves, without the cuts that another
//! cut dominates (a cut whose leaves are a subset), plus the trivial cut of the node itself.
//!
//! Two orders of the cut list are ported, because a rewriting pass takes the first cut that
//! gives the best gain and so depends on the order ([`CutOrder`]):
//!
//! - `CutOrder::Abc`: ABC `src/opt/cut/cutNode.c` (`Cut_NodeComputeCuts`,
//!   `Cut_NodeDoComputeCuts`, `Cut_CutFilterOne`, `Cut_CutProcessTwo`), `cutMerge.c`
//!   (`Cut_CutMergeTwo`), `cutTruth.c` (`Cut_TruthCompute`) and `abcCut.c`
//!   (`Abc_NodeGetCutsRecursive`), `YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185`.
//!   The list holds the trivial cut first, then the cuts by number of leaves, in the order they
//!   were found; at most `limit` cuts. Cuts are computed on demand and kept until
//!   [`CutStore::forget`], as ABC keeps them by node number while the network changes.
//! - `CutOrder::Mockturtle`: `include/mockturtle/algorithms/cut_enumeration.hpp`
//!   (`merge_cuts2`) and `utils/cuts.hpp` (`cut_set::insert`, `is_dominated`, `limit`),
//!   `lsils/mockturtle` at `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`. The list is sorted by
//!   number of leaves (a new cut goes before the cuts of its size), at most 25 cuts are held
//!   while merging, `limit - 1` are kept and the trivial cut is last.
//!
//! Restructured against the sources: cuts are plain values (up to 6 leaves and a `u64` table)
//! in one vector for each node, the table is computed with [`crate::tt::expand`] and the graph
//! is a trait so the same code runs on every network that is read through
//! [`Network`]. The signature of a cut is a filter only (as in both sources): a result never depends
//! on it. The sort key of mockturtle's `cut_enumeration_update_cut` is the default (the number
//! of leaves).

use std::borrow::Cow;

use crate::net::Kind;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::storage::{FaninView, Obj, Storage};
use crate::tt::expand;

/// The most leaves of a cut.
pub const MAX_LEAVES: usize = 6;

/// A cut: sorted leaves and the function of the node over them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    leaves: [u32; MAX_LEAVES],
    len: u8,
    sign: u64,
    tt: u64,
}

impl Cut {
    fn new(leaves: &[u32], tt: u64) -> Cut {
        let mut l = [0; MAX_LEAVES];
        l[..leaves.len()].copy_from_slice(leaves);
        let sign = leaves.iter().fold(0, |s, &n| s | (1u64 << (n % 64)));
        Cut {
            leaves: l,
            len: u8::try_from(leaves.len()).unwrap_or(0),
            sign,
            tt,
        }
    }

    /// The leaves, sorted by node number.
    #[must_use]
    pub fn leaves(&self) -> &[u32] {
        &self.leaves[..usize::from(self.len)]
    }

    /// The number of leaves.
    #[must_use]
    pub fn num_leaves(&self) -> usize {
        usize::from(self.len)
    }

    /// The function of the node over the leaves: row `r` is bit `r`, leaf `i` is bit `i` of
    /// `r`; only the low `2^num_leaves` bits are used.
    #[must_use]
    pub fn truth(&self) -> u64 {
        self.tt
    }

    /// Whether the cut is the node itself.
    #[must_use]
    pub fn is_trivial(&self, node: u32) -> bool {
        self.len == 1 && self.leaves[0] == node
    }

    /// Whether the leaves of `self` are among the leaves of `other`.
    #[must_use]
    pub fn dominates(&self, other: &Cut) -> bool {
        if self.len > other.len || self.sign & other.sign != self.sign {
            return false;
        }
        let o = other.leaves();
        self.leaves().iter().all(|l| o.binary_search(l).is_ok())
    }
}

/// The order of the cut list of a node.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CutOrder {
    /// ABC: trivial cut, then by number of leaves in the order found.
    Abc,
    /// mockturtle: by number of leaves, newest first, trivial cut last.
    Mockturtle,
}

/// The parameters of a cut computation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CutParams {
    /// The most leaves of a cut, at most [`MAX_LEAVES`].
    pub k: u8,
    /// The most cuts of a node, with the trivial cut.
    pub limit: usize,
    /// The order of the list.
    pub order: CutOrder,
}

impl CutParams {
    /// The parameters of `Abc_NtkStartCutManForRewrite` (`src/base/abci/abcRewrite.c`): 4
    /// leaves, 250 cuts, dominated cuts filtered.
    #[must_use]
    pub const fn abc_rewrite() -> CutParams {
        CutParams {
            k: 4,
            limit: 250,
            order: CutOrder::Abc,
        }
    }

    /// The defaults of `cut_enumeration_params` (`cut_enumeration.hpp`): 4 leaves, 25 cuts.
    #[must_use]
    pub const fn mockturtle() -> CutParams {
        CutParams {
            k: 4,
            limit: 25,
            order: CutOrder::Mockturtle,
        }
    }
}

/// The mockturtle cut set holds this many cuts while merging (`network_cuts::max_cut_num`).
const MT_CAPACITY: usize = 26;

/// A cut of at most [`PACKED_LEAVES`] leaves, as a dense store of such cuts keeps it: 20 bytes
/// where a [`Cut`] takes 48. The signature is made again from the leaves when the cut is read.
#[derive(Copy, Clone, Debug)]
struct Packed {
    leaves: [u32; PACKED_LEAVES],
    tt: u16,
    len: u8,
}

const _: () = assert!(std::mem::size_of::<Packed>() == 20);

/// The most leaves of a cut that a dense store keeps packed.
const PACKED_LEAVES: usize = 4;

impl Packed {
    fn pack(c: &Cut) -> Packed {
        debug_assert!(
            c.tt >> 16 == 0,
            "a cut of at most four leaves has a 16-bit table"
        );
        let mut leaves = [0; PACKED_LEAVES];
        leaves[..c.leaves().len()].copy_from_slice(c.leaves());
        Packed {
            leaves,
            // a cut of at most four leaves has a table of at most 16 bits
            tt: u16::try_from(c.tt).unwrap_or(0),
            len: c.len,
        }
    }

    fn unpack(&self) -> Cut {
        Cut::new(&self.leaves[..usize::from(self.len)], u64::from(self.tt))
    }
}

/// The cuts of the nodes of a network.
///
/// Memory: a dense store with `k` of at most four (the rewrite bank holds a set for
/// every node of a body) keeps 20 bytes for each cut and 16 for each node; the sets of a larger
/// `k` and of a sparse store are plain [`Cut`]s.
#[derive(Clone, Debug)]
pub struct CutStore {
    params: CutParams,
    /// The sets of a dense store with `k` above [`PACKED_LEAVES`], by node.
    sets: Vec<Option<Box<[Cut]>>>,
    /// The sets of a dense store with `k` of at most [`PACKED_LEAVES`], by node.
    packed: Vec<Option<Box<[Packed]>>>,
    /// The sets of a sparse store ([`CutStore::sparse`]), by node.
    sparse: Option<std::collections::BTreeMap<u32, Vec<Cut>>>,
    limit_hits: u64,
}

impl CutStore {
    /// An empty store.
    ///
    /// # Panics
    /// When `params.k` is 0 or above [`MAX_LEAVES`], or `params.limit` is 0.
    #[must_use]
    pub fn new(params: CutParams) -> CutStore {
        assert!(
            (1..=MAX_LEAVES).contains(&usize::from(params.k)) && params.limit > 0,
            "cut parameters {params:?}"
        );
        CutStore {
            params,
            sets: Vec::new(),
            packed: Vec::new(),
            sparse: None,
            limit_hits: 0,
        }
    }

    /// An empty store that keeps the sets of the nodes it computes in an ordered map, so its
    /// memory follows the number of nodes with a set and not the largest node number: for a
    /// window of a large network.
    ///
    /// # Panics
    /// As [`CutStore::new`].
    #[must_use]
    pub fn sparse(params: CutParams) -> CutStore {
        let mut s = CutStore::new(params);
        s.sparse = Some(std::collections::BTreeMap::new());
        s
    }

    /// Whether a dense store keeps its sets packed.
    fn is_packed(&self) -> bool {
        usize::from(self.params.k) <= PACKED_LEAVES
    }

    /// Stores the set of `node`.
    fn put(&mut self, node: u32, set: Vec<Cut>) {
        if let Some(m) = &mut self.sparse {
            m.insert(node, set);
        } else if self.is_packed() {
            let packed: Box<[Packed]> = set.iter().map(Packed::pack).collect();
            *Self::slot(&mut self.packed, node) = Some(packed);
        } else {
            *Self::slot(&mut self.sets, node) = Some(set.into_boxed_slice());
        }
    }

    /// The parameters.
    #[must_use]
    pub fn params(&self) -> CutParams {
        self.params
    }

    /// How many nodes reached the limit of cuts (ABC `nCutsLimit`).
    #[must_use]
    pub fn limit_hits(&self) -> u64 {
        self.limit_hits
    }

    fn slot<T>(table: &mut Vec<Option<Box<[T]>>>, node: u32) -> &mut Option<Box<[T]>> {
        let i = node as usize;
        if table.len() <= i {
            table.resize_with(i + 1, || None);
        }
        &mut table[i]
    }

    /// The cuts of `node`, `None` when they are not computed (or the node is a constant in the
    /// ABC order). Borrowed from the store, except in a dense store of packed cuts, where the
    /// list is made from the packed cuts.
    #[must_use]
    pub fn get(&self, node: u32) -> Option<Cow<'_, [Cut]>> {
        if let Some(m) = &self.sparse {
            return m.get(&node).map(|v| Cow::Borrowed(v.as_slice()));
        }
        if self.is_packed() {
            let p = self.packed.get(node as usize)?.as_deref()?;
            return Some(Cow::Owned(p.iter().map(Packed::unpack).collect()));
        }
        self.sets.get(node as usize)?.as_deref().map(Cow::Borrowed)
    }

    /// Whether `node` has cuts: [`CutStore::get`] without making the list.
    #[must_use]
    pub fn has(&self, node: u32) -> bool {
        if let Some(m) = &self.sparse {
            m.contains_key(&node)
        } else if self.is_packed() {
            self.packed.get(node as usize).is_some_and(Option::is_some)
        } else {
            self.sets.get(node as usize).is_some_and(Option::is_some)
        }
    }

    /// Whether the cuts of `node` are `set`, without making the list.
    #[must_use]
    pub fn holds(&self, node: u32, set: &[Cut]) -> bool {
        if self.is_packed() && self.sparse.is_none() {
            return self
                .packed
                .get(node as usize)
                .and_then(|p| p.as_deref())
                .is_some_and(|p| {
                    p.len() == set.len() && p.iter().zip(set).all(|(a, b)| a.unpack() == *b)
                });
        }
        self.get(node).as_deref() == Some(set)
    }

    /// The bytes of the cut sets: the table of sets and the cuts of every set (in use and
    /// allocated), for the measurements of memory.
    #[must_use]
    pub fn footprint(&self) -> craft_bit::Bytes {
        let mut b = craft_bit::Bytes::of_vec(&self.sets) + craft_bit::Bytes::of_vec(&self.packed);
        for set in self.sets.iter().flatten() {
            b += craft_bit::Bytes::exact(std::mem::size_of_val(&**set) as u64);
        }
        for set in self.packed.iter().flatten() {
            b += craft_bit::Bytes::exact(std::mem::size_of_val(&**set) as u64);
        }
        if let Some(m) = &self.sparse {
            for set in m.values() {
                b += craft_bit::Bytes::of_vec(set);
            }
        }
        b
    }

    /// Gives an input the cut of itself (`Cut_NodeSetTriv`, `add_unit_cut`).
    pub fn set_input(&mut self, node: u32) {
        self.put(node, vec![Cut::new(&[node], 0b10)]);
    }

    /// Gives the constant its set: the empty cut in the mockturtle order (`add_zero_cut`), no
    /// set in the ABC order (the constant has no cuts there).
    pub fn set_constant(&mut self, node: u32) {
        if self.params.order == CutOrder::Mockturtle {
            self.put(node, vec![Cut::new(&[], 0)]);
        }
    }

    /// Drops the cuts of `node`, so they are computed again from the fanins.
    pub fn forget(&mut self, node: u32) {
        if let Some(m) = &mut self.sparse {
            m.remove(&node);
        } else if self.is_packed() {
            if let Some(s) = self.packed.get_mut(node as usize) {
                *s = None;
            }
        } else if let Some(s) = self.sets.get_mut(node as usize) {
            *s = None;
        }
    }

    /// Computes the cuts of the gate `node` from the sets of its fanins (a missing set counts
    /// as no cuts) and stores them. `ABC` `Abc_NodeGetCuts`.
    ///
    /// # Panics
    /// When `node` is not a gate of `g`.
    pub fn compute<G: Network>(&mut self, g: &G, node: u32) {
        // Not a gate: the cuts it has, if any, stay as they are.
        if let Some((set, hits)) = self.compute_set(g, node) {
            self.limit_hits += hits;
            self.put(node, set);
        }
    }

    /// The set of cuts of the gate `node` from the sets of its fanins that this store holds, and
    /// the number of times the limit was hit, without storing it: the read-only half of
    /// [`CutStore::compute`], so the sets of the nodes of one level can be made in parallel and
    /// stored afterwards with [`CutStore::store`]. `None` when `node` is not a gate.
    pub fn compute_set<G: Network>(&self, g: &G, node: u32) -> Option<(Vec<Cut>, u64)> {
        let get = |n: u32| self.get(n);
        let (kind, f) = g.cut_gate(node)?;
        // One tag compare for each fanin: a fanin of another tag is a leaf, its trivial cut only
        // (built when it is picked, so nothing extra runs without tags).
        let tag = g.cut_tag(node);
        let cross = f.map(|l| g.cut_tag(l.node()) != tag || g.cut_barrier(l.node()));
        let have = (
            cross[0] || self.has(f[0].node()),
            cross[1] || self.has(f[1].node()),
        );
        let pick = |i: usize| -> Cow<'_, [Cut]> {
            if cross[i] {
                Cow::Owned(vec![Cut::new(&[f[i].node()], 0b10)])
            } else {
                get(f[i].node()).unwrap_or_default()
            }
        };
        let (l0, l1) = (pick(0), pick(1));
        Some(match self.params.order {
            CutOrder::Abc => self.compute_abc(node, kind, f, &l0, &l1, have.0 && have.1),
            CutOrder::Mockturtle => (self.compute_mt(node, kind, f, &l0, &l1), 0),
        })
    }

    /// Stores a set made by [`CutStore::compute_set`] and counts its limit hits.
    pub fn store(&mut self, node: u32, set: Vec<Cut>, hits: u64) {
        self.limit_hits += hits;
        self.put(node, set);
    }

    /// Computes the cuts of `node` and of every fanin below it that has none, fanin 0 first
    /// (`Abc_NodeGetCutsRecursive`), without recursion in the host stack.
    pub fn compute_recursive<G: Network>(&mut self, g: &G, node: u32) {
        self.recursive(g, node, |_, _| false);
    }

    /// [`CutStore::compute_recursive`] on a storage: a node that has no cuts and is not a gate of
    /// [`Network::cut_gate`] gets the cut of itself when it is an [`Obj::Input`], so an XOR row of
    /// a session (an input in the AND view, with no seed when it is made or its cuts are
    /// forgotten) is a leaf of the cuts of its readers.
    pub fn compute_recursive_in<S: Storage>(&mut self, g: &S, node: u32) {
        self.recursive(g, node, |g, n| {
            !g.aux().faults.xor_leaf_unseeded && matches!(g.obj(n), Obj::Input)
        });
    }

    fn recursive<G: Network>(&mut self, g: &G, node: u32, seed: impl Fn(&G, u32) -> bool) {
        // Post-order with an explicit stack: (node, fanins pushed).
        let mut stack = vec![(node, false)];
        while let Some((n, expanded)) = stack.pop() {
            if self.has(n) {
                continue;
            }
            let Some((_, f)) = g.cut_gate(n) else {
                if seed(g, n) {
                    self.set_input(n);
                }
                continue;
            };
            if expanded {
                self.compute(g, n);
            } else {
                stack.push((n, true));
                stack.push((f[1].node(), false));
                stack.push((f[0].node(), false));
            }
        }
    }

    fn cut_table(kind: Kind, fa: LocalLit, fb: LocalLit, merged: &[u32], a: &Cut, b: &Cut) -> u64 {
        let pos = |c: &Cut| -> ([u8; MAX_LEAVES], usize) {
            let mut out = [0u8; MAX_LEAVES];
            for (o, l) in out.iter_mut().zip(c.leaves()) {
                let p = merged.iter().position(|m| m == l).unwrap_or(0);
                *o = u8::try_from(p).unwrap_or(0);
            }
            (out, c.leaves().len())
        };
        let n = u8::try_from(merged.len()).unwrap_or(0);
        let full = if n >= 6 {
            u64::MAX
        } else {
            (1u64 << (1u32 << n)) - 1
        };
        let (pa, la) = pos(a);
        let (pb, lb) = pos(b);
        let mut ta = expand(a.tt, n, &pa[..la]);
        let mut tb = expand(b.tt, n, &pb[..lb]);
        if fa.is_compl() {
            ta = !ta & full;
        }
        if fb.is_compl() {
            tb = !tb & full;
        }
        match kind {
            Kind::And => ta & tb,
            Kind::Xor => ta ^ tb,
        }
    }

    /// The sorted union of the leaves of two cuts, `None` when it has more than `k`.
    fn merge(&self, a: &Cut, b: &Cut) -> Option<([u32; MAX_LEAVES], usize)> {
        let k = usize::from(self.params.k);
        let (x, y) = (a.leaves(), b.leaves());
        let mut out = [0u32; MAX_LEAVES];
        let mut n = 0;
        let (mut i, mut j) = (0, 0);
        while i < x.len() || j < y.len() {
            let v = match (x.get(i), y.get(j)) {
                (Some(&p), Some(&q)) if p == q => {
                    i += 1;
                    j += 1;
                    p
                }
                (Some(&p), Some(&q)) if p < q => {
                    i += 1;
                    p
                }
                (Some(&p), None) => {
                    i += 1;
                    p
                }
                (_, Some(&q)) => {
                    j += 1;
                    q
                }
                (None, None) => break,
            };
            if n == k {
                return None;
            }
            out[n] = v;
            n += 1;
        }
        Some((out, n))
    }

    /// `Cut_NodeComputeCuts` for one node: the cuts and the number of times the limit was hit.
    fn compute_abc(
        &self,
        node: u32,
        kind: Kind,
        f: [LocalLit; 2],
        l0: &[Cut],
        l1: &[Cut],
        both: bool,
    ) -> (Vec<Cut>, u64) {
        let k = usize::from(self.params.k);
        // One list; it is kept by number of leaves (the buckets of the source in order, the
        // trivial cut first).
        let mut list: Vec<Cut> = Vec::with_capacity(8);
        list.push(Cut::new(&[node], 0b10));
        let mut hits = 0u64;
        if both {
            let small0 = l0.iter().take_while(|c| c.num_leaves() < k).count();
            let small1 = l1.iter().take_while(|c| c.num_leaves() < k).count();
            let (s0, big0) = l0.split_at(small0);
            let (s1, big1) = l1.split_at(small1);
            // One pair: false when the limit stops the node.
            let mut pair = |a: &Cut, b: &Cut| -> bool {
                // The union has at least as many leaves as it has distinct bits in the
                // signature, so more than `k` bits cannot merge: the answer `merge` gives
                // (`None`), without the merge.
                if (a.sign | b.sign).count_ones() as usize > k {
                    return true;
                }
                let Some((merged, len)) = self.merge(a, b) else {
                    return true;
                };
                let merged = &merged[..len];
                let mut cut = Cut::new(merged, 0);
                // Filter: dominated by a cut of at most the same size, from 2 leaves up. The
                // list is ordered by size (the trivial cut first), so the scan ends at the first
                // cut that is larger.
                for t in &list {
                    let n = t.num_leaves();
                    if n > len {
                        break;
                    }
                    if n >= 2 && t.dominates(&cut) {
                        return true;
                    }
                }
                // Insert after the cuts of at most `len` leaves: the order of the buckets. Only
                // the larger cuts, which come after that place, can be dominated by this one:
                // remove those.
                let at = list.partition_point(|t| t.num_leaves() <= len);
                let mut kept = at;
                for r in at..list.len() {
                    if !cut.dominates(&list[r]) {
                        list[kept] = list[r];
                        kept += 1;
                    }
                }
                list.truncate(kept);
                cut.tt = Self::cut_table(kind, f[0], f[1], merged, a, b);
                list.insert(at, cut);
                if list.len() == self.params.limit {
                    hits += 1;
                    return false;
                }
                true
            };
            'all: {
                for a in s0 {
                    for b in s1 {
                        if !pair(a, b) {
                            break 'all;
                        }
                    }
                }
                for a in s0 {
                    for b in big1 {
                        if a.sign & b.sign == a.sign && !pair(a, b) {
                            break 'all;
                        }
                    }
                }
                for b in s1 {
                    for a in big0 {
                        if a.sign & b.sign == b.sign && !pair(a, b) {
                            break 'all;
                        }
                    }
                }
                for a in big0 {
                    for b in big1 {
                        if a.sign == b.sign && a.leaves() == b.leaves() && !pair(a, b) {
                            break 'all;
                        }
                    }
                }
            }
        }
        // The set stays in the store until `forget`: no slack.
        list.shrink_to_fit();
        (list, hits)
    }

    /// `merge_cuts2` of mockturtle for one node.
    fn compute_mt(
        &self,
        node: u32,
        kind: Kind,
        f: [LocalLit; 2],
        l0: &[Cut],
        l1: &[Cut],
    ) -> Vec<Cut> {
        let mut set: Vec<Cut> = Vec::new();
        for a in l0 {
            for b in l1 {
                let Some((merged, len)) = self.merge(a, b) else {
                    continue;
                };
                let merged = &merged[..len];
                let mut cut = Cut::new(merged, 0);
                if set.iter().any(|t| t.dominates(&cut)) {
                    continue;
                }
                cut.tt = Self::cut_table(kind, f[0], f[1], merged, a, b);
                // Remove the cuts the new one dominates, then insert before the first cut that
                // is not smaller (lower bound on the number of leaves).
                set.retain(|t| !cut.dominates(t));
                let at = set.partition_point(|t| t.num_leaves() < cut.num_leaves());
                if set.len() == MT_CAPACITY {
                    if at == set.len() {
                        continue;
                    }
                    set.pop();
                }
                set.insert(at, cut);
            }
        }
        set.truncate(self.params.limit - 1);
        if set.len() > 1 || set.first().is_some_and(|c| c.num_leaves() > 1) {
            set.push(Cut::new(&[node], 0b10));
        }
        set
    }
}

/// The cuts of every node of `net`: the constant, then every node in id order through
/// [`CutStore::compute_recursive_in`] (a node that is an input of the storage, a cut point of a
/// session or an XOR row, has the cut of itself; the ids need not be topological).
#[must_use]
pub fn enumerate<S: Storage>(net: &S, params: CutParams) -> CutStore {
    let mut s = CutStore::new(params);
    s.set_constant(0);
    for n in 1..net.num_ids() {
        s.compute_recursive_in(net, n);
    }
    s
}

/// The cost of taking `node` out of the leaves of a reconvergence-driven cut
/// (`Abc_NodeGetLeafCostOne`): the number of leaves it brings in, or 999 when it cannot be
/// expanded.
fn leaf_cost<S: FaninView + ?Sized>(
    g: &S,
    visited: &[u32],
    node: u32,
    fanin_stop: usize,
    root_tag: u32,
) -> u32 {
    let Some(f) = g.view_fanins(node) else {
        // an input (or the constant) cannot be expanded
        return 999;
    };
    if g.view_tag(node) != root_tag || g.view_barrier(node) {
        // a node of another region is a leaf of the cut
        return 999;
    }
    let new = |l: LocalLit| u32::from(!visited.contains(&l.node()));
    let cost = new(f[0]) + new(f[1]);
    if cost < 2 {
        return cost;
    }
    if g.view_fanouts(node) > fanin_stop {
        return 999;
    }
    cost
}

/// A reconvergence-driven cut of `root` with at most `size_max` leaves, as ABC builds it
/// (`Abc_NodeFindCut` without the containing cone).
///
/// The cut starts as the two fanins of the root. Each step removes the leaf that brings in the
/// fewest new leaves (a leaf with a fanin already inside the construction zone costs less; the
/// leaf of the higher level wins a tie, the first one in the list wins a tie of the level;
/// leaves with more than `fanin_stop` fanouts that bring two new leaves are not expanded), puts
/// its fanins at the end of the list and stops when the best leaf would take the cut above
/// `size_max`. The order of the returned leaves is the order of the source (the variable order
/// of the function of the cone).
///
/// Source: ABC `src/base/abci/abcReconv.c` (`Abc_NodeFindCut`, `Abc_NodeBuildCutLevelOne_int`,
/// `Abc_NodeGetLeafCostOne`), `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
/// The method is Mishchenko, Chatterjee and Brayton, "DAG-aware AIG rewriting", DAC 2006, and
/// Mishchenko and Brayton, "Scalable don't-care-based logic optimization and resynthesis",
/// FPGA 2009, for the cut. The two-level variant of the source (`Abc_NodeBuildCutLevelTwo_int`,
/// unused there) and the containing cone for don't cares are not ported. Restructured: the
/// construction zone is a short list of node numbers, not a mark on every node, so a call costs
/// in proportion to the cone.
///
/// Gates are the nodes with fanins in the view ([`FaninView::view_fanins`]). Over a session
/// (`Storage`) that is the AND view: an XOR row is a leaf that is never expanded. Over
/// [`crate::BitView`] an XOR node is a gate too, so an XOR root gives a cut.
///
/// `None` when `root` is not a gate of the view.
#[must_use]
pub fn reconv_cut<S: FaninView + ?Sized>(
    g: &S,
    root: u32,
    size_max: usize,
    fanin_stop: usize,
) -> Option<Vec<u32>> {
    let f = g.view_fanins(root)?;
    let root_tag = g.view_tag(root);
    let mut visited: Vec<u32> = Vec::with_capacity(32);
    visited.extend([root, f[0].node(), f[1].node()]);
    let mut leaves: Vec<u32> = Vec::with_capacity(size_max + 2);
    leaves.extend([f[0].node(), f[1].node()]);
    loop {
        let mut best_cost = 100u32;
        let mut best: Option<u32> = None;
        for &leaf in &leaves {
            let cost = leaf_cost(g, &visited, leaf, fanin_stop, root_tag);
            if best_cost > cost
                || (best_cost == cost && best.is_some_and(|b| g.view_level(leaf) > g.view_level(b)))
            {
                best_cost = cost;
                best = Some(leaf);
            }
            if best_cost == 0 {
                break;
            }
        }
        let Some(b) = best else {
            return Some(leaves);
        };
        if leaves.len() - 1 + best_cost as usize > size_max {
            return Some(leaves);
        }
        leaves.retain(|&l| l != b);
        if let Some(bf) = g.view_fanins(b) {
            for l in bf {
                if !visited.contains(&l.node()) {
                    visited.push(l.node());
                    leaves.push(l.node());
                }
            }
        }
    }
}
