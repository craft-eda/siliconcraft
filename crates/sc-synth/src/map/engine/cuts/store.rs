//! The cut and the store of the cuts of one module: [`Cut`], [`Cuts`].

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use craft_bit::NodeId;

use crate::map::delay::{FS_INF, Fs};

/// The most leaves of a cut: the largest function that a `u64` truth table holds.
pub const MAX_LEAVES: usize = 6;

/// The most leaves of a cut that a cell with several outputs takes (every full and half adder
/// of sky130 and ASAP7 has three inputs or two).
pub const MULTI_K: u8 = 3;

/// A cut: leaves in ascending node ID order and the function of the node over them.
///
/// Row `r` of `tt` is the value of the node when leaf `i` has the value of bit `i` of `r`.
/// The function is the one of the node itself, not of a complemented edge to it. Only the low
/// `2^len` bits of `tt` are set.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Cut {
    pub(in crate::map) leaves: [NodeId; MAX_LEAVES],
    pub(in crate::map) len: u8,
    pub(in crate::map) tt: u64,
    pub(in crate::map) flow: f64,
    /// The arrival of the cut in fs, saturating at the `i32` bounds; 0 when not ranked by
    /// arrival.
    pub(in crate::map) arr: i32,
}

// The arrival sits in the padding: a cut stays 48 bytes.
const _: () = assert!(std::mem::size_of::<Cut>() == 48);

impl Cut {
    /// A cut from its leaves, which must be ascending and at most six, and its truth table.
    ///
    /// # Panics
    /// Panics when there are more than six leaves or they are not strictly ascending.
    #[must_use]
    pub fn new(leaves: &[NodeId], tt: u64) -> Cut {
        assert!(leaves.len() <= MAX_LEAVES, "a cut has at most six leaves");
        assert!(
            leaves.windows(2).all(|w| w[0].raw() < w[1].raw()),
            "the leaves of a cut are strictly ascending"
        );
        let mut l = [NodeId::new(0); MAX_LEAVES];
        l[..leaves.len()].copy_from_slice(leaves);
        Cut {
            leaves: l,
            len: leaves.len() as u8,
            tt: tt & row_mask(leaves.len()),
            flow: 0.0,
            arr: 0,
        }
    }

    /// The leaves, ascending.
    #[must_use]
    pub fn leaves(&self) -> &[NodeId] {
        &self.leaves[..usize::from(self.len)]
    }

    /// The number of leaves.
    #[must_use]
    pub fn size(&self) -> u8 {
        self.len
    }

    /// The truth table over the leaves.
    #[must_use]
    pub fn tt(&self) -> u64 {
        self.tt
    }

    /// The area flow of the cut. Zero for a trivial cut.
    #[must_use]
    pub fn flow(&self) -> f64 {
        self.flow
    }

    /// The arrival of the cut in fs as the arrival ranking computed it ([`enumerate_timed`](super::enumerate_timed)),
    /// [`FS_INF`] for a cut without a cell that has a delay; 0 for a trivial cut or cuts not
    /// ranked by arrival.
    #[must_use]
    pub fn arrival(&self) -> Fs {
        if self.arr == i32::MAX {
            FS_INF
        } else {
            Fs::from(self.arr)
        }
    }
}

/// The mask of the `2^k` rows of a truth table of `k` leaves.
pub(in crate::map) fn row_mask(k: usize) -> u64 {
    if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1 << k)) - 1
    }
}

/// The cuts of the logic nodes of one module.
///
/// The tables are indexed by a dense local index: the position of a node in `ids`, the
/// ascending IDs of the nodes that the module and its cuts know. A module costs memory in
/// proportion to its own size, not to the size of the design. The cut sets are stored one
/// after the other in one list, so a node costs its cuts and a few table entries, and no
/// list of its own.
#[derive(Clone, Debug)]
pub struct Cuts {
    /// The IDs of the known nodes, ascending: the nodes of the module, the constant and every
    /// node that a consumer or a cut reads.
    pub(in crate::map) ids: Vec<u32>,
    /// Slot of a node (by local index), or `NO_SLOT`.
    pub(in crate::map) slot: Vec<u32>,
    /// The cut sets of the slots, one after the other: the set of slot `s` is
    /// `all[start[s]..start[s + 1]]`.
    pub(in crate::map) all: Vec<Cut>,
    /// Where the set of each slot starts in `all`, and the end of the last one.
    pub(in crate::map) start: Vec<usize>,
    /// The area flow of the best cut of a node; zero for a cut point.
    pub(in crate::map) flow: Vec<f64>,
    /// The uses of each node that divide its area flow, at least 1.
    pub(in crate::map) fanout: Vec<u32>,
}

