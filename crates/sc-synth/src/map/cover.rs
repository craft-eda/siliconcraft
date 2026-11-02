//! The area cover: library cells that implement a module's logic for minimum area.
//!
//! Every demanded literal (a module output, a register pin, a cell or instance input, a
//! tri-state pin: the outputs of `sc_check::comb_cut`) is implemented by a cell, a wire or an
//! inverter. A node has two phases, the node and its complement, and each phase is chosen on
//! its own (Rudell89):
//!
//! - a cut of the node whose function matches a cell implements the phase that the match gives
//!   (`Match::out_neg`), with an inverter on every leaf the match needs negated;
//! - the other phase is that cell plus one inverter, whichever is cheaper than a cell of its
//!   own. A node needed in both phases has one inverter, never two.
//!
//! The cover is found in three passes. The first minimises area flow (the area of the cell plus
//! the flow of its leaves divided by their estimated uses) from the inputs to the outputs
//! (Manohararajah06). Each of the two next passes replaces the implementation of every used
//! node by the one that adds the least exact area, counting the cells that only it uses
//! (reference counting, the exact local area of (Mishchenko07)). A node keeps its choice unless
//! another is cheaper, so a pass never increases the area.
//!
//! Three kinds of cut need no cell, and a cut is reduced to the leaves its function depends on
//! before it is matched:
//!
//! - a constant stays a constant: a consumer reads `Lit::FALSE` or `Lit::TRUE` as it would an
//!   RTL constant, and the tie cells come later from `synth.insert_ties`;
//! - a function of one leaf is a wire to that leaf, or to its complement (an inverter, shared
//!   with the other users of that phase);
//! - a node whose cuts all match no cell makes the cover fail: `SYN0405` (`SYN0407` when all
//!   are special-purpose) when only cells that may not be chosen would cover it, `SYN0401` when
//!   no cell at all would. `SYN0408` when a node reads a node that has no implementation yet
//!   (cuts that do not belong to the IR).

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    reason = "a module has fewer than MAX_NODES nodes, a cut has at most six leaves, and every node a lookup asks for is in the sorted ID list that the cuts and the demands built"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_check::comb_cut;
use sc_core::id::LibCellId;

use super::cuts::{Cut, Cuts};
use crate::codes::{SYN0401, SYN0405, SYN0407, SYN0408};
use crate::matchlib::{Excluded, Match, MatchLib, Reason};

/// One cell of the cover.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    /// The literal that the output of the cell carries: `Lit::new(n, false)` is the node `n`,
    /// `Lit::new(n, true)` its complement.
    pub root: Lit,
    /// The cell.
    pub cell: LibCellId,
    /// The literals that feed the cell, one per input pin, in master pin order. Each is the
    /// literal of a signal that is a module source or the root of another gate; wires are
    /// already followed.
    pub inputs: Vec<Lit>,
}

/// The cover of one module.
///
/// A constant is no cell: a consumer that reads `Lit::FALSE` or `Lit::TRUE`, directly or
/// through [`Cover::driver`], is driven by the constant, and the tie cells are placed by
/// `synth.insert_ties` after mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    /// The cells, ascending by `root`. A root appears once.
    pub gates: Vec<Gate>,
    /// The wires: a literal of a node that is implemented by a plain connection, and the
    /// literal of the signal it is connected to. Ascending by the first literal. See
    /// [`Cover::driver`].
    pub wires: Vec<(Lit, Lit)>,
    /// The total cell area in square microns: the cells of `gates`.
    pub area: f64,
    /// The area of the cover after each pass: the area-flow pass first, then each exact pass.
    pub passes: Vec<f64>,
}

impl Cover {
    /// The literal of the signal that carries `l`: `l` itself, or the target of its wire.
    /// Consumers of the module (ports, registers, cells) are connected to the driver of the
    /// literal they read.
    #[must_use]
    pub fn driver(&self, l: Lit) -> Lit {
        self.wires
            .binary_search_by_key(&l.raw(), |w| w.0.raw())
            .map_or(l, |i| self.wires[i].1)
    }
}

