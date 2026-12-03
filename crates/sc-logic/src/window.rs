//! Windows of the node passes on a [`Storage`]: the MFFC of a node above a cut, and the divisors of
//! a node (the cut, its cone outside the MFFC, and fanouts of these whose fanins are all in the
//! set). The cut itself is [`crate::cut::reconv_cut`].
//!
//! Sources: ABC `src/base/abc/abcRefs.c` (`Abc_NodeMffcInside`, `Abc_NodeMffcConeSupp`) and
//! `src/base/abci/abcResub.c` (`Abc_ManResubCollectDivs`), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! Restructured against the sources: the marks `fMarkA` and `fMarkB` are stamps of an epoch
//! ([`Marks`]) that never need a clearing walk, and the MFFC comes from [`Edit::mffc_label`]
//! (the one implementation) with the order of `Abc_NodeMffcConeSupp` rebuilt from the labels.

use crate::network::Reader;
use crate::prelude::*;
use crate::storage::{Obj, Storage};

/// Marks of nodes by epoch: [`Marks::next`] clears all marks at once.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    stamp: Vec<u32>,
    epoch: u32,
}

impl Marks {
    /// No node marked.
    #[must_use]
    pub fn new() -> Marks {
        Marks::default()
    }

    /// Clears all marks.
    pub fn next(&mut self) {
        self.epoch += 1;
    }

    /// Marks `id`.
    pub fn set(&mut self, id: u32) {
        let i = id as usize;
        if self.stamp.len() <= i {
            self.stamp.resize(i + 1, 0);
        }
        self.stamp[i] = self.epoch;
    }

    /// Whether `id` is marked.
    #[must_use]
    pub fn is_set(&self, id: u32) -> bool {
        self.stamp
            .get(id as usize)
            .is_some_and(|&s| s == self.epoch)
    }
}

/// `Abc_NodeMffcInside`: the nodes of the maximum fanout-free cone of `root` above `leaves`, in
/// the order of `Abc_NodeMffcConeSupp` (a depth-first walk, the first fanin first, a node after
/// its fanins), so the root is last. Its length is the size of the MFFC.
///
/// # Panics
/// When `root` is not a live AND node.
pub fn mffc_cone<S: Storage>(aig: &mut S, root: u32, leaves: &[u32]) -> Vec<u32> {
    assert!(aig.is_and(root), "the root of an MFFC is an AND node");
    aig.next_trav();
    let size = aig.mffc_label(root, leaves);
    let mut out = Vec::with_capacity(size as usize);
    // The cone only (a few nodes): a set of ids, never an array of the network.
    let mut seen: Vec<u32> = Vec::with_capacity(size as usize + 2);
    // `Abc_NodeMffcConeSupp_rec`: a node is visited once, when it is first reached
    let mut stack = Vec::with_capacity(32);
    stack.push((root, false));
    while let Some((n, done)) = stack.pop() {
        if done {
            out.push(n);
            continue;
        }
        match seen.binary_search(&n) {
            Ok(_) => continue,
            Err(i) => seen.insert(i, n),
        }
        stack.push((n, true));
        if let Some(f) = aig.and_fanins(n) {
            for l in [f[1], f[0]] {
                let m = l.node();
                // inside the cone: labelled by the dereference (the leaves never are)
                if aig.is_and(m) && aig.is_trav_current(m) {
                    stack.push((m, false));
                }
            }
        }
    }
    debug_assert_eq!(out.len(), size as usize);
    out
}

/// The divisors of a node: first the leaves of its cut, then the cone above the cut outside
/// the MFFC and the fanouts that were added, `count` of them in all; the MFFC follows with the
/// root last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divisors {
    /// All divisors, then the MFFC.
    pub nodes: Vec<u32>,
    /// The number of divisors before the MFFC (leaves included).
    pub count: usize,
}

/// The sizes that bound the divisors of a node.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DivLimits {
    /// The size of the simulation store of ABC (150).
    pub capacity: usize,
    /// The most leaves of a cut (`K`).
    pub max_leaves: usize,
    /// The fanouts of a node with more fanouts than this are not looked at (100).
    pub fanout_stop: usize,
}

/// `Abc_ManResubCollectDivs`: the divisors of `root` for the cut `leaves` whose MFFC is
/// `mffc` (root last). `limits.capacity` is the size of the simulation store of ABC: `None`
/// when the cone and the MFFC leave no room beyond `max_leaves` entries, otherwise at most
/// `capacity - max_leaves` nodes above the leaves are held. A fanout joins when it is not an
/// output, its level is at most `required`, both its fanins are in the set and neither is the
/// root; the fanouts of nodes with more than `fanout_stop` fanouts are not looked at. A fanout
/// outside the region tag of the root is no divisor (an `IncAig` has the one tag).
#[must_use]
pub fn collect_divisors<S: Storage>(
    aig: &S,
    root: u32,
    leaves: &[u32],
    mffc: &[u32],
    required: i64,
    limits: DivLimits,
    marks: &mut Marks,
) -> Option<Divisors> {
    let DivLimits {
        capacity,
        max_leaves,
        fanout_stop,
    } = limits;
    let root_tag = aig.tag(root);
    // the nodes of the cone, the marks are the visited nodes (`fMarkA` is the MFFC)
    marks.next();
    // The MFFC only (at most the store of the divisors): sorted ids, never an array of the
    // network.
    let mut in_mffc: Vec<u32> = mffc.to_vec();
    in_mffc.sort_unstable();
    let mut nodes: Vec<u32> = Vec::new();
    for &l in leaves {
        nodes.push(l);
        marks.set(l);
    }
    // `Abc_ManResubCollectDivs_rec`, iterative: fanin 0 first, a node after its fanins
    let mut stack = vec![(root, false)];
    while let Some((n, done)) = stack.pop() {
        if done {
            if in_mffc.binary_search(&n).is_err() {
                nodes.push(n);
            }
            continue;
        }
        if marks.is_set(n) {
            continue;
        }
        marks.set(n);
        stack.push((n, true));
        if let Some(f) = aig.and_fanins(n) {
            stack.push((f[1].node(), false));
            stack.push((f[0].node(), false));
        }
    }
    let slots = capacity.saturating_sub(max_leaves);
    if nodes.len() - leaves.len() + mffc.len() >= slots {
        return None;
    }
    let limit = slots - (nodes.len() - leaves.len() + mffc.len());
    // the fanouts of the divisors, the list grows while it is walked
    let mut counter = 0usize;
    let mut i = 0;
    'outer: while i < nodes.len() {
        let n = nodes[i];
        i += 1;
        if aig.num_fanouts(n) > fanout_stop {
            continue;
        }
        for r in aig.fanouts(n) {
            let Reader::Gate(fo) = r else { continue };
            let Obj::And(f) = aig.obj(fo) else {
                continue;
            };
            if marks.is_set(fo) || i64::from(aig.level(fo)) > required {
                continue;
            }
            // a divisor stays in the region of the root: its gate would be read across regions
            if aig.tag(fo) != root_tag && !aig.aux().faults.divisor_across_tags {
                continue;
            }
            if marks.is_set(f[0].node()) && marks.is_set(f[1].node()) {
                if f[0].node() == root || f[1].node() == root {
                    continue;
                }
                nodes.push(fo);
                marks.set(fo);
                counter += 1;
                if counter == limit {
                    break 'outer;
                }
            }
        }
    }
    let count = nodes.len();
    nodes.extend_from_slice(mffc);
    debug_assert_eq!(nodes.last(), Some(&root));
    Some(Divisors { nodes, count })
}
