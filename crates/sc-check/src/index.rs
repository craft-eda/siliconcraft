//! The dense local index of one module: node 0 and the live nodes of the module, numbered
//! from 0 in ID order. The tables of a check (values, marks, classes, solver variables,
//! fanouts) are indexed by it, so they are sized by the module and never by the design.
//!
//! A module built in one go holds one run of consecutive node IDs; a module that a later pass
//! extends holds a few. A lookup finds the run by binary search over the runs, then the
//! position by the offset in the run.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};

use crate::codes::{CHK0103, CHK0105, CHK0106};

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

    /// The nodes of module `m` in the cones of `roots` (a root and the fanins of every gate
    /// reached), ascending, node 0 left out. The cost follows the cones, never the module: the
    /// tables of a check of some outputs are sized by it.
    ///
    /// # Errors
    /// `CHK0103` for a root outside the circuit or in another module, `CHK0105` for a root
    /// or a fanin that is deleted, `CHK0106` for a gate that reads a node of another module.
    pub fn cone_nodes(
        ir: &BitIr,
        m: BModuleId,
        roots: impl Iterator<Item = Lit>,
    ) -> Result<Vec<NodeId>, Diagnostic> {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack: Vec<NodeId> = Vec::new();
        for r in roots {
            let n = r.node();
            if n.raw() >= ir.node_count() {
                return Err(Diagnostic::new(
                    CHK0103,
                    format!("a cut output uses {n}, which is outside the circuit"),
                ));
            }
            if n.raw() == 0 {
                continue;
            }
            if !ir.is_alive(n) {
                return Err(Diagnostic::new(
                    CHK0105,
                    format!("a cut output uses the deleted node {n}"),
                ));
            }
            if ir.node_module(n) != Some(m) {
                return Err(Diagnostic::new(
                    CHK0103,
                    format!("a cut output uses {n}, which is in another module"),
                ));
            }
            if seen.insert(n.raw()) {
                stack.push(n);
            }
        }
        while let Some(n) = stack.pop() {
            if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            for f in ir.fanins(n) {
                let child = f.node();
                if child.raw() == 0 || seen.contains(&child.raw()) {
                    continue;
                }
                if !ir.is_alive(child) {
                    return Err(Diagnostic::new(
                        CHK0105,
                        format!("{n} uses the deleted node {child}"),
                    ));
                }
                if ir.node_module(child) != Some(m) {
                    return Err(Diagnostic::new(
                        CHK0106,
                        format!("{n} uses {child}, which is in another module"),
                    ));
                }
                seen.insert(child.raw());
                stack.push(child);
            }
        }
        let mut ids: Vec<NodeId> = seen.into_iter().map(NodeId::new).collect();
        ids.sort_unstable();
        Ok(ids)
    }

    /// Node 0 and `nodes`, which are ascending and distinct and not node 0: the index of a
    /// cone ([`LocalIndex::cone_nodes`]) with the nodes added to it.
    #[must_use]
    pub fn of_nodes(nodes: Vec<NodeId>) -> LocalIndex {
        let mut ids = Vec::with_capacity(nodes.len() + 1);
        ids.push(NodeId::new(0));
        ids.extend(nodes);
        LocalIndex::from_sorted(ids)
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
