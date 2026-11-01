//! One round of [`StepCheck::Each`](super::StepCheck::Each) on a reduced model (untrusted).
//!
//! The round's model is a structurally hashed AIG of the two frames of the step, built only
//! for the cones of the items, in three moves:
//!
//! 1. Speculative reduction, as the signal correspondence of `scorr` \[@mishchenko08\] and
//!    the register correspondence of \[@vaneijk00\]: a live item that equates two frame-0
//!    latches, or a latch and a constant, and that has no excuse left at frame 0, makes them
//!    one variable of the model. Frame-0 latches are free, so this only narrows frame 0 to the
//!    states in which the item holds: it is the item's hypothesis, not an assumption on top of
//!    it. Its excuse is left when it is `first` (0 in this case, see below) or a guard that
//!    another merged item makes 0, as an x rail that a live `gx == 0` sets. Every other live
//!    item stays a frame-0 hypothesis: its literal in the model, asserted.
//! 2. Sweeping, as FRAIG \[@mishchenko05\] and the SAT sweeping of \[@kuehlmann02\], with the
//!    engineering of \[@mishchenko06c\]: the model is simulated on random words and its nodes
//!    are put in classes by their values; in topological order each node is checked against
//!    the first node of its class by a SAT call with [`SWEEP_SHARE`] of the round's conflict
//!    limit, and merged into it when they are equal. A counterexample is kept and every 64 of them are
//!    simulated together to split the classes; the solver holds only the cones of its calls
//!    and is made again once it has [`RECYCLE_VARS`] variables and [`RECYCLE_CALLS`] calls. The merges are equalities of
//!    the logic alone, true in every state. A register pair whose next-state cones agree after
//!    the merges has the violation literal 0 and needs no call.
//! 3. One call per live item whose violation at frame 1 is not the constant 0, on a solver of
//!    its own: the cone of the violation and the frame-0 hypotheses that share a model
//!    variable with it (transitively). The call costs the cone, not the design.
//!
//! The step from the reset state (`first` set at frame 0) does not depend on the round: the
//! frame-0 state is the reset state, where every live bad property holds (the base case
//! showed it for every reset state) and every candidate is excused by `first`. It is checked
//! once, in the first round, with the latches at their reset values: a bounded model check of
//! the step after reset. Every later step model takes `first` as 0 at frame 0.
//!
//! The fixed point is the one of the plain encoding. Every drop is a real counterexample to
//! induction: a model of a call extends to all hypotheses, because the hypotheses outside the
//! call share no variable with it and all of them hold together in every state one step after
//! reset (the reset check dropped every item that does not hold there, and `first` is 0
//! there). A call that is unsatisfiable on fewer hypotheses is unsatisfiable on all of them.
//! A merge of the sweep is a true equality, so it changes no answer.
//!
//! Cost per round, with `C` the nodes of the cones of the live items in the model: building
//! and simulating it `O(C)`, the substitution `O(n)` per pass (a pass per guard level), each
//! 64 sweep counterexamples `O(C)` to simulate and split the classes, each sweep call the
//! cones it adds to a solver of at most [`RECYCLE_VARS`] variables (plus one cone), each item
//! call `O(cone + its hypotheses)` to encode. Memory `O(C)` words.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and solver literals of small gates"
)]

use std::collections::HashMap;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit};
use sc_sat::{BatSolver, Lit as SLit, Model, SatResult, SatSolver};

use super::{Induction, Item, Lanes, Rel, RoundLog, Run, StepCheck};
use crate::SearchStop;

/// A literal of a round's model: `2 * node + complement`. Node 0 is the constant 0.
type G = u32;
const G0: G = 0;
const G1: G = 1;
const NONE: G = u32::MAX;

/// The random simulation words of each node.
const RANDOM_WORDS: usize = 4;
/// The sweep makes its solver again when it has more than [`RECYCLE_VARS`] variables and
/// has answered [`RECYCLE_CALLS`] calls since it was made (both measured on ibex-small, see the
/// design page).
const RECYCLE_VARS: u32 = 5000;
/// The conflicts of a sweep call: the round's limit divided by this, a tenth (measured on
/// ibex-small, see the design page).
const SWEEP_SHARE: u64 = 10;
const RECYCLE_CALLS: u64 = 100;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Leaf {
    /// A frame-0 latch (the representative of its class), by index.
    Latch(u32),
    /// A frame-0 input, by index.
    In0(u32),
    /// A frame-1 input, by index.
    In1(u32),
}