/// The area cover of module `m` with one area-flow pass and two exact passes.
///
/// `cuts` are the priority cuts of `m` (use `enumerate_priced` for the area flow to rank them
/// by cell area).
///
/// # Errors
/// `SYN0405` (`SYN0407` when all are special-purpose cells) when only cells that may not be
/// chosen cover a node, `SYN0401` when no cell covers it.
pub fn cover(ir: &BitIr, m: BModuleId, cuts: &Cuts, lib: &MatchLib) -> Result<Cover, Diagnostic> {
    cover_passes(ir, m, cuts, lib, 2)
}

/// As [`cover`], with `exact` exact passes after the area-flow pass.
///
/// # Errors
/// As [`cover`].
pub fn cover_passes(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
) -> Result<Cover, Diagnostic> {
    let demands: Vec<Lit> = comb_cut(ir, m).outputs.iter().map(|o| o.1).collect();
    cover_demands(ir, m, cuts, lib, exact, &demands)
}

/// As [`cover_passes`], for the literals in `demands` instead of the outputs of `comb_cut`.
/// The caller lists every literal the module reads, for example `SeqMap::demands` after
/// `map_seq`, which replaces the control literals of the sequential elements by the literals
/// that drive the pins of their cells.
///
/// # Errors
/// As [`cover`].
pub fn cover_demands(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    lib: &MatchLib,
    exact: u8,
    demands: &[Lit],
) -> Result<Cover, Diagnostic> {
    let mut st = State::new(ir, cuts, lib, demands);
    st.flow(&st.estimate(ir, demands));
    if let Some(d) = demands
        .iter()
        .find(|d| !st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())])
    {
        return Err(st.explain(ir, m, cuts, lib, *d));
    }
    st.select(demands);
    let mut passes = vec![st.area()];
    for _ in 0..exact {
        st.exact();
        passes.push(st.area());
    }
    let (gates, wires) = st.emit();
    Ok(Cover {
        gates,
        wires,
        area: st.area(),
        passes,
    })
}

// ---- candidates -------------------------------------------------------------------------------

/// How a candidate implements a phase of a node.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// A library cell. It gives the node when `out_neg` is false and its complement when true.
    Gate { cell: LibCellId, out_neg: bool },
    /// A wire to `leaf`, complemented when `flip`. A constant is a wire to node 0.
    Alias { leaf: u32, flip: bool },
}

/// One way to implement a node: a reduced cut and a cell (or wire) for it, as
/// [`State::cand`] reads it from a [`Packed`].
#[derive(Clone, Copy, Debug)]
struct Cand {
    kind: Kind,
    area: f64,
    len: u8,
    /// The literals that feed the cell, in master pin order. For a wire, the leaf.
    ins: [Lit; 6],
}

/// A [`Cand`] as the cover stores it: the leaves are positions in the cut of the node that it
/// was made from, and the cell an entry of `State::cells`, so a candidate takes 12 bytes and
/// not the 48 of a [`Cand`]. A node has tens of candidates.
#[derive(Clone, Copy, Debug)]
struct Packed {
    /// The entry of the cell in `State::cells`; 0 for a wire.
    cell: u32,
    /// Four bits per input, in master pin order: the position of its leaf in the cut (three
    /// bits), then whether it is negated. For a wire to a leaf, the position of the leaf.
    ins: u32,
    /// The position of the cut in the cuts of the node.
    cut: u16,
    /// The input count (bits 0 to 2), a wire (`WIRE`), the output negation of a cell or the
    /// complement of a wire (`NEG`), a wire to the constant (`CONST`).
    flags: u8,
}

impl Packed {
    const WIRE: u8 = 1 << 3;
    const NEG: u8 = 1 << 4;
    const CONST: u8 = 1 << 5;
}

const _: () = assert!(std::mem::size_of::<Packed>() == 12);

impl Cand {
    fn inputs(&self) -> &[Lit] {
        &self.ins[..usize::from(self.len)]
    }
}

/// What implements one phase of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Imp {
    /// Nothing covers the phase.
    None,
    /// The node is a source and the phase is its signal.
    Source,
    /// An inverter on the other phase.
    Inv,
    /// Candidate `i` of the node.
    Cand(u32),
}

