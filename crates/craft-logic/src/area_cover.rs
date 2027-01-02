//! An area-oriented cover of an AIG by cuts of at most four leaves: every output cone becomes a
//! network of nodes, each a function of up to four nodes below it. It is the form that the
//! extraction of [`crate::fx`] works on; [`crate::area_extract`] runs both on the job of a unit.
//!
//! **Method.** Priority cuts (Mishchenko, Cho, Chatterjee and Brayton, "Combinational and
//! sequential mapping with priority cuts", ICCAD 2007): the cuts of a node are the merges of the
//! cuts its fanins kept ([`CutStore::compute_set`], the one cut computation of the crate), ranked
//! by area flow, and only the best [`CUTS`] are kept for the nodes above. Then the choice of one
//! cut for each node is improved by area recovery, as in that paper: one more pass of area flow
//! with the references of the cover so far, and two passes of exact local area (the nodes a cut
//! adds to the cover when its node is taken in, counted by referencing and dereferencing the
//! cover). Every node costs 1.
//!
//! **Parallel and serial parts.** The cut sets and the first area flow are made level by level,
//! the nodes of a level in parallel (a node reads only the sets and flows of lower levels), and
//! stored in node order, so the result does not depend on the thread count. The passes of area
//! recovery are serial: each choice changes the references that the next one reads, so the order
//! is part of the method. They read the kept cuts only (at most [`CUTS`] for each node, no
//! merge), which is small against the enumeration.
//!
//! **Cost.** Arrays of the size of the job, never of the design; the store holds at most
//! `CUTS + 1` cuts of 20 bytes for each node.

#![allow(
    clippy::cast_possible_truncation,
    reason = "node ids and gate counts are u32 by the contract of the AIGER model"
)]

use craft_aiger::Aig;
use craft_kernel::map_range;

use crate::cut::{Cut, CutOrder, CutParams, CutStore};
use crate::net::{Gate, Kind, NetError};
use crate::network::{LocalLit, Network};

/// The most leaves of a cut of the cover.
pub(crate) const K: u8 = 4;

/// The cuts kept for a node, next to the cut of the node itself (the `C` of the priority cuts;
/// the paper reports that 8 cuts give the area of an exhaustive enumeration within a percent).
pub(crate) const CUTS: usize = 8;

/// A level with fewer nodes than this is made on the calling thread.
const INLINE_LEVEL: usize = 64;

/// A job as plain arrays: node 0 the constant, the inputs at `1..=n_in`, then the gates in the
/// order of the model, which reads only lower nodes.
pub(crate) struct Plain {
    n_in: u32,
    gates: Vec<[LocalLit; 2]>,
    outs: Vec<LocalLit>,
}

impl Plain {
    /// Reads a model whose inputs are the variables `1..=n` and whose gates follow them in order
    /// (the form of [`crate::plain::abc_read_order`] and [`crate::plain::aig_of`]).
    ///
    /// # Errors
    /// A model in another numbering, or a gate that reads the constant or a later variable.
    pub(crate) fn from_aig(a: &Aig) -> Result<Plain, NetError> {
        let n_in = a.inputs.len() as u32;
        let bad = |m: &str| {
            NetError(format!(
                "the job is not in the order of a strashed model: {m}"
            ))
        };
        if a.inputs
            .iter()
            .enumerate()
            .any(|(i, &l)| l != 2 * (1 + i as u32))
        {
            return Err(bad("an input is not at its place"));
        }
        let mut gates = Vec::with_capacity(a.ands.len());
        for (k, g) in a.ands.iter().enumerate() {
            let lhs = 2 * (n_in + 1 + k as u32);
            if g.lhs != lhs || g.rhs0 >= lhs || g.rhs1 >= lhs || g.rhs0 < 2 || g.rhs1 < 2 {
                return Err(bad("a gate is not at its place or reads the constant"));
            }
            let (lo, hi) = (g.rhs0.min(g.rhs1), g.rhs0.max(g.rhs1));
            gates.push([LocalLit::from_raw(lo), LocalLit::from_raw(hi)]);
        }
        let top = 2 * (n_in + 1 + a.ands.len() as u32);
        if a.outputs.iter().any(|&o| o >= top) {
            return Err(bad("an output reads a variable that is not defined"));
        }
        Ok(Plain {
            n_in,
            gates,
            outs: a.outputs.iter().map(|&o| LocalLit::from_raw(o)).collect(),
        })
    }

