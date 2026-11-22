//! Bit-parallel simulation of a cut: 64 patterns per word, on the shared kernel `sc-sim`.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use sc_kernel::TASK_COST;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};

use crate::codes::{CHK0102, CHK0103, CHK0105, CHK0106};
use crate::cut::Cut;
use crate::index::LocalIndex;
use crate::patterns::Patterns;

const ABSENT: u32 = u32::MAX;
const SRC: u32 = u32::MAX;
const CONST: u32 = u32::MAX - 1;
const XOR_BIT: u32 = 1 << 31;

/// The value of every live node of a module under a set of patterns.
///
/// The rows are held by the local index of the module ([`LocalIndex`]), so the memory
/// follows the module and not the design; a node is still asked for by its ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    words: u32,
    /// The nodes simulated: node 0 and the live nodes of the module.
    index: Arc<LocalIndex>,
    /// The row of local number `k` in `rows`.
    slots: Arc<[u32]>,
    rows: sc_sim::Values,
}

impl Values {
    /// The number of words per row.
    #[must_use]
    pub fn words(&self) -> u32 {
        self.words
    }

    /// The row of a node, or `None` for a node that was not simulated.
    #[must_use]
    pub fn node(&self, n: NodeId) -> Option<&[u64]> {
        let k = self.index.get(n)?;
        Some(self.rows.row(*self.slots.get(k)? as usize))
    }

    /// Word `w` of the value of `l`, complement applied. `None` for a node that was not
    /// simulated.
    #[must_use]
    pub fn word(&self, l: Lit, w: u32) -> Option<u64> {
        let v = self.node(l.node())?[w as usize];
        Some(if l.is_compl() { !v } else { v })
    }

    /// The value of `l` in pattern `p`.
    #[must_use]
    pub fn bit(&self, l: Lit, p: u32) -> Option<bool> {
        Some(self.word(l, p / 64)? >> (p % 64) & 1 == 1)
    }
}

/// The live nodes of a module in an order where every fanin comes before its node (it derefs
/// to the nodes), with the level of each: sources and constants are on level 0, a gate one
/// above its deepest fanin.
pub(crate) struct Topo {
    order: Vec<NodeId>,
    /// The local number of each node of `order`; empty when `order` is the local numbers in
    /// ascending order.
    ks: Vec<u32>,
    /// What the graph needs of each local number: for a gate its two fanins as
    /// `local number << 1 | complemented` (bit 31 of the second is set for an XOR), for a
    /// constant node `[CONST, 0]`, for any other node (a source) `[SRC, 0]`.
    edges: Vec<[u32; 2]>,
    /// The level of each local number.
    level: Vec<u32>,
    /// The nodes on each level that get a row of their own: the sources and gates, and one row
    /// for node 0 and every constant node on level 0.
    counts: Vec<u32>,
}

impl Deref for Topo {
    type Target = [NodeId];

    fn deref(&self) -> &[NodeId] {
        &self.order
    }
}

/// The live nodes of the module of the local index `ix` in an order where every fanin comes
/// before its node, with the levels. The marks are sized by the module; the levels come out of
/// the same walk.
///
/// # Errors
/// `CHK0102` for a loop, `CHK0105` for a fanin that is deleted, `CHK0106` for a fanin in
/// another module.
pub(crate) fn topo_in(ir: &BitIr, ix: &LocalIndex) -> Result<Topo, Diagnostic> {
    match topo_ascending(ir, ix)? {
        Some(t) => Ok(t),
        None => topo_walk(ir, ix),
    }
}