#[derive(Clone, Copy, Debug)]
enum GNode {
    Zero,
    Leaf(Leaf),
    And(G, G),
}

fn node(g: G) -> usize {
    (g >> 1) as usize
}

fn neg(g: G) -> bool {
    g & 1 == 1
}

fn lit_of(n: usize) -> G {
    u32::try_from(2 * n).unwrap_or(NONE)
}

/// The word `w` of literal `g` from the per-node words `col`.
fn wlit(col: &[u64], g: G) -> u64 {
    col[node(g)] ^ if neg(g) { !0 } else { 0 }
}

/// The `SplitMix64` finaliser (Steele, Lea and Flood, OOPSLA 2014).
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The random word `w` of a leaf: the same leaf has the same words in every round.
fn leaf_word(leaf: Leaf, w: usize) -> u64 {
    let (tag, i) = match leaf {
        Leaf::Latch(i) => (1u64, i),
        Leaf::In0(i) => (2, i),
        Leaf::In1(i) => (3, i),
    };
    mix(mix(tag << 40 ^ u64::from(i)) ^ (w as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// A structurally hashed AIG.
struct Graph {
    nodes: Vec<GNode>,
    strash: HashMap<(G, G), G>,
}

impl Graph {
    fn new() -> Graph {
        Graph {
            nodes: vec![GNode::Zero],
            strash: HashMap::new(),
        }
    }

    fn leaf(&mut self, leaf: Leaf) -> G {
        self.nodes.push(GNode::Leaf(leaf));
        lit_of(self.nodes.len() - 1)
    }

    /// The and of `a` and `b`, simplified and hashed.
    fn and(&mut self, a: G, b: G) -> G {
        if a == G0 || b == G0 || a == b ^ 1 {
            return G0;
        }
        if a == G1 || a == b {
            return b;
        }
        if b == G1 {
            return a;
        }
        let key = (a.min(b), a.max(b));
        if let Some(&g) = self.strash.get(&key) {
            return g;
        }
        self.nodes.push(GNode::And(key.0, key.1));
        let g = lit_of(self.nodes.len() - 1);
        self.strash.insert(key, g);
        g
    }

    fn or(&mut self, a: G, b: G) -> G {
        self.and(a ^ 1, b ^ 1) ^ 1
    }

    /// `a == b`.
    fn eq(&mut self, a: G, b: G) -> G {
        let p = self.and(a, b ^ 1);
        let q = self.and(a ^ 1, b);
        self.and(p ^ 1, q ^ 1)
    }
}

/// The Tseitin encoding of nodes of a [`Graph`] in one solver, made on demand.
struct Tseitin {
    lits: Vec<Option<SLit>>,
}

impl Tseitin {
    fn new() -> Tseitin {
        Tseitin { lits: Vec::new() }
    }

    fn get(&self, g: G) -> Option<SLit> {
        self.lits
            .get(node(g))
            .copied()
            .flatten()
            .map(|s| if neg(g) { !s } else { s })
    }

    /// The solver literal of `g`, adding the clauses of its cone that are not there yet.
    fn lit(&mut self, nodes: &[GNode], s: &mut BatSolver, g: G) -> SLit {
        if self.lits.len() < nodes.len() {
            self.lits.resize(nodes.len(), None);
        }
        let mut stack = vec![node(g)];
        while let Some(&n) = stack.last() {
            if self.lits[n].is_some() {
                stack.pop();
                continue;
            }
            let out = match nodes[n] {
                GNode::Zero => {
                    let v = SLit::pos(s.new_var());
                    s.add_clause(&[!v]);
                    Some(v)
                }
                GNode::Leaf(_) => Some(SLit::pos(s.new_var())),
                GNode::And(a, b) => match (self.get(a), self.get(b)) {
                    (Some(sa), Some(sb)) => {
                        let v = SLit::pos(s.new_var());
                        s.add_clause(&[!v, sa]);
                        s.add_clause(&[!v, sb]);
                        s.add_clause(&[v, !sa, !sb]);
                        Some(v)
                    }
                    (sa, sb) => {
                        if sa.is_none() {
                            stack.push(node(a));
                        }
                        if sb.is_none() {
                            stack.push(node(b));
                        }
                        None
                    }
                },
            };
            if let Some(v) = out {
                self.lits[n] = Some(v);
                stack.pop();
            }
        }
        match self.get(g) {
            Some(v) => v,
            None => unreachable!("the cone was encoded"),
        }
    }

    /// The value of `g` in `m`: a constant, or an encoded node; 0 for a node it lacks.
    fn value(&self, m: &Model, g: G) -> bool {
        if node(g) == 0 {
            return neg(g);
        }
        self.get(g).is_some_and(|s| m.lit_value(s))
    }
}

/// What the sweep of a round did.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct SweepLog {
    /// Its solver calls.
    pub calls: u64,
    /// The nodes it merged.
    pub merges: u64,
    /// The calls that found a difference.
    pub cex: u64,
    /// The conflicts of its calls.
    pub conflicts: u64,
}

/// The sweep of one model `r` into a swept copy `out`.
struct Sweep<'r> {
    r: &'r Graph,
    out: Graph,
    /// Per node of `r`, its literal in `out` (`NONE` until made).
    map: Vec<G>,
    /// The random words per node of `r`, one column per word.
    words: Vec<Vec<u64>>,
    /// Per node of `r`, its class (`NONE`: alone).
    class_of: Vec<u32>,
    /// The classes, members in increasing order.
    classes: Vec<Vec<u32>>,
    /// The counterexamples not simulated yet: per node of `r`, one bit per counterexample (the
    /// leaves' values).
    pending: Vec<u64>,
    npending: u32,
    batches: usize,
    solver: BatSolver,
    enc: Tseitin,
    since_recycle: u64,
    conflicts: u64,
    log: SweepLog,
}

impl<'r> Sweep<'r> {
    fn new(r: &'r Graph, conflicts: u64) -> Sweep<'r> {
        let n = r.nodes.len();
        let mut words = vec![vec![0u64; n]; RANDOM_WORDS];
        for (w, col) in words.iter_mut().enumerate() {
            for k in 0..n {
                let v = match r.nodes[k] {
                    GNode::Zero => 0,
                    GNode::Leaf(leaf) => leaf_word(leaf, w),
                    GNode::And(a, b) => wlit(col, a) & wlit(col, b),
                };
                col[k] = v;
            }
        }
        let mut s = Sweep {
            r,
            out: Graph::new(),
            map: vec![NONE; n],
            words,
            class_of: vec![NONE; n],
            classes: Vec::new(),
            pending: vec![0; n],
            npending: 0,
            batches: 0,
            solver: BatSolver::new(),
            enc: Tseitin::new(),
            since_recycle: 0,
            conflicts,
            log: SweepLog::default(),
        };
        s.map[0] = G0;
        // Classes by the words, complemented so that bit 0 of word 0 is 0.
        let mut by_key: HashMap<Vec<u64>, u32> = HashMap::new();
        for k in 0..n {
            let flip = if s.phase(k) { !0u64 } else { 0 };
            let key: Vec<u64> = s.words.iter().map(|col| col[k] ^ flip).collect();
            let next = u32::try_from(s.classes.len()).unwrap_or(NONE);
            let c = *by_key.entry(key).or_insert(next);
            if c == next {
                s.classes.push(Vec::new());
            }
            s.classes[c as usize].push(u32::try_from(k).unwrap_or(NONE));
        }
        s.settle_classes();
        s
    }

    fn phase(&self, k: usize) -> bool {
        self.words[0][k] & 1 == 1
    }

    /// Marks the members of classes of one node as alone.
    fn settle_classes(&mut self) {
        for (c, ms) in self.classes.iter().enumerate() {
            let c = if ms.len() > 1 {
                u32::try_from(c).unwrap_or(NONE)
            } else {
                NONE
            };
            for &m in ms {
                self.class_of[m as usize] = c;
            }
        }
    }

    /// Simulates the pending counterexamples and splits the classes by them.
    fn refine(&mut self) {
        if self.npending == 0 {
            return;
        }
        let n = self.r.nodes.len();
        let mut col = std::mem::take(&mut self.pending);
        for k in 0..n {
            if let GNode::And(a, b) = self.r.nodes[k] {
                let v = wlit(&col, a) & wlit(&col, b);
                col[k] = v;
            }
        }
        let mask = if self.npending >= 64 {
            !0u64
        } else {
            (1u64 << self.npending) - 1
        };
        let old = std::mem::take(&mut self.classes);
        for ms in old {
            if ms.len() < 2 {
                continue;
            }
            // The parts in the order of their first member.
            let mut index: HashMap<u64, usize> = HashMap::new();
            let mut parts: Vec<Vec<u32>> = Vec::new();
            for m in ms {
                let flip = if self.phase(m as usize) { !0u64 } else { 0 };
                let v = (col[m as usize] ^ flip) & mask;
                let p = *index.entry(v).or_insert_with(|| {
                    parts.push(Vec::new());
                    parts.len() - 1
                });
                parts[p].push(m);
            }
            self.classes.extend(parts);
        }
        self.class_of.fill(NONE);
        self.settle_classes();
        self.pending = vec![0; n];
        self.npending = 0;
        self.batches += 1;
    }

    /// Adds the leaf values of `m` (a model of the sweep solver) as a counterexample; a leaf
    /// the call did not see takes a random value.
    fn add_cex(&mut self, m: &Model) {
        let bit = 1u64 << self.npending;
        for k in 0..self.r.nodes.len() {
            let GNode::Leaf(leaf) = self.r.nodes[k] else {
                continue;
            };
            let g = self.map[k];
            let v = if g != NONE && self.enc.get(g).is_some() {
                self.enc.value(m, g)
            } else {
                leaf_word(leaf, RANDOM_WORDS + self.batches) & bit != 0
            };
            if v {
                self.pending[k] |= bit;
            }
        }
        self.npending += 1;
        if self.npending == 64 {
            self.refine();
        }
    }

    /// Whether `x == y` in `out`: `Some(true)` equal, `Some(false)` a difference (kept as a
    /// counterexample), `None` out of conflicts.
    fn prove(&mut self, run: &Run, x: G, y: G) -> Result<Option<bool>, SearchStop> {
        if self.solver.num_vars() > RECYCLE_VARS && self.since_recycle >= RECYCLE_CALLS {
            self.solver = BatSolver::new();
            self.enc = Tseitin::new();
            self.since_recycle = 0;
        }
        self.since_recycle += 1;
        let sx = self.enc.lit(&self.out.nodes, &mut self.solver, x);
        let sy = self.enc.lit(&self.out.nodes, &mut self.solver, y);
        let d = SLit::pos(self.solver.new_var());
        self.solver.add_clause(&[!d, sx, sy]);
        self.solver.add_clause(&[!d, !sx, !sy]);
        self.log.calls += 1;
        let check = StepCheck::Each {
            conflicts: self.conflicts,
            lanes: false,
        };
        let c0 = self.solver.stats().conflicts;
        let r = run.solve_within(&mut self.solver, &[d], check)?;
        self.log.conflicts += self.solver.stats().conflicts - c0;
        // The difference literal is used once.
        self.solver.add_clause(&[!d]);
        Ok(match r {
            SatResult::Unsat(_) => Some(true),
            SatResult::Sat(m) => {
                self.log.cex += 1;
                self.add_cex(&m);
                Some(false)
            }
            SatResult::Exhausted => None,
        })
    }

    /// Makes `out` from `r`, node by node in topological order, each node merged into the
    /// first node of its class when a call shows them equal.
    fn run(&mut self, run: &Run) -> Result<(), SearchStop> {
        for k in 1..self.r.nodes.len() {
            let g = match self.r.nodes[k] {
                GNode::Zero => G0,
                GNode::Leaf(leaf) => self.out.leaf(leaf),
                GNode::And(a, b) => {
                    let (ma, mb) = (self.tr(a), self.tr(b));
                    let own = self.out.and(ma, mb);
                    self.against_class(run, k, own)?
                }
            };
            self.map[k] = g;
        }
        Ok(())
    }

    /// The literal node `k` (made as `own`) takes: the first node of its class if a call
    /// shows them equal, else `own`.
    fn against_class(&mut self, run: &Run, k: usize, own: G) -> Result<G, SearchStop> {
        let c = self.class_of[k];
        if c == NONE {
            return Ok(own);
        }
        let first = self.classes[c as usize][0] as usize;
        if first >= k {
            return Ok(own);
        }
        let target = self.map[first] ^ u32::from(self.phase(first) != self.phase(k));
        if target == own {
            return Ok(own);
        }
        if self.prove(run, own, target)? == Some(true) {
            self.log.merges += 1;
            return Ok(target);
        }
        Ok(own)
    }

    /// The literal of `out` for literal `g` of `r`.
    fn tr(&self, g: G) -> G {
        self.map[node(g)] ^ u32::from(neg(g))
    }
}

/// A union-find with parity over the constant (0) and the latches (`1 + index`).
struct Classes {
    parent: Vec<u32>,
    parity: Vec<bool>,
}

impl Classes {
    fn new(latches: usize) -> Classes {
        Classes {
            parent: (0..=u32::try_from(latches).unwrap_or(u32::MAX)).collect(),
            parity: vec![false; latches + 1],
        }
    }

    /// The root of `x` and the parity of `x` against it.
    fn find(&mut self, x: u32) -> (u32, bool) {
        let mut path = Vec::new();
        let mut r = x;
        while self.parent[r as usize] != r {
            path.push(r);
            r = self.parent[r as usize];
        }
        // From the node next to the root outwards: each parity against the root.
        let mut acc = false;
        for &p in path.iter().rev() {
            acc ^= self.parity[p as usize];
            self.parity[p as usize] = acc;
            self.parent[p as usize] = r;
        }
        (r, path.first().is_some_and(|&p| self.parity[p as usize]))
    }

    /// Makes `value(x) == value(y) ^ t`; `false` (and no change) if that contradicts the
    /// classes.
    fn union(&mut self, x: u32, y: u32, t: bool) -> bool {
        let (rx, px) = self.find(x);
        let (ry, py) = self.find(y);
        let t = t ^ px ^ py;
        if rx == ry {
            return !t;
        }
        let (lo, hi) = (rx.min(ry), rx.max(ry));
        self.parent[hi as usize] = lo;
        self.parity[hi as usize] = t;
        true
    }
}

/// Which case of the step a model is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    /// Frame 0 is the reset state: latches at their reset values, no hypotheses.
    Reset,
    /// Frame 0 has `first` at 0 and the live items as hypotheses.
    Step,
}

/// The shared inputs of the rounds.
pub(super) struct Ctx<'a> {
    pub aig: &'a Aig,
    pub items: &'a [Item],
    /// The latch of `first` (a reset marker: reset value 1, next state 0).
    pub first: u32,
    /// Per AIG variable, the latch index plus 1, or 0.
    pub latch_of: Vec<u32>,
}