    /// The inputs.
    pub(crate) fn n_in(&self) -> u32 {
        self.n_in
    }

    /// The output drivers.
    pub(crate) fn outs(&self) -> &[LocalLit] {
        &self.outs
    }

    fn gate(&self, node: u32) -> Option<[LocalLit; 2]> {
        node.checked_sub(self.n_in + 1)
            .and_then(|k| self.gates.get(k as usize).copied())
    }
}

impl Network for Plain {
    fn num_inputs(&self) -> u32 {
        self.n_in
    }
    fn num_ids(&self) -> u32 {
        1 + self.n_in + self.gates.len() as u32
    }
    fn gate_of(&self, node: u32) -> Option<Gate> {
        self.gate(node).map(|fanins| Gate {
            kind: Kind::And,
            fanins,
            tag: 0,
        })
    }
    fn num_outputs(&self) -> u32 {
        self.outs.len() as u32
    }
    fn output(&self, k: u32) -> LocalLit {
        self.outs[k as usize]
    }
}

/// A node of the cover: the function `tt` of `root` over its leaves (row `r` is bit `r`, leaf
/// `i` is bit `i` of `r`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lut {
    /// The gate of the job that the node stands for.
    pub root: u32,
    leaves: [u32; 4],
    n: u8,
    /// The function over the leaves.
    pub tt: u16,
}

impl Lut {
    /// The leaves, ascending: inputs of the job or roots of other nodes of the cover.
    pub(crate) fn leaves(&self) -> &[u32] {
        &self.leaves[..usize::from(self.n)]
    }
}

/// The order of two cuts in a choice: the lower cost, then fewer leaves, then the lower leaves.
fn rank(a: (f64, &Cut), b: (f64, &Cut)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0)
        .then_with(|| (a.1.num_leaves(), a.1.leaves()).cmp(&(b.1.num_leaves(), b.1.leaves())))
}

/// Whether cut `a` is taken before cut `b`.
fn better(a: (f64, &Cut), b: (f64, &Cut)) -> bool {
    rank(a, b) == std::cmp::Ordering::Less
}

/// The state of the area recovery: the choice of each gate and the references of the cover.
struct Choice<'a> {
    net: &'a Plain,
    store: &'a CutStore,
    /// The index of the chosen cut in the set of each node.
    best: Vec<u8>,
    /// How many nodes of the cover, or outputs, read each node.
    refs: Vec<u32>,
    stack: Vec<u32>,
}