/// The local numbers in ascending order, when every fanin has a lower number than its gate
/// (a module built in one go): one pass, no stack. `None` at the first gate that reads a higher
/// number, and the caller walks; the errors are the ones of the walk, found in the same order.
fn topo_ascending(ir: &BitIr, ix: &LocalIndex) -> Result<Option<Topo>, Diagnostic> {
    let len = ix.len();
    let mut level = vec![0u32; len];
    let mut edges = vec![[SRC, 0]; len];
    let mut order = Vec::with_capacity(len.saturating_sub(1));
    let mut counts = vec![1u32];
    for k in 1..len {
        let n = ix.node(k);
        order.push(n);
        let kind = ir.node_kind(n);
        let xor = match kind {
            NodeKind::And => 0,
            NodeKind::Xor => XOR_BIT,
            NodeKind::Const0 => {
                edges[k] = [CONST, 0];
                continue;
            }
            _ => {
                counts[0] += 1;
                continue;
            }
        };
        let mut e = [0u32; 2];
        let mut l = 0u32;
        for (slot, f) in e.iter_mut().zip(ir.fanins(n)) {
            let child = f.node();
            let kc = if child.raw() == 0 {
                0
            } else {
                if !ir.is_alive(child) {
                    return Err(Diagnostic::new(
                        CHK0105,
                        format!("{n} uses the deleted node {child}"),
                    ));
                }
                match ix.get(child) {
                    Some(kc) if kc < k => kc,
                    Some(_) => return Ok(None),
                    None => {
                        return Err(Diagnostic::new(
                            CHK0106,
                            format!("{n} uses {child}, which is in another module"),
                        ));
                    }
                }
            };
            l = l.max(level[kc] + 1);
            *slot = (u32::try_from(kc).unwrap_or(0) << 1) | u32::from(f.is_compl());
        }
        e[1] |= xor;
        edges[k] = e;
        level[k] = l;
        let l = l as usize;
        if l >= counts.len() {
            counts.resize(l + 1, 0);
        }
        counts[l] += 1;
    }
    Ok(Some(Topo {
        order,
        ks: Vec::new(),
        edges,
        level,
        counts,
    }))
}

/// [`topo_in`] by a walk from every node, for a module where a gate reads a higher number.
fn topo_walk(ir: &BitIr, ix: &LocalIndex) -> Result<Topo, Diagnostic> {
    let mut edges = vec![[SRC, 0]; ix.len()];
    // 0 unseen, 1 on the stack, 2 done; by local number.
    let mut state = vec![0u8; ix.len()];
    let mut level = vec![0u32; ix.len()];
    let mut order = Vec::with_capacity(ix.len().saturating_sub(1));
    let mut ks = Vec::with_capacity(ix.len().saturating_sub(1));
    let mut counts = vec![1u32];
    for k in 1..ix.len() {
        if state[k] != 0 {
            continue;
        }
        // The node, its local number, the next fanin to look at, the level so far.
        let mut stack = vec![(ix.node(k), k, 0usize, 0u32)];
        state[k] = 1;
        while let Some(&(n, kn, next, _)) = stack.last() {
            let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            if gate && next < 2 {
                let child = ir.fanins(n)[next].node();
                if let Some(top) = stack.last_mut() {
                    top.2 += 1;
                    if child.raw() == 0 {
                        top.3 = top.3.max(1);
                    }
                }
                if child.raw() == 0 {
                    continue;
                }
                if !ir.is_alive(child) {
                    return Err(Diagnostic::new(
                        CHK0105,
                        format!("{n} uses the deleted node {child}"),
                    ));
                }
                let Some(kc) = ix.get(child) else {
                    return Err(Diagnostic::new(
                        CHK0106,
                        format!("{n} uses {child}, which is in another module"),
                    ));
                };
                match state[kc] {
                    0 => {
                        state[kc] = 1;
                        stack.push((child, kc, 0, 0));
                    }
                    1 => {
                        return Err(Diagnostic::new(
                            CHK0102,
                            format!("{child} is on a combinational loop"),
                        ));
                    }
                    _ => {
                        if let Some(top) = stack.last_mut() {
                            top.3 = top.3.max(level[kc] + 1);
                        }
                    }
                }
            } else {
                state[kn] = 2;
                edges[kn] = match ir.node_kind(n) {
                    kind @ (NodeKind::And | NodeKind::Xor) => {
                        let edge = |l: Lit| {
                            ix.get(l.node()).map_or(0, |k| {
                                (u32::try_from(k).unwrap_or(0) << 1) | u32::from(l.is_compl())
                            })
                        };
                        let [x, y] = ir.fanins(n);
                        [
                            edge(x),
                            edge(y) | if kind == NodeKind::Xor { XOR_BIT } else { 0 },
                        ]
                    }
                    NodeKind::Const0 => [CONST, 0],
                    _ => [SRC, 0],
                };
                let l = stack.last().map_or(0, |f| f.3);
                level[kn] = l;
                order.push(n);
                ks.push(u32::try_from(kn).unwrap_or(u32::MAX));
                if ir.node_kind(n) != NodeKind::Const0 {
                    let l = l as usize;
                    if l >= counts.len() {
                        counts.resize(l + 1, 0);
                    }
                    counts[l] += 1;
                }
                stack.pop();
                if let Some(parent) = stack.last_mut() {
                    parent.3 = parent.3.max(l + 1);
                }
            }
        }
    }
    Ok(Topo {
        order,
        ks,
        edges,
        level,
        counts,
    })
}