/// A cut with the leaves its function does not depend on removed: the positions in the cut of
/// the leaves kept, and the function over them.
fn reduce(c: &Cut) -> (Vec<usize>, u64) {
    let k = usize::from(c.size());
    let tt = c.tt();
    let depends = |i: usize| {
        (0..1usize << k)
            .filter(|r| r >> i & 1 == 0)
            .any(|r| tt >> r & 1 != tt >> (r | 1 << i) & 1)
    };
    let keep: Vec<usize> = (0..k).filter(|&i| depends(i)).collect();
    if keep.len() == k {
        return (keep, tt);
    }
    let mut t = 0u64;
    for r in 0..1usize << keep.len() {
        let row = keep
            .iter()
            .enumerate()
            .fold(0usize, |acc, (j, &i)| acc | (r >> j & 1) << i);
        t |= (tt >> row & 1) << r;
    }
    (keep, t)
}

// ---- the state --------------------------------------------------------------------------------

/// Every table is indexed by a dense local index, the position of the node in `ids`, so a module
/// costs memory in proportion to its own size and not to the size of the design. The local
/// order is the order of the node IDs. The candidates of all nodes are in one list.
struct State<'a> {
    inv_cell: LibCellId,
    inv_area: f64,
    /// The cuts the candidates were made from.
    cuts: &'a Cuts,
    /// The cells that the candidates name, with their areas, in the order first seen.
    cells: Vec<(LibCellId, f64)>,
    /// The IDs of the nodes the cover knows, ascending: those of the cuts and of the demands.
    ids: Vec<u32>,
    /// Logic nodes (local indices), fanins first.
    order: Vec<u32>,
    logic: Vec<bool>,
    /// Where the cuts of each logic node start in the list of all cuts (`Cuts::first`).
    first_cut: Vec<usize>,
    /// The candidates of the nodes, one after the other: those of node `n` are
    /// `cands[cand_at[n]..cand_at[n + 1]]`.
    cands: Vec<Packed>,
    cand_at: Vec<usize>,
    imp: Vec<[Imp; 2]>,
    ok: Vec<[bool; 2]>,
    af: Vec<[f64; 2]>,
    refs: Vec<[u32; 2]>,
}

const INF: f64 = f64::INFINITY;

impl<'a> State<'a> {
    fn new(ir: &BitIr, cuts: &'a Cuts, lib: &MatchLib, demands: &[Lit]) -> State<'a> {
        let mut ids: Vec<u32> = cuts.known().to_vec();
        ids.extend(demands.iter().map(|d| d.node().raw()));
        ids.sort_unstable();
        ids.dedup();
        let n_nodes = ids.len();
        let (inv_cell, inv_area) = lib.inverter();
        let mut st = State {
            inv_cell,
            inv_area,
            cuts,
            cells: Vec::new(),
            ids,
            order: Vec::new(),
            logic: vec![false; n_nodes],
            first_cut: vec![0; n_nodes],
            cands: Vec::new(),
            cand_at: Vec::with_capacity(n_nodes + 1),
            imp: vec![[Imp::None; 2]; n_nodes],
            ok: vec![[false; 2]; n_nodes],
            af: vec![[INF; 2]; n_nodes],
            refs: vec![[0; 2]; n_nodes],
        };
        st.order = topological(ir, cuts)
            .into_iter()
            .map(|n| st.loc(n) as u32)
            .collect();
        for &n in &st.order {
            st.logic[n as usize] = true;
        }
        // The candidates in local order: those of a node do not depend on the order in which
        // the nodes are visited.
        let mut matcher: BTreeMap<(u8, u64), Vec<Match>> = BTreeMap::new();
        let mut cell_ix: BTreeMap<LibCellId, u32> = BTreeMap::new();
        let mut cells: Vec<(LibCellId, f64)> = Vec::new();
        for n in 0..n_nodes {
            st.cand_at.push(st.cands.len());
            if !st.logic[n] {
                continue;
            }
            let node = st.node(n);
            st.first_cut[n] = cuts.first(node).expect("a logic node has cuts");
            let mut intern = |cell: LibCellId, area: f64| {
                *cell_ix.entry(cell).or_insert_with(|| {
                    cells.push((cell, area));
                    (cells.len() - 1) as u32
                })
            };
            candidates(
                cuts.mappable(node),
                lib,
                &mut matcher,
                &mut intern,
                &mut st.cands,
            );
        }
        st.cand_at.push(st.cands.len());
        st.cands.shrink_to_fit();
        st.cells = cells;
        st
    }

    /// The number of candidates of node `n`.
    fn count(&self, n: usize) -> usize {
        self.cand_at[n + 1] - self.cand_at[n]
    }

    /// Candidate `i` of node `n`.
    fn cand(&self, n: usize, i: usize) -> Cand {
        let p = self.cands[self.cand_at[n] + i];
        let cut = self.cuts.at(self.first_cut[n] + usize::from(p.cut));
        let leaf = |slot: usize| cut.leaves()[(p.ins >> (4 * slot) & 0b111) as usize];
        let neg = p.flags & Packed::NEG != 0;
        let mut ins = [Lit::FALSE; 6];
        if p.flags & Packed::WIRE != 0 {
            let leaf = if p.flags & Packed::CONST != 0 {
                NodeId::new(0)
            } else {
                leaf(0)
            };
            ins[0] = Lit::new(leaf, false);
            return Cand {
                kind: Kind::Alias {
                    leaf: leaf.raw(),
                    flip: neg,
                },
                area: 0.0,
                len: 1,
                ins,
            };
        }
        let len = p.flags & 0b111;
        for (slot, x) in ins.iter_mut().enumerate().take(usize::from(len)) {
            *x = Lit::new(leaf(slot), p.ins >> (4 * slot + 3) & 1 == 1);
        }
        let (cell, area) = self.cells[p.cell as usize];
        Cand {
            kind: Kind::Gate { cell, out_neg: neg },
            area,
            len,
            ins,
        }
    }

    /// The candidates of node `n`, in order.
    fn cands_of(&self, n: usize) -> impl Iterator<Item = Cand> + '_ {
        (0..self.count(n)).map(move |i| self.cand(n, i))
    }