impl Choice<'_> {
    fn cut(&self, node: u32, i: u8) -> Cut {
        self.store
            .get(node)
            .and_then(|s| s.get(usize::from(i)).copied())
            .unwrap_or_else(|| unreachable!("every gate of the job has its set"))
    }

    /// Takes the cone of `cut` into the cover and gives the number of nodes that this adds.
    fn reference(&mut self, cut: &Cut) -> u32 {
        let mut added = 1;
        self.stack.clear();
        self.stack.extend_from_slice(cut.leaves());
        while let Some(l) = self.stack.pop() {
            self.refs[l as usize] += 1;
            if self.refs[l as usize] == 1 && self.net.gate(l).is_some() {
                added += 1;
                let c = self.cut(l, self.best[l as usize]);
                self.stack.extend_from_slice(c.leaves());
            }
        }
        added
    }

    /// Takes the cone of `cut` out of the cover again and gives the number of nodes freed.
    fn dereference(&mut self, cut: &Cut) -> u32 {
        let mut freed = 1;
        self.stack.clear();
        self.stack.extend_from_slice(cut.leaves());
        while let Some(l) = self.stack.pop() {
            self.refs[l as usize] -= 1;
            if self.refs[l as usize] == 0 && self.net.gate(l).is_some() {
                freed += 1;
                let c = self.cut(l, self.best[l as usize]);
                self.stack.extend_from_slice(c.leaves());
            }
        }
        freed
    }

    /// The references of the cover that the choices give, from the outputs down.
    fn count_refs(&mut self) {
        self.refs.iter_mut().for_each(|r| *r = 0);
        for o in &self.net.outs {
            self.refs[o.node() as usize] += 1;
        }
        for node in (self.net.n_in + 1..self.net.num_ids()).rev() {
            if self.refs[node as usize] > 0 {
                let c = self.cut(node, self.best[node as usize]);
                for &l in c.leaves() {
                    self.refs[l as usize] += 1;
                }
            }
        }
    }

    /// One pass of area flow over the gates, in order, with the references of the cover mixed
    /// into the estimate `est` of each node; `flow` is updated as the pass goes.
    fn flow_pass(&mut self, est: &mut [f64], flow: &mut [f64]) {
        for node in self.net.n_in + 1..self.net.num_ids() {
            let e = &mut est[node as usize];
            *e = ((2.0 * *e + f64::from(self.refs[node as usize])) / 3.0).max(1.0);
            let n = self.store.get(node).map_or(0, |s| s.len());
            let mut pick: Option<(f64, Cut, u8)> = None;
            for i in 0..n as u8 {
                let c = self.cut(node, i);
                if c.is_trivial(node) {
                    continue;
                }
                let f = flow_cost(flow, &c);
                if pick.as_ref().is_none_or(|p| better((f, &c), (p.0, &p.1))) {
                    pick = Some((f, c, i));
                }
            }
            if let Some((f, _, i)) = pick {
                self.best[node as usize] = i;
                flow[node as usize] = f / est[node as usize];
            }
        }
    }

    /// One pass of exact local area over the gates, in order.
    fn exact_pass(&mut self) {
        for node in self.net.n_in + 1..self.net.num_ids() {
            let used = self.refs[node as usize] > 0;
            if used {
                let c = self.cut(node, self.best[node as usize]);
                self.dereference(&c);
            }
            let n = self.store.get(node).map_or(0, |s| s.len());
            let mut pick: Option<(f64, Cut, u8)> = None;
            for i in 0..n as u8 {
                let c = self.cut(node, i);
                if c.is_trivial(node) {
                    continue;
                }
                let area = f64::from(self.reference(&c));
                self.dereference(&c);
                if pick
                    .as_ref()
                    .is_none_or(|p| better((area, &c), (p.0, &p.1)))
                {
                    pick = Some((area, c, i));
                }
            }
            if let Some((_, c, i)) = pick {
                self.best[node as usize] = i;
                if used {
                    self.reference(&c);
                }
            }
        }
    }
}

/// The gates of `net` grouped by level, in node order inside a level, and the start of each level
/// in the list (level 0, the inputs, is empty; one more entry at the end).
fn by_levels(net: &Plain) -> (Vec<u32>, Vec<u32>) {
    let ids = net.num_ids() as usize;
    let first_gate = net.n_in + 1;
    let mut level = vec![0_u32; ids];
    let mut depth = 0;
    for node in first_gate..ids as u32 {
        if let Some(f) = net.gate(node) {
            let l = 1 + level[f[0].node() as usize].max(level[f[1].node() as usize]);
            level[node as usize] = l;
            depth = depth.max(l);
        }
    }
    let mut starts = vec![0_u32; depth as usize + 2];
    for node in first_gate..ids as u32 {
        starts[level[node as usize] as usize + 1] += 1;
    }
    for l in 1..starts.len() {
        starts[l] += starts[l - 1];
    }
    let mut by_level = vec![0_u32; ids - first_gate as usize];
    let mut at = starts.clone();
    for node in first_gate..ids as u32 {
        let l = level[node as usize] as usize;
        by_level[at[l] as usize] = node;
        at[l] += 1;
    }
    (by_level, starts)
}