/// Simulates the logic of module `m` between the points of `cut`. Row `i` of `pats` is the
/// value of input `i` of the cut. The node of an input literal that is complemented takes the
/// complement of the row.
///
/// # Errors
/// `CHK0103` when the patterns have a different number of rows than the cut has inputs, when
/// a source node of the module is missing from the cut inputs or listed twice, or when a cut
/// literal is outside the circuit or in another module; `CHK0105` when a cut literal or a
/// gate uses a deleted node; `CHK0102` for a combinational loop; `CHK0106` for a gate that
/// reads a node of another module.
pub fn simulate(
    ir: &BitIr,
    m: BModuleId,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Values, Diagnostic> {
    let ix = Arc::new(LocalIndex::new(ir, m));
    let order = check_cut(ir, &ix, cut, pats)?;
    simulate_in(ir, &ix, &order, cut, pats)
}

/// The checks of [`simulate`] on the cut and the patterns, then the topological order of the
/// module of `ix` with its levels.
///
/// # Errors
/// As [`simulate`].
pub(crate) fn check_cut(
    ir: &BitIr,
    ix: &LocalIndex,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Topo, Diagnostic> {
    if pats.inputs() as usize != cut.inputs.len() {
        return Err(Diagnostic::new(
            CHK0103,
            format!(
                "the patterns have {} rows, but the cut has {} inputs",
                pats.inputs(),
                cut.inputs.len()
            ),
        ));
    }
    for (what, l) in cut
        .inputs
        .iter()
        .map(|p| ("cut input", p.1))
        .chain(cut.outputs.iter().map(|p| ("cut output", p.1)))
    {
        if l.node().raw() >= ir.node_count() {
            return Err(Diagnostic::new(
                CHK0103,
                format!("a {what} uses {}, which is outside the circuit", l.node()),
            ));
        }
        if l.node().raw() != 0 && !ir.is_alive(l.node()) {
            return Err(Diagnostic::new(
                CHK0105,
                format!("a {what} uses the deleted node {}", l.node()),
            ));
        }
        if ix.get(l.node()).is_none() {
            return Err(Diagnostic::new(
                CHK0103,
                format!("a {what} uses {}, which is in another module", l.node()),
            ));
        }
    }
    let mut seen = vec![false; ix.len()];
    for (_, l) in &cut.inputs {
        if let Some(k) = ix.get(l.node()) {
            if seen[k] {
                return Err(Diagnostic::new(
                    CHK0103,
                    format!("{} is listed twice in the cut inputs", l.node()),
                ));
            }
            seen[k] = true;
        }
    }
    topo_in(ir, ix)
}

/// A module of at most this many nodes, or whose widest level has at most this many nodes, is
/// one task for the pool at the usual word counts (`TASK_COST` units, an AND is 2 per word, 16
/// words) however it is cut: it runs in order on the calling thread and is not cut into levels
/// (a chain of a million gates has levels of one node and no parallelism to lose).
const SERIAL_NODES: usize = (TASK_COST / 32) as usize;

/// The graph of a module's logic between the points of a cut, built once and run on any
/// number of pattern sets. The evaluation is the shared kernel (`sc-sim`): the nodes by level,
/// the levels in order, a wide level in parallel. It borrows the circuit, so the circuit
/// cannot change while the graph is in use.
pub(crate) struct SimGraph<'ir> {
    graph: sc_sim::Graph,
    index: Arc<LocalIndex>,
    /// The kernel row of each local number.
    slots: Arc<[u32]>,
    /// The source nodes: kernel row, cut input, complemented.
    sources: Vec<(usize, u32, bool)>,
    /// The inputs of the cut: the rows a set of patterns must have.
    inputs: usize,
    _ir: PhantomData<&'ir BitIr>,
}

impl<'ir> SimGraph<'ir> {
    /// The graph of the module of `ix` over `topo` (the order and levels of [`check_cut`]).
    ///
    /// Memory: the graph is 24 bytes per node, the tables of the build (slots, nodes by slot,
    /// inputs) 12 bytes per local number, and each run holds `nodes x words x 8` bytes of
    /// values. The build is one pass over the order (the rows by level) and a parallel fill of
    /// the nodes.
    ///
    /// # Errors
    /// `CHK0103` for a source node that is not a cut input, or for more nodes than the kernel
    /// can number.
    pub(crate) fn new(
        ix: &Arc<LocalIndex>,
        ir: &'ir BitIr,
        topo: &Topo,
        cut: &Cut,
    ) -> Result<SimGraph<'ir>, Diagnostic> {
        let inputs: Vec<Lit> = cut.inputs.iter().map(|p| p.1).collect();
        SimGraph::over(ix, ir, topo, &inputs)
    }

    /// The graph of the module of `ix` over `topo` with the nodes of `inputs` as its inputs
    /// (row `i` of the patterns is `inputs[i]`).
    ///
    /// # Errors
    /// As [`SimGraph::new`].
    pub(crate) fn over(
        ix: &Arc<LocalIndex>,
        ir: &'ir BitIr,
        topo: &Topo,
        inputs: &[Lit],
    ) -> Result<SimGraph<'ir>, Diagnostic> {
        let widest = topo.counts.iter().max().map_or(0, |&c| c as usize);
        SimGraph::build(
            ix,
            ir,
            topo,
            inputs,
            ix.len() <= SERIAL_NODES || widest <= SERIAL_NODES,
        )
    }

    /// [`SimGraph::new`] with the choice of the kernel graph given: in the order of `topo`
    /// on the calling thread (`ordered`), or by level.
    fn build(
        ix: &Arc<LocalIndex>,
        _ir: &'ir BitIr,
        topo: &Topo,
        inputs: &[Lit],
        ordered: bool,
    ) -> Result<SimGraph<'ir>, Diagnostic> {
        let refused = |e: sc_sim::BuildError| match e {
            sc_sim::BuildError::TooManyNodes => {
                Diagnostic::new(CHK0103, "the simulation has more nodes than it can index")
            }
            e => Diagnostic::new(CHK0103, format!("the simulation graph is wrong: {e}")),
        };
        let mut input_of = vec![ABSENT; ix.len()];
        for (i, l) in inputs.iter().enumerate() {
            if let Some(k) = ix.get(l.node()) {
                input_of[k] = u32::try_from(i).unwrap_or(ABSENT);
            }
        }
        // Row 0 is node 0 and every constant node: all zeros. The other rows are by level
        // (stable, in the order of `topo`), or in the order of `topo` for a small module.
        let mut next: Vec<u32> = if ordered {
            vec![1]
        } else {
            let mut at = 1u32;
            topo.counts
                .iter()
                .enumerate()
                .map(|(l, &c)| {
                    let first = if l == 0 { 1 } else { at };
                    at = if l == 0 { c } else { at + c };
                    first
                })
                .collect()
        };
        let mut slot = vec![0u32; ix.len()];
        let mut by_slot = vec![0u32; topo.counts.iter().map(|&c| c as usize).sum()];
        let mut sources = Vec::new();
        for (i, &n) in topo.order.iter().enumerate() {
            let k = topo.ks.get(i).map_or(i + 1, |&k| k as usize);
            let [e0, _] = topo.edges[k];
            if e0 == CONST {
                continue;
            }
            let l = if ordered { 0 } else { topo.level[k] as usize };
            let at = next[l];
            next[l] += 1;
            slot[k] = at;
            by_slot[at as usize] = u32::try_from(k).unwrap_or(0);
            if e0 == SRC {
                let i = input_of[k];
                if i == ABSENT {
                    return Err(Diagnostic::new(
                        CHK0103,
                        format!("{n} is a source of the logic and is not a cut input"),
                    ));
                }
                sources.push((at as usize, i, inputs[i as usize].is_compl()));
            }
        }
        let edge = |e: u32| {
            // The fanins are local numbers of the index (node 0 is row 0).
            let at = slot[(e >> 1) as usize];
            sc_sim::Edge::new(sc_sim::Id::of_slot(at as usize), e & 1 == 1)
        };
        let spec = |at: usize| {
            if at == 0 {
                return sc_sim::Spec::Zero;
            }
            let [e0, e1] = topo.edges[by_slot[at] as usize];
            match e0 {
                SRC => sc_sim::Spec::Input,
                _ if e1 & XOR_BIT != 0 => sc_sim::Spec::Xor(edge(e0), edge(e1 & !XOR_BIT)),
                _ => sc_sim::Spec::And(edge(e0), edge(e1)),
            }
        };
        let graph = if ordered {
            sc_sim::Graph::ordered(by_slot.len(), spec)
        } else {
            sc_sim::Graph::placed(&topo.counts, spec)
        }
        .map_err(refused)?;
        Ok(SimGraph {
            graph,
            index: Arc::clone(ix),
            slots: Arc::from(slot),
            sources,
            inputs: inputs.len(),
            _ir: PhantomData,
        })
    }

    /// The values of every node under `pats`.
    ///
    /// # Errors
    /// `CHK0103` when the values do not fit in memory addressing.
    pub(crate) fn run(&self, pats: &Patterns) -> Result<Values, Diagnostic> {
        debug_assert_eq!(
            pats.inputs() as usize,
            self.inputs,
            "the patterns are not of the cut of this graph"
        );
        let words = pats.words();
        let w = words as usize;
        let mut rows = sc_sim::Values::new(&self.graph, w).ok_or_else(|| {
            Diagnostic::new(CHK0103, "the simulation has more values than it can index")
        })?;
        for &(slot, i, flip) in &self.sources {
            for (d, &v) in rows.row_mut(slot).iter_mut().zip(pats.row(i)) {
                *d = if flip { !v } else { v };
            }
        }
        self.graph.evaluate(&mut rows);
        Ok(Values {
            words,
            index: Arc::clone(&self.index),
            slots: Arc::clone(&self.slots),
            rows,
        })
    }
}