    /// The local index of the node with ID `raw`.
    fn loc(&self, raw: u32) -> usize {
        self.ids
            .binary_search(&raw)
            .expect("a node the cover knows")
    }

    /// The node of a local index.
    fn node(&self, n: usize) -> NodeId {
        NodeId::new(self.ids[n])
    }

    fn is_logic(&self, n: usize) -> bool {
        self.logic[n]
    }

    /// The estimated number of uses of each node: the fanins of the logic nodes and the
    /// demands, at least one.
    fn estimate(&self, ir: &BitIr, demands: &[Lit]) -> Vec<f64> {
        let mut uses = vec![0u32; self.ids.len()];
        for &n in &self.order {
            for f in ir.fanins(self.node(n as usize)) {
                uses[self.loc(f.node().raw())] += 1;
            }
        }
        for d in demands {
            uses[self.loc(d.node().raw())] += 1;
        }
        uses.into_iter().map(|u| f64::from(u.max(1))).collect()
    }

    // ---- the area-flow pass ----

    /// Sets `af`, `ok` and `imp` of a node from the cost of its best implementation of each
    /// phase: the direct ones, then the other phase plus an inverter.
    fn settle(&mut self, n: usize, direct: [(f64, Imp); 2]) {
        for p in 0..2 {
            let alt = direct[1 - p].0 + self.inv_area;
            let (cost, imp) = if direct[p].0 <= alt && direct[p].0.is_finite() {
                direct[p]
            } else if alt.is_finite() {
                (alt, Imp::Inv)
            } else {
                (INF, Imp::None)
            };
            self.af[n][p] = cost;
            self.imp[n][p] = imp;
            self.ok[n][p] = cost.is_finite();
        }
    }