/// The cost of a cut by area flow: 1 for its node and the flows of its leaves.
fn flow_cost(flow: &[f64], c: &Cut) -> f64 {
    1.0 + c.leaves().iter().map(|&l| flow[l as usize]).sum::<f64>()
}

/// The cover of `net`: one node for each gate that the cover uses, ascending by root. With
/// `first_cut` (a fault of the tests) every node takes the first cut of its set that is not the
/// node itself, with no ranking and no area recovery.
pub(crate) fn area_cover(net: &Plain, first_cut: bool) -> Vec<Lut> {
    let ids = net.num_ids() as usize;
    let first_gate = net.n_in + 1;
    let (by_level, starts) = by_levels(net);
    let depth = starts.len() - 2;
    // the fanout of each node in the job: the estimate of its references in the cover
    let mut est = vec![0_f64; ids];
    for g in &net.gates {
        est[g[0].node() as usize] += 1.0;
        est[g[1].node() as usize] += 1.0;
    }
    for o in &net.outs {
        est[o.node() as usize] += 1.0;
    }
    let mut store = CutStore::new(CutParams {
        k: K,
        limit: 250,
        order: CutOrder::Abc,
    });
    for i in 1..=net.n_in {
        store.set_input(i);
    }
    let mut flow = vec![0_f64; ids];
    let mut best = vec![0_u8; ids];
    for l in 1..=depth {
        let nodes = &by_level[starts[l] as usize..starts[l + 1] as usize];
        let one = |k: usize| -> (Vec<Cut>, u64, u8, f64) {
            let node = nodes[k];
            let (set, hits) = store.compute_set(net, node).unwrap_or_default();
            // the best `CUTS` by area flow; the stored set keeps the order of the sizes that the
            // merge of the nodes above reads (the cut of the node itself first)
            let mut order: Vec<(f64, usize)> = set
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.is_trivial(node))
                .map(|(i, c)| (flow_cost(&flow, c), i))
                .collect();
            if !first_cut {
                order.sort_by(|a, b| rank((a.0, &set[a.1]), (b.0, &set[b.1])));
            }
            order.truncate(CUTS);
            let top = order.first().map_or(0, |r| r.1);
            let top_cost = order.first().map_or(1.0, |r| r.0);
            let mut keep: Vec<usize> = order.iter().map(|r| r.1).collect();
            keep.sort_unstable();
            let mut out: Vec<Cut> = Vec::with_capacity(keep.len() + 1);
            let mut pick = 0_u8;
            if let Some(t) = set.iter().find(|c| c.is_trivial(node)) {
                out.push(*t);
            }
            for i in keep {
                if i == top {
                    pick = out.len() as u8;
                }
                out.push(set[i]);
            }
            (out, hits, pick, top_cost / est[node as usize].max(1.0))
        };
        let made: Vec<(Vec<Cut>, u64, u8, f64)> = if nodes.len() < INLINE_LEVEL {
            (0..nodes.len()).map(one).collect()
        } else {
            map_range(nodes.len(), one)
        };
        for (&node, (set, hits, pick, f)) in nodes.iter().zip(made) {
            store.store(node, set, hits);
            best[node as usize] = pick;
            flow[node as usize] = f;
        }
    }
    let mut ch = Choice {
        net,
        store: &store,
        best,
        refs: vec![0; ids],
        stack: Vec::new(),
    };
    ch.count_refs();
    if !first_cut {
        ch.flow_pass(&mut est, &mut flow);
        ch.count_refs();
        ch.exact_pass();
        ch.exact_pass();
        ch.count_refs();
    }
    (first_gate..ids as u32)
        .filter(|&n| ch.refs[n as usize] > 0)
        .map(|root| {
            let c = ch.cut(root, ch.best[root as usize]);
            let mut leaves = [0_u32; 4];
            leaves[..c.num_leaves()].copy_from_slice(c.leaves());
            Lut {
                root,
                leaves,
                n: c.num_leaves() as u8,
                tt: (c.truth() & 0xffff) as u16,
            }
        })
        .collect()
}