impl<'a> Ctx<'a> {
    /// The context when `first` is a reset marker (a latch literal with reset value 1 and
    /// next state 0), else `None`: then the plain encoding is used.
    pub fn new(aig: &'a Aig, items: &'a [Item], first: Lit) -> Option<Ctx<'a>> {
        if first.is_negated() || first.is_const() {
            return None;
        }
        let mut latch_of = vec![0u32; aig.num_vars() as usize + 1];
        let mut marker = None;
        for (k, l) in aig.latches().iter().enumerate() {
            let k = u32::try_from(k).ok()?;
            latch_of[l.var as usize] = k + 1;
            if l.var == first.var() && l.init == Init::One && l.next == Lit::FALSE {
                marker = Some(k);
            }
        }
        Some(Ctx {
            aig,
            items,
            first: marker?,
            latch_of,
        })
    }

    /// The class node of `l` if it is a constant or a latch literal, with its complement.
    fn class_of(&self, l: Lit) -> Option<(u32, bool)> {
        if l.var() == 0 {
            return Some((0, l.is_negated()));
        }
        match self.latch_of.get(l.var() as usize) {
            Some(&k) if k > 0 => Some((k, l.is_negated())),
            _ => None,
        }
    }
}

/// The model of one round and the frame-0 latches it maps to.
struct Model2<'c, 'a> {
    cx: &'c Ctx<'a>,
    g: Graph,
    mode: Mode,
    classes: Classes,
    /// Per AIG variable, its literal at frame 0 and 1 (`NONE` until made).
    f0: Vec<G>,
    f1: Vec<G>,
    /// Per class root (latch index plus 1), its leaf.
    leaf_of: HashMap<u32, G>,
}