    fn flow(&mut self, est: &[f64]) {
        // A constant is free in both values.
        self.settle(0, [(0.0, Imp::Source), (0.0, Imp::Source)]);
        for n in 0..self.ids.len() {
            if n != 0 && !self.is_logic(n) {
                self.settle(n, [(0.0, Imp::Source), (INF, Imp::None)]);
            }
        }
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            let mut direct = [(INF, Imp::None); 2];
            for (ci, c) in self.cands_of(n).enumerate() {
                let spread = |lits: &[(Lit, usize)]| -> Option<f64> {
                    let mut s = 0.0;
                    for (l, ph) in lits {
                        let x = self.loc(l.node().raw());
                        if !self.ok[x][*ph] {
                            return None;
                        }
                        s += self.af[x][*ph] / est[x];
                    }
                    Some(s)
                };
                match c.kind {
                    Kind::Gate { out_neg, .. } => {
                        let lits: Vec<(Lit, usize)> = c
                            .inputs()
                            .iter()
                            .map(|l| (*l, usize::from(l.is_compl())))
                            .collect();
                        let p = usize::from(out_neg);
                        if let Some(s) = spread(&lits) {
                            let cost = c.area + s;
                            if cost < direct[p].0 {
                                direct[p] = (cost, Imp::Cand(ci as u32));
                            }
                        }
                    }
                    Kind::Alias { leaf, flip } => {
                        for (p, d) in direct.iter_mut().enumerate() {
                            let lp = p ^ usize::from(flip);
                            if let Some(s) = spread(&[(Lit::new(NodeId::new(leaf), false), lp)])
                                && s < d.0
                            {
                                *d = (s, Imp::Cand(ci as u32));
                            }
                        }
                    }
                }
            }
            self.settle(n, direct);
        }
    }

    // ---- reference counting ----

    /// The (node, phase) pairs that implementation `imp` of phase `p` of node `n` uses.
    fn children(&self, n: usize, p: usize, imp: Imp) -> Vec<(usize, usize)> {
        match imp {
            Imp::None | Imp::Source => Vec::new(),
            Imp::Inv => vec![(n, 1 - p)],
            Imp::Cand(i) => {
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Gate { .. } => c
                        .inputs()
                        .iter()
                        .map(|l| (self.loc(l.node().raw()), usize::from(l.is_compl())))
                        .collect(),
                    Kind::Alias { leaf, flip } => vec![(self.loc(leaf), p ^ usize::from(flip))],
                }
            }
        }
    }

    /// Adds (`up`) or removes one use of (`n`, `p`). Returns the area of the cells that this
    /// starts or stops using.
    fn bump(&mut self, n: usize, p: usize, up: bool) -> f64 {
        let mut total = 0.0;
        let mut stack = vec![(n, p)];
        while let Some((n, p)) = stack.pop() {
            let r = &mut self.refs[n][p];
            if up {
                *r += 1;
                if *r != 1 {
                    continue;
                }
            } else {
                *r -= 1;
                if *r != 0 {
                    continue;
                }
            }
            total += self.own_of(n, self.imp[n][p]);
            stack.extend(self.children(n, p, self.imp[n][p]));
        }
        total
    }

    /// Resets the uses and takes one for each demand.
    fn select(&mut self, demands: &[Lit]) {
        self.refs.iter_mut().for_each(|r| *r = [0; 2]);
        for d in demands {
            self.bump(self.loc(d.node().raw()), usize::from(d.is_compl()), true);
        }
    }

    /// The area of the cells in use, summed in node order.
    fn area(&self) -> f64 {
        let mut a = 0.0;
        for n in 0..self.refs.len() {
            for p in 0..2 {
                if self.refs[n][p] > 0 {
                    a += self.own_of(n, self.imp[n][p]);
                }
            }
        }
        a
    }

    // ---- the exact pass ----

    /// The implementations that phase `p` of node `n` can have now.
    fn options(&self, n: usize, p: usize) -> Vec<Imp> {
        let mut v = Vec::new();
        for (ci, c) in self.cands_of(n).enumerate() {
            let valid = match c.kind {
                Kind::Gate { out_neg, .. } => {
                    usize::from(out_neg) == p
                        && c.inputs()
                            .iter()
                            .all(|l| self.ok[self.loc(l.node().raw())][usize::from(l.is_compl())])
                }
                Kind::Alias { leaf, flip } => self.ok[self.loc(leaf)][p ^ usize::from(flip)],
            };
            if valid {
                v.push(Imp::Cand(ci as u32));
            }
        }
        // The inverter of the other phase, unless that phase is itself the inverter: at most
        // one phase of a node is an inverter, so no inverter reads an inverter.
        if n != 0 && self.imp[n][1 - p] != Imp::Inv && self.ok[n][1 - p] {
            v.push(Imp::Inv);
        }
        if !self.is_logic(n) && n != 0 && p == 0 {
            v.push(Imp::Source);
        }
        v
    }

    fn exact(&mut self) {
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            for p in 0..2 {
                if self.refs[n][p] == 0 {
                    continue;
                }
                let cur = self.imp[n][p];
                let mut best = (self.release(n, p, cur), cur);
                for opt in self.options(n, p) {
                    if opt == cur {
                        continue;
                    }
                    let a = self.trial(n, p, opt);
                    if a < best.0 - 1e-9 {
                        best = (a, opt);
                    }
                }
                self.imp[n][p] = best.1;
                for (cn, cp) in self.children(n, p, best.1) {
                    self.bump(cn, cp, true);
                }
            }
        }
    }

    /// Stops using the children of `imp` and returns the area that frees, with the cell of `imp`
    /// itself.
    fn release(&mut self, n: usize, p: usize, imp: Imp) -> f64 {
        let own = self.own_of(n, imp);
        let kids = self.children(n, p, imp);
        own + kids
            .into_iter()
            .map(|(c, q)| self.bump(c, q, false))
            .sum::<f64>()
    }

    /// The area that implementing (`n`, `p`) by `imp` would add, leaving the uses as they are.
    fn trial(&mut self, n: usize, p: usize, imp: Imp) -> f64 {
        let kids = self.children(n, p, imp);
        let mut a = self.own_of(n, imp);
        for &(c, q) in &kids {
            a += self.bump(c, q, true);
        }
        for &(c, q) in &kids {
            self.bump(c, q, false);
        }
        a
    }

    /// The area of the cell of `imp` for phase `p` of node `n`, not counting what it uses.
    fn own_of(&self, n: usize, imp: Imp) -> f64 {
        match imp {
            Imp::None | Imp::Source => 0.0,
            Imp::Inv => self.inv_area,
            Imp::Cand(i) => {
                let c = self.cands[self.cand_at[n] + i as usize];
                if c.flags & Packed::WIRE == 0 {
                    self.cells[c.cell as usize].1
                } else {
                    0.0
                }
            }
        }
    }

    // ---- the result ----

    /// The signal that carries (`n`, `p`) once wires are followed.
    fn resolve(&self, mut n: usize, mut p: usize) -> Lit {
        while let Imp::Cand(i) = self.imp[n][p] {
            let c = self.cand(n, i as usize);
            let Kind::Alias { leaf, flip } = c.kind else {
                break;
            };
            p ^= usize::from(flip);
            n = self.loc(leaf);
        }
        Lit::new(self.node(n), p == 1)
    }

    fn emit(&self) -> (Vec<Gate>, Vec<(Lit, Lit)>) {
        let mut gates = Vec::new();
        let mut wires = Vec::new();
        for n in 0..self.refs.len() {
            for p in 0..2 {
                if self.refs[n][p] == 0 {
                    continue;
                }
                let root = Lit::new(self.node(n), p == 1);
                match self.imp[n][p] {
                    Imp::None | Imp::Source => {}
                    Imp::Inv => gates.push(Gate {
                        root,
                        cell: self.inv_cell,
                        inputs: vec![self.resolve(n, 1 - p)],
                    }),
                    Imp::Cand(i) => {
                        let c = self.cand(n, i as usize);
                        match c.kind {
                            Kind::Gate { cell, .. } => gates.push(Gate {
                                root,
                                cell,
                                inputs: c
                                    .inputs()
                                    .iter()
                                    .map(|l| {
                                        self.resolve(
                                            self.loc(l.node().raw()),
                                            usize::from(l.is_compl()),
                                        )
                                    })
                                    .collect(),
                            }),
                            Kind::Alias { .. } => wires.push((root, self.resolve(n, p))),
                        }
                    }
                }
            }
        }
        (gates, wires)
    }

    // ---- failure ----

    /// `SYN0408` for the lowest failing node that has a candidate reading a node that the visit
    /// order reaches later (the lowest such node), so the node saw it unimplemented.
    fn unordered(&self, ir: &BitIr, m: BModuleId, d: Lit) -> Diagnostic {
        let failed = |x: usize| !self.ok[x][0] && !self.ok[x][1];
        let mut rank = vec![usize::MAX; self.ids.len()];
        for (i, &n) in self.order.iter().enumerate() {
            rank[n as usize] = i;
        }
        let mut seen = vec![false; self.ids.len()];
        let mut stack = vec![self.loc(d.node().raw())];
        let mut found: Option<(usize, usize)> = None;
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x], true) || !failed(x) {
                continue;
            }
            let ins: Vec<Lit> = self.cands_of(x).flat_map(|c| c.inputs().to_vec()).collect();
            for l in ins {
                let y = self.loc(l.node().raw());
                if self.is_logic(y) && rank[y] > rank[x] && found.is_none_or(|f| (x, y) < f) {
                    found = Some((x, y));
                }
                stack.push(y);
            }
        }
        let (x, y) = found.unwrap_or((self.loc(d.node().raw()), self.loc(d.node().raw())));
        let (x, y) = (self.ids[x] as usize, self.ids[y] as usize);
        let module = ir.module_name(m);
        Diagnostic::new(
            SYN0408,
            format!(
                "module `{module}`: node {x} has cuts that read node {y}, which the cover visits after node {x}, so node {y} has no implementation when node {x} is visited"
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "node": x, "input": y }))
    }

    /// The error for the demanded literal `d`, which no cover implements: the failing node that
    /// the demand reaches, lowest node ID first.
    fn explain(&self, ir: &BitIr, m: BModuleId, cuts: &Cuts, lib: &MatchLib, d: Lit) -> Diagnostic {
        let failed = |x: usize| !self.ok[x][0] && !self.ok[x][1];
        let mut seen = vec![false; self.ids.len()];
        let mut stack = vec![self.loc(d.node().raw())];
        let mut culprit: Option<usize> = None;
        while let Some(x) = stack.pop() {
            if std::mem::replace(&mut seen[x], true) || !failed(x) {
                continue;
            }
            if self.count(x) == 0 {
                culprit = Some(culprit.map_or(x, |c| c.min(x)));
            }
            for c in self.cands_of(x) {
                stack.extend(c.inputs().iter().map(|l| self.loc(l.node().raw())));
            }
            if self.is_logic(x) {
                stack.extend(
                    ir.fanins(self.node(x))
                        .iter()
                        .map(|l| self.loc(l.node().raw())),
                );
            }
        }
        let Some(n) = culprit else {
            // Every failing node has candidates, so one reads a node that was not covered
            // before it: the order and the cuts do not belong together.
            return self.unordered(ir, m, d);
        };
        let module = ir.module_name(m);
        let node = self.node(n);
        let n = node.raw() as usize;
        let mut cells: BTreeMap<LibCellId, &Excluded> = BTreeMap::new();
        let what;
        {
            let mut smallest: Option<(usize, u64)> = None;
            for c in cuts.mappable(node) {
                let (leaves, tt) = reduce(c);
                for e in lib.excluded(tt, leaves.len() as u8) {
                    cells.insert(e.cell, e);
                }
                if smallest.is_none_or(|(k, _)| leaves.len() < k) {
                    smallest = Some((leaves.len(), tt));
                }
            }
            what = smallest.map_or_else(
                || format!("node {n}"),
                |(k, tt)| {
                    format!("node {n}, whose smallest cut has the function {tt:#x} of {k} inputs")
                },
            );
        }
        if cells.is_empty() {
            return Diagnostic::new(
                SYN0401,
                format!(
                    "module `{module}`: no cell of the libraries, usable or not, implements {what}, in any input order or phase"
                ),
            )
            .with_payload(serde_json::json!({ "module": module, "node": n }));
        }
        let shown: Vec<String> = cells
            .values()
            .take(6)
            .map(|e| format!("`{}` ({})", e.name, e.reason.text()))
            .collect();
        let more = cells.len().saturating_sub(shown.len());
        let names: Vec<&str> = cells.values().map(|e| e.name.as_str()).collect();
        // Cells kept out by the flag or a pattern are SYN0405; if every one is a cell with a
        // special purpose, SYN0407.
        let code = if cells.values().all(|e| e.reason == Reason::Special) {
            SYN0407
        } else {
            SYN0405
        };
        Diagnostic::new(
            code,
            format!(
                "module `{module}`: no usable cell implements {what}; only cells that may not be chosen do: {}{}",
                shown.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "node": n, "cells": names }))
    }
}