pub(in crate::map) const NO_SLOT: u32 = u32::MAX;

impl Cuts {
    /// An empty store for the known nodes `ids` with the uses `fanout` of each.
    pub(in crate::map) fn new(ids: Vec<u32>, fanout: Vec<u32>) -> Cuts {
        let n = ids.len();
        Cuts {
            ids,
            slot: vec![NO_SLOT; n],
            all: Vec::new(),
            start: vec![0],
            flow: vec![0.0; n],
            fanout,
        }
    }

    /// The cut set of the node at local index `i`; empty when it has none.
    pub(in crate::map) fn set(&self, i: usize) -> &[Cut] {
        match self.slot[i] {
            NO_SLOT => &[],
            s => &self.all[self.start[s as usize]..self.start[s as usize + 1]],
        }
    }

    /// The size of the cut set of the node at local index `i`.
    pub(in crate::map) fn set_len(&self, i: usize) -> usize {
        self.set(i).len()
    }

    /// The local index of `n`, or `None` when the cuts do not know it.
    #[must_use]
    pub fn index(&self, n: NodeId) -> Option<usize> {
        self.ids.binary_search(&n.raw()).ok()
    }

    /// The uses of node `n` that divide its area flow (fanins of logic nodes and every other
    /// reader in the module, at least 1); 0 for a node the cuts do not know.
    #[must_use]
    pub fn uses(&self, n: NodeId) -> u32 {
        self.index(n).map_or(0, |i| self.fanout[i])
    }

    /// The nodes that the cuts know, ascending: the local index `i` of [`Cuts::index`] is the
    /// position in this list.
    #[must_use]
    pub fn known(&self) -> &[u32] {
        &self.ids
    }

    /// The cuts of node `n`: the ranked cuts first, the trivial cut `{n}` last. A cut point
    /// has the trivial cut only. A node that is not in the module has no cuts.
    #[must_use]
    pub fn of(&self, n: NodeId) -> &[Cut] {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => {
                let s = s as usize;
                &self.all[self.start[s]..self.start[s + 1]]
            }
            _ => &[],
        }
    }

    /// Where the cuts of node `n` start in the list of all cuts ([`Cuts::at`]), or `None` when
    /// it has none: the cut `i` of [`Cuts::of`] is `at(first + i)`.
    #[must_use]
    pub(crate) fn first(&self, n: NodeId) -> Option<usize> {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => Some(self.start[s as usize]),
            _ => None,
        }
    }

    /// The cut at position `i` of the list of all cuts (see [`Cuts::first`]).
    #[must_use]
    pub(crate) fn at(&self, i: usize) -> &Cut {
        &self.all[i]
    }

    /// The cuts of node `n` that can be mapped: all but the trivial cut. Empty for a cut point.
    #[must_use]
    pub fn mappable(&self, n: NodeId) -> &[Cut] {
        let all = self.of(n);
        &all[..all.len().saturating_sub(1)]
    }

    /// The area flow of the best cut of `n`, zero for a cut point or an unknown node.
    #[must_use]
    pub fn flow(&self, n: NodeId) -> f64 {
        self.index(n).map_or(0.0, |i| self.flow[i])
    }

    /// The uses of `n` that the area flow divides by: fanins of logic nodes and every other
    /// consumer of a literal in the module, at least 1.
    #[must_use]
    pub fn fanout(&self, n: NodeId) -> u32 {
        self.index(n).map_or(1, |i| self.fanout[i]).max(1)
    }

    /// The nodes that have cuts, ascending.
    #[must_use]
    pub fn nodes(&self) -> Vec<NodeId> {
        (0..self.ids.len())
            .filter(|&i| self.slot[i] != NO_SLOT)
            .map(|i| NodeId::new(self.ids[i]))
            .collect()
    }

    /// The bytes the store takes: the cuts and the tables by node.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.all.len() * std::mem::size_of::<Cut>()
            + self.start.len() * std::mem::size_of::<usize>()
            + self.ids.len() * (std::mem::size_of::<u32>() * 3 + std::mem::size_of::<f64>())
    }

    /// The number of cuts over all nodes, trivial cuts included.
    #[must_use]
    pub fn total(&self) -> usize {
        self.all.len()
    }

    /// Adds the set of the next slot to the end of the list and gives the local node `i` that
    /// slot.
    pub(in crate::map) fn push_set(&mut self, i: usize, set: &[Cut]) {
        self.slot[i] = (self.start.len() - 1) as u32;
        self.all.extend_from_slice(set);
        self.start.push(self.all.len());
    }
}