impl Model2<'_, '_> {
    fn latch0(&mut self, k: u32) -> G {
        let latch = &self.cx.aig.latches()[k as usize];
        if self.mode == Mode::Reset {
            match latch.init {
                Init::Zero => return G0,
                Init::One => return G1,
                Init::Free => {}
            }
            return *self
                .leaf_of
                .entry(k + 1)
                .or_insert_with(|| self.g.leaf(Leaf::Latch(k)));
        }
        let (root, p) = self.classes.find(k + 1);
        let base = if root == 0 {
            G0
        } else {
            *self
                .leaf_of
                .entry(root)
                .or_insert_with(|| self.g.leaf(Leaf::Latch(root - 1)))
        };
        base ^ u32::from(p)
    }

    /// The literal of AIG literal `l` at `frame` (0 or 1).
    fn lit(&mut self, frame: usize, l: Lit) -> G {
        let mut stack = vec![(frame, l.var())];
        while let Some(&(f, v)) = stack.last() {
            let table = if f == 0 { &self.f0 } else { &self.f1 };
            if table[v as usize] != NONE {
                stack.pop();
                continue;
            }
            let out = match self.cx.aig.node(v) {
                None => Some(G0),
                Some(Node::Input(i)) => {
                    let i = u32::try_from(i).unwrap_or(u32::MAX);
                    Some(
                        self.g
                            .leaf(if f == 0 { Leaf::In0(i) } else { Leaf::In1(i) }),
                    )
                }
                Some(Node::Latch(id)) => {
                    let k = u32::try_from(id.index()).unwrap_or(u32::MAX);
                    if f == 0 {
                        Some(self.latch0(k))
                    } else {
                        let next = self.cx.aig.latches()[k as usize].next;
                        let s = self.f0[next.var() as usize];
                        if s == NONE {
                            stack.push((0, next.var()));
                            None
                        } else {
                            Some(s ^ u32::from(next.is_negated()))
                        }
                    }
                }
                Some(Node::And(a, b)) => {
                    let t = if f == 0 { &self.f0 } else { &self.f1 };
                    let (sa, sb) = (t[a.var() as usize], t[b.var() as usize]);
                    if sa != NONE && sb != NONE {
                        let ga = sa ^ u32::from(a.is_negated());
                        let gb = sb ^ u32::from(b.is_negated());
                        Some(self.g.and(ga, gb))
                    } else {
                        if sa == NONE {
                            stack.push((f, a.var()));
                        }
                        if sb == NONE {
                            stack.push((f, b.var()));
                        }
                        None
                    }
                }
            };
            if let Some(g) = out {
                if f == 0 {
                    self.f0[v as usize] = g;
                } else {
                    self.f1[v as usize] = g;
                }
                stack.pop();
            }
        }
        let t = if frame == 0 { &self.f0 } else { &self.f1 };
        t[l.var() as usize] ^ u32::from(l.is_negated())
    }