// ---- building the candidates ------------------------------------------------------------------

/// The logic nodes of the module with fanins first (node IDs): a depth-first post-order from the
/// lowest node ID, so the order is fixed by the IR.
fn topological(ir: &BitIr, cuts: &Cuts) -> Vec<u32> {
    let logic = |n: NodeId| !cuts.mappable(n).is_empty();
    let at = |n: NodeId| cuts.index(n).expect("a node the cuts know");
    let mut state = vec![0u8; cuts.known().len()];
    let mut order = Vec::new();
    for root in cuts.nodes() {
        if !logic(root) || state[at(root)] != 0 {
            continue;
        }
        // A node is marked when it is entered, not when it is pushed: a fanin that another
        // fanin of the same node reads must come out first, so the fanins are taken one at a
        // time (`next` is the fanin to look at) and a node is emitted after all of them.
        let mut stack = vec![(root, 0usize)];
        state[at(root)] = 1;
        while let Some(&mut (n, ref mut next)) = stack.last_mut() {
            let fanins = ir.fanins(n);
            let mut entered = None;
            while *next < fanins.len() {
                let c = fanins[*next].node();
                *next += 1;
                if logic(c) && state[at(c)] == 0 {
                    entered = Some(c);
                    break;
                }
            }
            if let Some(c) = entered {
                state[at(c)] = 1;
                stack.push((c, 0));
            } else {
                stack.pop();
                state[at(n)] = 2;
                order.push(n.raw());
            }
        }
    }
    order
}