/// [`simulate`] after [`check_cut`] accepted `cut` and `pats` and gave `topo`, over the
/// local index `ix` of the module.
///
/// # Errors
/// `CHK0103` for a source node that is not a cut input.
pub(crate) fn simulate_in(
    ir: &BitIr,
    ix: &Arc<LocalIndex>,
    topo: &Topo,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Values, Diagnostic> {
    SimGraph::new(ix, ir, topo, cut)?.run(pats)
}

/// The values of the union cone of some literals of one module, on the shared kernel. Every
/// table is sized by the cone and its leaves, never by the module: the cost follows the cone.
///
/// The leaves are the nodes of the cone that are not And, Xor or constant nodes, ascending by
/// node ID; row `i` of the patterns of [`ConeSim::run`] is leaf `i`.
pub struct ConeSim<'ir> {
    graph: SimGraph<'ir>,
    leaves: Vec<NodeId>,
}

impl<'ir> ConeSim<'ir> {
    /// The graph of the cone of `lits`, literals of module `m`.
    ///
    /// # Errors
    /// `CHK0103` for a literal outside the circuit or in another module, `CHK0105` for a
    /// deleted node, `CHK0106` for a gate that reads a node of another module, `CHK0102` for a
    /// combinational loop in the cone.
    pub fn new(ir: &'ir BitIr, m: BModuleId, lits: &[Lit]) -> Result<ConeSim<'ir>, Diagnostic> {
        let nodes = LocalIndex::cone_nodes(ir, m, lits.iter().copied())?;
        let leaves: Vec<NodeId> = nodes
            .iter()
            .copied()
            .filter(|&n| {
                !matches!(
                    ir.node_kind(n),
                    NodeKind::And | NodeKind::Xor | NodeKind::Const0
                )
            })
            .collect();
        let ix = Arc::new(LocalIndex::of_nodes(nodes));
        let topo = topo_in(ir, &ix)?;
        let inputs: Vec<Lit> = leaves.iter().map(|&n| Lit::new(n, false)).collect();
        Ok(ConeSim {
            graph: SimGraph::over(&ix, ir, &topo, &inputs)?,
            leaves,
        })
    }

    /// The leaves of the cone, ascending: the node of each row of the patterns.
    #[must_use]
    pub fn leaves(&self) -> &[NodeId] {
        &self.leaves
    }

    /// The values of the cone under `pats`, one row per leaf.
    ///
    /// # Errors
    /// `CHK0103` when the patterns do not have a row per leaf, or the values do not fit in
    /// memory addressing.
    pub fn run(&self, pats: &Patterns) -> Result<Values, Diagnostic> {
        if pats.inputs() as usize != self.leaves.len() {
            return Err(Diagnostic::new(
                CHK0103,
                format!(
                    "the patterns have {} rows, but the cone has {} leaves",
                    pats.inputs(),
                    self.leaves.len()
                ),
            ));
        }
        self.graph.run(pats)
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::verbose_bit_mask,
    reason = "a test: a seeded generator with small numbers"
)]
mod tests {
    use sc_bit::BitIr;

