//! Bit-parallel simulation of a cone: 64 patterns per word, on the shared kernel `craft-sim`.

use std::cell::OnceCell;
use std::sync::Arc;

use craft_kernel::TASK_COST;

use crate::ProveError;
use crate::cone::{Cone, Lit};
use crate::patterns::Patterns;

/// A cone of at most this many nodes, or whose widest level has at most this many nodes, is
/// one task for the pool at the usual word counts (`TASK_COST` units, an AND is 2 per word, 16
/// words) however it is cut: it runs in order on the calling thread and is not cut into levels
/// (a chain of a million gates has levels of one node and no parallelism to lose).
const SERIAL_NODES: usize = (TASK_COST / 32) as usize;

/// The graph of a cone, built once and run on any number of pattern sets. A wide level of a
/// large cone runs in parallel.
///
/// Memory: the graph of the kernel and 4 bytes for each node; a run holds `nodes x words x 8`
/// bytes of values.
pub(crate) struct Sim<'c> {
    cone: &'c Cone,
    graph: craft_sim::Graph,
    /// The kernel row of each node; `None` when it is the node.
    slots: Option<Arc<[u32]>>,
}

/// The graph of a cone, built when it is first run.
pub(crate) struct LazySim<'c> {
    cone: &'c Cone,
    sim: OnceCell<Sim<'c>>,
}

impl<'c> LazySim<'c> {
    pub(crate) fn new(cone: &'c Cone) -> LazySim<'c> {
        LazySim {
            cone,
            sim: OnceCell::new(),
        }
    }

    /// [`Sim::run`].
    ///
    /// # Errors
    /// [`ProveError::TooLarge`].
    pub(crate) fn run(&self, pats: &Patterns) -> Result<Values, ProveError> {
        if let Some(s) = self.sim.get() {
            return s.run(pats);
        }
        let s = Sim::new(self.cone)?;
        self.sim.get_or_init(|| s).run(pats)
    }
}

/// The value of every node of a cone under a set of patterns.
pub(crate) struct Values {
    words: u32,
    slots: Option<Arc<[u32]>>,
    rows: craft_sim::Values,
}

impl Values {
    /// The row of node `n`.
    pub(crate) fn node(&self, n: u32) -> &[u64] {
        self.rows
            .row(self.slots.as_ref().map_or(n, |s| s[n as usize]) as usize)
    }

    /// Word `w` of the value of `l`, complement applied.
    pub(crate) fn word(&self, l: Lit, w: u32) -> u64 {
        let v = self.node(l.node())[w as usize];
        if l.is_compl() { !v } else { v }
    }