/// The ways to implement a node from its cuts, cheapest cells first within a cut, added to
/// `out`. One candidate per distinct way: the same wire, or the same output phase on the same
/// leaf literals (the first, hence the smallest, cell wins). `intern` gives the entry of a
/// cell with its area in `State::cells`.
fn candidates(
    cuts: &[Cut],
    lib: &MatchLib,
    matcher: &mut BTreeMap<(u8, u64), Vec<Match>>,
    intern: &mut dyn FnMut(LibCellId, f64) -> u32,
    out: &mut Vec<Packed>,
) {
    let mut seen: Vec<(Option<bool>, Vec<u32>)> = Vec::new();
    for (ci, c) in cuts.iter().enumerate() {
        let (keep, tt) = reduce(c);
        let leaves: Vec<NodeId> = keep.iter().map(|&i| c.leaves()[i]).collect();
        match leaves.len() {
            0 => {
                let key = (None, vec![0, u32::from(tt & 1 == 1)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, None, tt & 1 == 1));
                }
            }
            1 => {
                let flip = tt & 0b11 == 0b01;
                let key = (None, vec![leaves[0].raw(), u32::from(flip)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, Some(keep[0]), flip));
                }
            }
            k => {
                let found = matcher
                    .entry((k as u8, tt))
                    .or_insert_with(|| lib.matches_all(tt, k as u8));
                for mt in found.iter() {
                    // Every matched cell is a combinational cell of `k` variables, each a pin.
                    let pins = lib.var_pins(mt.cell).filter(|p| p.len() == k);
                    debug_assert!(pins.is_some(), "no pins for the matched cell {:?}", mt.cell);
                    let Some(pins) = pins else {
                        continue;
                    };
                    let mut vars: Vec<usize> = (0..k).collect();
                    vars.sort_by_key(|&i| pins[i]);
                    let mut ins = [Lit::FALSE; 6];
                    let mut packed = 0u32;
                    for (slot, &i) in vars.iter().enumerate() {
                        let leaf = usize::from(mt.perm[i]);
                        let neg = mt.in_neg >> i & 1 == 1;
                        ins[slot] = Lit::new(leaves[leaf], neg);
                        packed |= (keep[leaf] as u32 | u32::from(neg) << 3) << (4 * slot);
                    }
                    let mut key: Vec<u32> = ins[..k].iter().map(|l| l.raw()).collect();
                    key.sort_unstable();
                    let key = (Some(mt.out_neg), key);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    out.push(Packed {
                        cell: intern(mt.cell, mt.area),
                        ins: packed,
                        cut: u16::try_from(ci).expect("a node has at most u16::MAX cuts"),
                        flags: k as u8 | if mt.out_neg { Packed::NEG } else { 0 },
                    });
                }
            }
        }
    }
}

/// A wire from cut `cut` to the leaf at position `leaf` of it, or to the constant (`None`),
/// complemented when `flip`.
fn alias(cut: usize, leaf: Option<usize>, flip: bool) -> Packed {
    Packed {
        cell: 0,
        ins: leaf.unwrap_or(0) as u32,
        cut: u16::try_from(cut).expect("a node has at most u16::MAX cuts"),
        flags: 1
            | Packed::WIRE
            | if flip { Packed::NEG } else { 0 }
            | if leaf.is_none() { Packed::CONST } else { 0 },
    }
}