    use super::*;
    use crate::cut::comb_cut;
    use crate::patterns::patterns;

    fn cut_lits(cut: &Cut) -> Vec<Lit> {
        cut.inputs.iter().map(|p| p.1).collect()
    }

    /// `n` inputs, then `gates` AND and XOR gates over the last 8 nodes, so that the module is
    /// deep, with the last gate as the output.
    fn module(n: u32, gates: usize) -> (BitIr, sc_bit::BModuleId) {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let mut all: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
        let mut s = 7u64;
        for _ in 0..gates {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let at = |k: u64| {
                let l = all[all.len() - 1 - ((s >> k) as usize % all.len().min(8))];
                if (s >> (k + 20)) & 1 == 1 { l.not() } else { l }
            };
            let (a, b) = (at(8), at(30));
            let g = if (s >> 50) & 3 == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            };
            all.push(g);
        }
        let last = *all.last().unwrap();
        ir.add_output(m, "y", 0, last).unwrap();
        (ir, m)
    }

    #[test]
    fn the_levels_are_one_above_the_deepest_fanin_and_the_counts_follow() {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "x", i).unwrap());
        let g1 = ir.and(m, a, b, None).unwrap();
        let g2 = ir.xor(m, g1, c, None).unwrap();
        let g3 = ir.and(m, g2, g1.not(), None).unwrap();
        let ix = LocalIndex::new(&ir, m);
        let topo = topo_in(&ir, &ix).unwrap();
        let level_of = |l: Lit| topo.level[ix.get(l.node()).unwrap()];
        assert_eq!(
            [a, b, c, g1, g2, g3].map(level_of),
            [0, 0, 0, 1, 2, 3],
            "levels"
        );
        // The zero row and the three inputs on level 0, one gate on each level above.
        assert_eq!(topo.counts, [4, 1, 1, 1]);
        assert_eq!(topo.order.len(), 6);
    }

    /// A gate that reads a gate made after it (rewired): the walk reaches the fanin first from
    /// the gate, and the gate is a level above it.
    #[test]
    fn a_gate_that_reads_a_later_gate_is_above_it_and_simulates_right() {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "x", i).unwrap());
        let g1 = ir.and(m, a, b, None).unwrap();
        let g2 = ir.xor(m, a, c, None).unwrap();
        let g3 = ir.and(m, g2, b, None).unwrap();
        let g4 = ir.xor(m, g1, g3, None).unwrap();
        // g1 = g3 & b now.
        ir.set_fanin(g1.node(), 0, g3).unwrap();
        ir.add_output(m, "y", 0, g4).unwrap();
        let cut = comb_cut(&ir, m);
        let pats = patterns(9, 3, 2);
        let ix = Arc::new(LocalIndex::new(&ir, m));
        let topo = check_cut(&ir, &ix, &cut, &pats).unwrap();
        let level_of = |l: Lit| topo.level[ix.get(l.node()).unwrap()];
        assert_eq!([g2, g3, g1, g4].map(level_of), [1, 2, 3, 4]);
        for ordered in [false, true] {
            let v = SimGraph::build(&ix, &ir, &topo, &cut_lits(&cut), ordered)
                .unwrap()
                .run(&pats)
                .unwrap();
            for p in 0..128 {
                let [x, y, z] = [0, 1, 2].map(|i| pats.bit(i, p));
                let want3 = (x ^ z) & y;
                let want1 = want3 & y;
                assert_eq!(v.bit(g3, p), Some(want3), "ordered {ordered} pattern {p}");
                assert_eq!(v.bit(g1, p), Some(want1));
                assert_eq!(v.bit(g4, p), Some(want1 ^ want3));
            }
        }
    }

    /// Both graphs, by level and in order, give the same value for every node.
    #[test]
    fn the_graph_by_level_and_the_graph_in_order_give_the_same_values() {
        for (n, gates) in [(5, 40), (9, 700), (30, 3000)] {
            let (ir, m) = module(n, gates);
            let cut = comb_cut(&ir, m);
            let pats = patterns(3, n, 13);
            let ix = Arc::new(LocalIndex::new(&ir, m));
            let topo = check_cut(&ir, &ix, &cut, &pats).unwrap();
            let by_level = SimGraph::build(&ix, &ir, &topo, &cut_lits(&cut), false)
                .unwrap()
                .run(&pats)
                .unwrap();
            let in_order = SimGraph::build(&ix, &ir, &topo, &cut_lits(&cut), true)
                .unwrap()
                .run(&pats)
                .unwrap();
            for id in ir.nodes_of(m) {
                assert_eq!(by_level.node(id), in_order.node(id), "{gates} gates, {id}");
            }
            assert!(by_level.node(ir.nodes_of(m)[0]).is_some());
        }
    }

    /// The patterns must have the rows of the cut: the graph does not look at it again.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "the patterns are not of the cut of this graph")]
    fn a_run_with_patterns_of_another_cut_is_refused() {
        let (ir, m) = module(4, 10);
        let cut = comb_cut(&ir, m);
        let pats = patterns(3, 4, 2);
        let ix = Arc::new(LocalIndex::new(&ir, m));
        let topo = check_cut(&ir, &ix, &cut, &pats).unwrap();
        let g = SimGraph::new(&ix, &ir, &topo, &cut).unwrap();
        let _ = g.run(&patterns(3, 3, 2));
    }
}