    /// The first pattern on which `a` and `b` differ.
    pub(crate) fn first_difference(&self, a: Lit, b: Lit) -> Option<u32> {
        (0..self.words).find_map(|w| {
            let d = self.word(a, w) ^ self.word(b, w);
            (d != 0).then(|| w * 64 + d.trailing_zeros())
        })
    }
}

/// The size of the widest level: the leaves and the constant on level 0, a gate one above its
/// deepest fanin.
fn widest(cone: &Cone) -> usize {
    let mut level = vec![0u32; cone.len()];
    let mut counts = vec![0usize; 1];
    for n in 0..cone.end() {
        if cone.is_gate(n) {
            let [a, b] = cone.fanins(n).map(|f| level[f.node() as usize]);
            let l = a.max(b) + 1;
            level[n as usize] = l;
            if l as usize >= counts.len() {
                counts.resize(l as usize + 1, 0);
            }
            counts[l as usize] += 1;
        } else {
            counts[0] += 1;
        }
    }
    counts.into_iter().max().unwrap_or(0)
}

impl<'c> Sim<'c> {
    /// The graph of `cone`.
    ///
    /// # Errors
    /// [`ProveError::TooLarge`] for more nodes than the kernel can number.
    pub(crate) fn new(cone: &'c Cone) -> Result<Sim<'c>, ProveError> {
        let edge =
            |l: Lit| craft_sim::Edge::new(craft_sim::Id::of_slot(l.node() as usize), l.is_compl());
        let spec = |i: usize| {
            let n = u32::try_from(i).unwrap_or(0);
            if n == 0 {
                craft_sim::Spec::Zero
            } else if cone.is_gate(n) {
                let [a, b] = cone.fanins(n).map(edge);
                if cone.is_xor(n) {
                    craft_sim::Spec::Xor(a, b)
                } else {
                    craft_sim::Spec::And(a, b)
                }
            } else {
                craft_sim::Spec::Input
            }
        };
        let refused = |_: craft_sim::BuildError| ProveError::TooLarge;
        let (graph, slots) = if cone.len() <= SERIAL_NODES || widest(cone) <= SERIAL_NODES {
            let g = craft_sim::Graph::ordered(cone.len(), spec).map_err(refused)?;
            (g, None)
        } else {
            let (g, s) = craft_sim::Graph::levelled(cone.len(), spec).map_err(refused)?;
            (g, Some(Arc::from(s)))
        };
        Ok(Sim { cone, graph, slots })
    }

    /// The values of every node under `pats`, whose row `i` is the value of leaf `i`.
    ///
    /// # Errors
    /// [`ProveError::TooLarge`] when the values do not fit in memory addressing.
    pub(crate) fn run(&self, pats: &Patterns) -> Result<Values, ProveError> {
        self.run_in(pats, None)
    }

    /// [`Sim::run`] in the memory of `old`, the values of another set of patterns of this graph. Every row
    /// but that of the constant is written, so nothing of the old values is left.
    ///
    /// # Errors
    /// As [`Sim::run`].
    pub(crate) fn run_in(
        &self,
        pats: &Patterns,
        old: Option<Values>,
    ) -> Result<Values, ProveError> {
        debug_assert_eq!(pats.inputs(), self.cone.leaves(), "one row for each leaf");
        let words = pats.words();
        let mut v = match old.filter(|v| v.words == words) {
            Some(v) => v,
            None => Values {
                words,
                slots: self.slots.clone(),
                rows: craft_sim::Values::new(&self.graph, words as usize)
                    .ok_or(ProveError::TooLarge)?,
            },
        };
        for (i, &n) in (0..).zip(self.cone.leaf_nodes()) {
            if n != 0 {
                let slot = v.slots.as_ref().map_or(n, |s| s[n as usize]);
                v.rows.row_mut(slot as usize).copy_from_slice(pats.row(i));
            }
        }
        self.graph.evaluate(&mut v.rows);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::patterns::patterns;

    /// A cone wide and large enough for the graph by levels gives the values that one gate at a
    /// time gives; so does a chain, which runs in order.
    #[test]
    fn both_graphs_give_the_values_of_the_gates() {
        for width in [1usize, 3 * SERIAL_NODES] {
            let mut c = Cone::new(3, 0);
            let x: Vec<Lit> = (0..3).map(|i| c.leaf(i).unwrap()).collect();
            let mut layer = vec![x[0]; width];
            for r in 0..4 * SERIAL_NODES / width.max(SERIAL_NODES) + 2 {
                for (k, l) in layer.iter_mut().enumerate() {
                    let y = x[(k + r) % 3];
                    *l = if (k + r) % 2 == 0 {
                        c.xor(*l, !y).unwrap()
                    } else {
                        c.and(!*l, y).unwrap()
                    };
                }
            }
            let sim = Sim::new(&c).unwrap();
            assert_eq!(sim.slots.is_some(), width > 1);
            let pats = patterns(5, 3, 2);
            let v = sim.run(&pats).unwrap();
            for n in 1..c.end() {
                let want: Vec<u64> = (0..2)
                    .map(|w| {
                        if let Some(i) = c.leaf_of(n) {
                            return pats.row(i)[w as usize];
                        }
                        let [a, b] = c.fanins(n).map(|f| v.word(f, w));
                        if c.is_xor(n) { a ^ b } else { a & b }
                    })
                    .collect();
                assert_eq!(v.node(n), want, "node {n}");
            }
        }
    }
}