    /// The literal "`item` holds at `frame`".
    fn holds(&mut self, frame: usize, item: &Item) -> G {
        let rel = match item.rel {
            Rel::Equal(a, b) | Rel::Inverse(a, b) => {
                let (x, y) = (self.lit(frame, a), self.lit(frame, b));
                let eq = self.g.eq(x, y);
                if matches!(item.rel, Rel::Equal(..)) {
                    eq
                } else {
                    eq ^ 1
                }
            }
            Rel::Holds(a) => self.lit(frame, a),
        };
        let mut acc = rel;
        for &e in &item.excuse {
            let ge = self.lit(frame, e);
            acc = self.g.or(acc, ge);
        }
        acc
    }
}

/// The root of `x` in the union-find `comp` (path halving).
fn root(comp: &mut [u32], mut x: u32) -> u32 {
    while comp[x as usize] != x {
        let p = comp[x as usize];
        comp[x as usize] = comp[p as usize];
        x = p;
    }
    x
}

/// The merges of the step case: every live item that equates latches (or a latch and a
/// constant) with no excuse left at frame 0. Returns per item whether it is settled at frame
/// 0 (merged, or excused there for good).
fn merge(cx: &Ctx<'_>, alive: &[bool], classes: &mut Classes) -> Vec<bool> {
    let n = cx.items.len();
    let mut done = vec![false; n];
    // `first` is 0 in the step case.
    classes.union(cx.first + 1, 0, false);
    loop {
        let mut changed = false;
        for (i, item) in cx.items.iter().enumerate() {
            if !alive[i] || done[i] {
                continue;
            }
            // The excuses: each must be a known 0; a known 1 settles the item.
            let mut open = false;
            let mut excused = false;
            for &e in &item.excuse {
                match cx.class_of(e).map(|(c, p)| (classes.find(c), p)) {
                    Some(((0, q), p)) => {
                        if q ^ p {
                            excused = true;
                        }
                    }
                    _ => open = true,
                }
            }
            if excused {
                done[i] = true;
                changed = true;
                continue;
            }
            if open {
                continue;
            }
            let (a, b, inv) = match item.rel {
                Rel::Equal(a, b) => (a, b, false),
                Rel::Inverse(a, b) => (a, b, true),
                Rel::Holds(a) => (a, Lit::FALSE, true),
            };
            let (Some((ca, pa)), Some((cb, pb))) = (cx.class_of(a), cx.class_of(b)) else {
                continue;
            };
            // A contradiction keeps the item as a hypothesis. It does not occur with a reset
            // marker: every live item holds in every state one step after reset.
            if classes.union(ca, cb, inv ^ pa ^ pb) {
                done[i] = true;
                changed = true;
            }
        }
        if !changed {
            return done;
        }
    }
}

