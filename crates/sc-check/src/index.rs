//! The dense local index of one module: node 0 and the live nodes of the module, numbered
//! from 0 in ID order. The tables of a check (values, marks, classes, solver variables,
//! fanouts) are indexed by it, so they are sized by the module and never by the design.
//!
//! A module built in one go holds one run of consecutive node IDs; a module that a later pass
//! extends holds a few. A lookup finds the run by binary search over the runs, then the
//! position by the offset in the run.

use sc_bit::{BModuleId, BitIr, NodeId};

/// Node 0 and the live nodes of one module, by local number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalIndex {
    /// The node IDs by local number, ascending; `ids[0]` is node 0.
    ids: Vec<NodeId>,
    /// Per run of consecutive IDs: its first ID and the local number of that ID, ascending.
    runs: Vec<(u32, u32)>,
}

impl LocalIndex {
    /// The index of module `m` of `ir`: node 0, then the live nodes of `m` in ID order. The
    /// cost follows the rows of `m` ([`BitIr::nodes_of`]).
    #[must_use]
    pub fn new(ir: &BitIr, m: BModuleId) -> LocalIndex {
        let mut ids = vec![NodeId::new(0)];
        ids.extend(ir.nodes_of(m));
        LocalIndex::from_sorted(ids)
    }

    /// The index of `ids`, which are ascending and distinct.
    fn from_sorted(ids: Vec<NodeId>) -> LocalIndex {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for (k, n) in ids.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            let continues = k > 0 && ids[k as usize - 1].raw().checked_add(1) == Some(n.raw());
            if !continues {
                runs.push((n.raw(), k));
            }
        }
        LocalIndex { ids, runs }
    }

    /// The number of nodes in the index, node 0 included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Always false: node 0 is in every index.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The local number of node `n`, or `None` for a node that is not in the index.
    #[must_use]
    pub fn get(&self, n: NodeId) -> Option<usize> {
        let n = n.raw();
        let r = self.runs.partition_point(|&(first, _)| first <= n);
        let &(first, at) = self.runs.get(r.checked_sub(1)?)?;
        let end = self
            .runs
            .get(r)
            .map_or(self.ids.len(), |&(_, next)| next as usize);
        let k = at as usize + (n - first) as usize;
        (k < end).then_some(k)
    }

    /// The node of local number `k`.
    ///
    /// # Panics
    /// Panics when `k` is not below [`LocalIndex::len`].
    #[must_use]
    pub fn node(&self, k: usize) -> NodeId {
        self.ids[k]
    }

    /// The number of runs of consecutive IDs.
    #[cfg(test)]
    pub(crate) fn runs(&self) -> usize {
        self.runs.len()
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::many_single_char_names,
        reason = "tests unwrap; a, g, x, y, z name nodes"
    )]

    use super::*;

    #[test]
    fn a_lookup_finds_every_node_and_nothing_else() {
        let ids: Vec<NodeId> = [0u32, 5, 6, 7, 10, 20, 21]
            .into_iter()
            .map(NodeId::new)
            .collect();
        let ix = LocalIndex::from_sorted(ids.clone());
        assert_eq!(ix.runs(), 4);
        for (k, &n) in ids.iter().enumerate() {
            assert_eq!(ix.get(n), Some(k));
            assert_eq!(ix.node(k), n);
        }
        for n in [1u32, 4, 8, 9, 11, 19, 22, 1000] {
            assert_eq!(ix.get(NodeId::new(n)), None, "{n}");
        }
        assert_eq!(ix.len(), 7);
    }

    #[test]
    fn the_index_holds_the_module_and_node_0_only() {
        let mut ir = BitIr::new();
        let big = ir.add_module("big");
        let a = ir.add_input(big, "a", 0).unwrap();
        let mut g = a;
        for _ in 0..100 {
            g = ir.and(big, g, a.not(), None).unwrap();
        }
        let small = ir.add_module("small");
        let x = ir.add_input(small, "x", 0).unwrap();
        let y = ir.add_input(small, "y", 0).unwrap();
        let z = ir.and(small, x, y, None).unwrap();
        // A node added to `big` later: a second run for `big`.
        let late = ir.and(big, g, a, None).unwrap();
        let ix = LocalIndex::new(&ir, small);
        assert_eq!(ix.len(), 4);
        assert_eq!(ix.get(z.node()), Some(3));
        assert_eq!(ix.get(g.node()), None);
        let ib = LocalIndex::new(&ir, big);
        assert_eq!(ib.len(), 103);
        assert_eq!(ib.runs(), 2);
        assert_eq!(ib.get(late.node()), Some(102));
        assert_eq!(ib.get(x.node()), None);
    }
}