/// One round in `mode`: builds the round's model from the items live now, sweeps it, checks
/// each live item at frame 1 and drops the ones that fail (or whose call runs out). Adds to
/// `log`.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the round shares the tables of the loop"
)]
pub(super) fn run_round(
    cx: &Ctx<'_>,
    run: &Run,
    conflicts: u64,
    lanes: &Lanes<'_>,
    mode: Mode,
    alive: &mut [bool],
    round: u64,
    log: &mut RoundLog,
    out: &mut Induction,
) -> Result<(), SearchStop> {
    let started = run.start.elapsed();
    let aig = cx.aig;
    let n = cx.items.len();
    let vars = aig.num_vars() as usize + 1;
    let mut classes = Classes::new(aig.latches().len());
    let settled = match mode {
        Mode::Reset => vec![true; n],
        Mode::Step => merge(cx, alive, &mut classes),
    };
    let mut m = Model2 {
        cx,
        g: Graph::new(),
        mode,
        classes,
        f0: vec![NONE; vars],
        f1: vec![NONE; vars],
        leaf_of: HashMap::new(),
    };
    // The frame-0 hypotheses that are not merged, and the violations at frame 1.
    let mut hyps: Vec<G> = Vec::new();
    for (i, item) in cx.items.iter().enumerate() {
        if alive[i] && !settled[i] {
            hyps.push(m.holds(0, item));
        }
    }
    let mut viol: Vec<(usize, G)> = Vec::new();
    for (i, item) in cx.items.iter().enumerate() {
        if alive[i] {
            viol.push((i, m.holds(1, item) ^ 1));
        }
    }
    // The frame-0 latches and inputs, for the lanes.
    let latch_g: Vec<G> = (0..aig.latches().len())
        .map(|k| m.latch0(u32::try_from(k).unwrap_or(u32::MAX)))
        .collect();
    let input_g: Vec<G> = aig
        .inputs()
        .map(|(_, v)| m.lit(0, Lit::new(v, false)))
        .collect();

    let mut sweep = Sweep::new(&m.g, (conflicts / SWEEP_SHARE).max(1));
    let swept = sweep.run(run);
    log.sweep_ms +=
        u64::try_from(run.start.elapsed().saturating_sub(started).as_millis()).unwrap_or(u64::MAX);
    log.sweep_calls += sweep.log.calls;
    log.merges += sweep.log.merges;
    log.conflicts += sweep.log.conflicts;
    swept?;
    let hyps: Vec<G> = hyps
        .into_iter()
        .map(|h| sweep.tr(h))
        .filter(|&h| h != G1)
        .collect();
    let viol: Vec<(usize, G)> = viol.into_iter().map(|(i, v)| (i, sweep.tr(v))).collect();
    let latch_g: Vec<G> = latch_g.into_iter().map(|g| sweep.tr(g)).collect();
    let input_g: Vec<G> = input_g.into_iter().map(|g| sweep.tr(g)).collect();
    let g = &sweep.out;

    // The hypotheses by component: nodes joined through the cones of the hypotheses.
    let nodes = g.nodes.len();
    let id = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
    let mut comp: Vec<u32> = (0..id(nodes)).collect();
    let mut in_hyp = vec![false; nodes];
    for &h in &hyps {
        let mut stack = vec![node(h)];
        while let Some(k) = stack.pop() {
            if in_hyp[k] {
                continue;
            }
            in_hyp[k] = true;
            if let GNode::And(a, b) = g.nodes[k] {
                for c in [node(a), node(b)] {
                    let (rk, rc) = (root(&mut comp, id(k)), root(&mut comp, id(c)));
                    if rk != rc {
                        comp[rk.max(rc) as usize] = rk.min(rc);
                    }
                    stack.push(c);
                }
            }
        }
    }
    let mut by_comp: HashMap<u32, Vec<G>> = HashMap::new();
    for &h in &hyps {
        let r = root(&mut comp, id(node(h)));
        by_comp.entry(r).or_default().push(h);
    }

    let check = StepCheck::Each {
        conflicts,
        lanes: false,
    };
    let mut seen = vec![false; nodes];
    for (i, v) in viol {
        if !alive[i] {
            continue;
        }
        if v == G0 {
            log.settled += 1;
            continue;
        }
        // The components the cone of the violation touches.
        let mut roots: Vec<u32> = Vec::new();
        let mut stack = vec![node(v)];
        let mut visited = Vec::new();
        while let Some(k) = stack.pop() {
            if seen[k] {
                continue;
            }
            seen[k] = true;
            visited.push(k);
            if in_hyp[k] {
                let r = root(&mut comp, id(k));
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
            if let GNode::And(a, b) = g.nodes[k] {
                stack.push(node(a));
                stack.push(node(b));
            }
        }
        for k in visited {
            seen[k] = false;
        }
        let mut s = BatSolver::new();
        let mut t = Tseitin::new();
        for r in &roots {
            for &h in by_comp.get(r).map_or(&[][..], Vec::as_slice) {
                let sh = t.lit(&g.nodes, &mut s, h);
                s.add_clause(&[sh]);
            }
        }
        let sv = t.lit(&g.nodes, &mut s, v);
        let res = run.solve_within(&mut s, &[sv], check);
        log.calls += 1;
        log.assumed += 1;
        log.conflicts += s.stats().conflicts;
        match res? {
            SatResult::Unsat(_) => {}
            SatResult::Sat(model) => {
                log.sat += 1;
                alive[i] = false;
                out.drops.by_model += 1;
                log.dropped += 1;
                if lanes.on {
                    let state: Vec<bool> = latch_g.iter().map(|&l| t.value(&model, l)).collect();
                    let ins: Vec<bool> = input_g.iter().map(|&l| t.value(&model, l)).collect();
                    let d = super::lanes_drop(lanes.aig, lanes.items, alive, &state, &ins, round);
                    out.drops.by_lanes += d;
                    log.dropped += d;
                }
            }
            SatResult::Exhausted => {
                log.exhausted += 1;
                log.dropped += 1;
                alive[i] = false;
            }
        }
    }
    Ok(())
}
