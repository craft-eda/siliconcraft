//! The clause encoding of the cones of two circuits in one solver: one variable per node, AND
//! as 3 clauses and XOR as 4 (Tseitin, 1968). Cones are encoded when first asked for, so a
//! check pays only for the logic it looks at.
//!
//! A node of the second circuit can be replaced by a literal of the first (its inputs by
//! their pair, its gates once they are proved equal), so its cone is the cone of that
//! literal. A node of the first circuit can be replaced by an earlier literal of the first
//! that it is proved equal to, and a node of the second circuit by an earlier literal of the
//! second that has its structure (`crate::hash`). [`Encoder::forget`] drops the variables
//! after a restart of the solver; the replacements stay.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::sync::Arc;

use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_sat::SatSolver;

use crate::index::LocalIndex;

/// One of the two circuits of a comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    /// The first circuit.
    A,
    /// The second circuit.
    B,
}

/// A literal of one of the two circuits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SideLit {
    /// The circuit.
    pub side: Side,
    /// The literal in it.
    pub lit: Lit,
}

impl SideLit {
    /// The literal complemented when `c` is set.
    #[must_use]
    pub fn complement(self, c: bool) -> SideLit {
        SideLit {
            side: self.side,
            lit: if c { self.lit.not() } else { self.lit },
        }
    }

    /// The literal without its complement.
    #[must_use]
    pub fn positive(self) -> SideLit {
        SideLit {
            side: self.side,
            lit: Lit::new(self.lit.node(), false),
        }
    }
}

/// The encoding of two circuits in one solver.
///
/// Every table is indexed by the local index of the module of its side ([`LocalIndex`]),
/// so it is sized by the two modules and not by the designs.
#[derive(Clone, Debug)]
pub struct Encoder {
    ix_a: Arc<LocalIndex>,
    ix_b: Arc<LocalIndex>,
    var_a: Vec<Option<sc_sat::Lit>>,
    var_b: Vec<Option<sc_sat::Lit>>,
    used_a: Vec<u32>,
    used_b: Vec<u32>,
    /// Per node of the second circuit (by local number): the literal of the first circuit it is equal to.
    subst: Vec<Option<Lit>>,
    /// Per node of the first circuit (by local number): an earlier literal of the first circuit it is proved
    /// equal to, which is not replaced itself.
    subst_a: Vec<Option<Lit>>,
    /// Per node of the second circuit (by local number): an earlier literal of the second
    /// circuit it is equal to by its structure.
    subst_b: Vec<Option<Lit>>,
    /// Per node of the second circuit (by local number): whether it was merged by structural
    /// hashing, not by a proof of its own function.
    hashed_b: Vec<bool>,
    konst: Option<sc_sat::Lit>,
    /// Per node of each circuit (by local number): the walk of [`Encoder::cone_vars`] that
    /// last reached it.
    seen_a: Vec<u32>,
    seen_b: Vec<u32>,
    walk: u32,
    /// Per gate of each circuit (by local number): the local numbers of its fanins, made when a
    /// walk first reaches the node ([`UNSET`] before, [`SOURCE`] for a node that is no gate).
    fan_a: Vec<[u32; 2]>,
    fan_b: Vec<[u32; 2]>,
    /// Scratch stacks reused across [`Encoder::cone_vars`] and [`Encoder::lit`] walks.
    walk_stack: Vec<u32>,
    enc_stack: Vec<(Side, NodeId)>,
}

/// A local number as a `u32`. [`Encoder::new`] refuses a module whose numbers do not fit in 31
/// bits (a stack entry holds one more bit), so this cannot fail for a number of that module.
fn local_u32(k: usize) -> u32 {
    match u32::try_from(k) {
        Ok(v) if v < 1 << 31 => v,
        _ => unreachable!("a local number is below 2^31 (checked by Encoder::new)"),
    }
}

/// A fanin entry that is not made yet.
const UNSET: u32 = u32::MAX;

/// A fanin entry of a node that is no gate.
const SOURCE: u32 = u32::MAX - 1;

impl Encoder {
    /// An encoder for the modules of the local indices `a` and `b` that has encoded
    /// nothing. Every node it is asked about must be in the index of its side.
    ///
    /// # Panics
    /// Panics when a module has 2^31 nodes or more, which the walks of the cones could not
    /// number.
    #[must_use]
    pub fn new(a: Arc<LocalIndex>, b: Arc<LocalIndex>) -> Encoder {
        let (na, nb) = (a.len(), b.len());
        assert!(
            na.max(nb) < 1 << 31,
            "a module of {} nodes is too large for one check",
            na.max(nb)
        );
        Encoder {
            ix_a: a,
            ix_b: b,
            var_a: vec![None; na],
            var_b: vec![None; nb],
            used_a: Vec::new(),
            used_b: Vec::new(),
            subst: vec![None; nb],
            subst_a: vec![None; na],
            subst_b: vec![None; nb],
            hashed_b: vec![false; nb],
            konst: None,
            seen_a: vec![0; na],
            seen_b: vec![0; nb],
            walk: 0,
            fan_a: vec![[UNSET; 2]; na],
            fan_b: vec![[UNSET; 2]; nb],
            walk_stack: Vec::new(),
            enc_stack: Vec::new(),
        }
    }

    /// The local index of the module of `side`.
    #[must_use]
    pub fn local_index(&self, side: Side) -> &LocalIndex {
        match side {
            Side::A => &self.ix_a,
            Side::B => &self.ix_b,
        }
    }

    /// The local number of node `n` of `side`.
    ///
    /// # Panics
    /// Panics when `n` is not in the module of `side`.
    fn at(&self, side: Side, n: NodeId) -> usize {
        match self.local_index(side).get(n) {
            Some(k) => k,
            None => panic!("{n} is not in the module of side {side:?}"),
        }
    }

    /// Makes node `b` of the second circuit equal to `a` of the first. Call it for an input
    /// before its node is encoded; for a gate, after the solver proved the two equal.
    pub fn replace(&mut self, b: NodeId, a: Lit) {
        let k = self.at(Side::B, b);
        self.subst[k] = Some(a);
    }

    /// Makes node `a` of the first circuit equal to `to`, an earlier literal of the first
    /// circuit that is not replaced itself, after the solver proved the two equal. Cones
    /// encoded later read `to` in place of `a`.
    pub fn replace_a(&mut self, a: NodeId, to: Lit) {
        debug_assert!(self.subst_a[self.at(Side::A, to.node())].is_none());
        let k = self.at(Side::A, a);
        self.subst_a[k] = Some(to);
    }

    /// The literal that node `a` of the first circuit stands for: the literal it is replaced
    /// by, or the node itself.
    #[must_use]
    pub fn canon(&self, a: NodeId) -> Lit {
        self.subst_a[self.at(Side::A, a)].unwrap_or(Lit::new(a, false))
    }

    /// Makes node `b` of the second circuit equal to `to`, an earlier literal of the second
    /// circuit that is not replaced itself, that has the structure of `b`. Cones encoded
    /// later read `to` in place of `b`, and `b` follows any replacement of `to`.
    pub fn replace_b(&mut self, b: NodeId, to: Lit) {
        let k = self.at(Side::B, b);
        self.subst_b[k] = Some(to);
    }

    /// Records that gate `b` of the second circuit was merged by structural hashing.
    pub fn mark_hashed(&mut self, b: NodeId) {
        let k = self.at(Side::B, b);
        self.hashed_b[k] = true;
    }

    /// Whether gate `b` of the second circuit was merged by structural hashing.
    #[must_use]
    pub fn hashed(&self, b: NodeId) -> bool {
        self.hashed_b[self.at(Side::B, b)]
    }

    /// The literal that `l` of `side` stands for: through its replacements, to a node that is
    /// not replaced. The constant of either side is the constant of the first.
    #[must_use]
    pub fn canon_of(&self, side: Side, l: Lit) -> SideLit {
        let (mut side, mut n, mut c) = (side, l.node(), l.is_compl());
        loop {
            if n.raw() == 0 {
                return SideLit {
                    side: Side::A,
                    lit: Lit::new(n, c),
                };
            }
            let k = self.at(side, n);
            let next = match side {
                Side::A => self.subst_a[k].map(|r| (Side::A, r)),
                Side::B => self.subst[k]
                    .map(|r| (Side::A, r))
                    .or(self.subst_b[k].map(|r| (Side::B, r))),
            };
            let Some((s, r)) = next else {
                return SideLit {
                    side,
                    lit: Lit::new(n, c),
                };
            };
            side = s;
            n = r.node();
            c ^= r.is_compl();
        }
    }

    /// Whether node `b` of the second circuit stands for a literal of the first.
    #[must_use]
    pub fn replaced(&self, b: NodeId) -> bool {
        self.replacement(b).is_some()
    }

    /// The literal of the first circuit that node `b` of the second circuit stands for,
    /// through its replacements.
    #[must_use]
    pub fn replacement(&self, b: NodeId) -> Option<Lit> {
        let c = self.canon_of(Side::B, Lit::new(b, false));
        (c.side == Side::A).then_some(c.lit)
    }

    /// Whether node `n` of `side` is replaced by another literal.
    #[must_use]
    pub fn is_replaced(&self, side: Side, n: NodeId) -> bool {
        let k = self.at(side, n);
        match side {
            Side::A => self.subst_a[k].is_some(),
            Side::B => self.subst[k].is_some() || self.subst_b[k].is_some(),
        }
    }

    /// Drops every variable, for a solver that was reset. The replacements stay.
    pub fn forget(&mut self) {
        for k in self.used_a.drain(..) {
            self.var_a[k as usize] = None;
        }
        for k in self.used_b.drain(..) {
            self.var_b[k as usize] = None;
        }
        self.konst = None;
    }

    /// [`Encoder::canon_of`] for the node of local number `k` of `side`, read and given by local
    /// number: the side and local number of the node it stands for. The constant of either side
    /// is the constant of the first.
    fn canon_k(&self, side: Side, k: usize) -> (Side, usize) {
        let (mut side, mut k) = (side, k);
        loop {
            if self.local_index(side).node(k).raw() == 0 {
                return (Side::A, 0);
            }
            let next = match side {
                Side::A => self.subst_a[k].map(|r| (Side::A, r)),
                Side::B => self.subst[k]
                    .map(|r| (Side::A, r))
                    .or(self.subst_b[k].map(|r| (Side::B, r))),
            };
            let Some((s, r)) = next else {
                return (side, k);
            };
            side = s;
            k = self.at(s, r.node());
        }
    }

    /// The solver variables of the cones of `roots`, read through the replacements, each node
    /// once: the variables that a query about the roots may decide on. Every node of the cones
    /// must be encoded ([`Encoder::lit`] for each root first). The constant is in it when a
    /// cone reaches it.
    ///
    /// The walk works on local numbers; the fanins of a node are looked up once, the first
    /// time a walk reaches it, and read from a table after that.
    ///
    /// # Panics
    /// Panics when a node is not in the module of its side.
    pub fn cone_vars(
        &mut self,
        irs: (&BitIr, &BitIr),
        roots: [(Side, Lit); 2],
        out: &mut Vec<sc_sat::Var>,
    ) {
        self.cone_walk(irs, roots, out, None);
    }

    /// As [`Encoder::cone_vars`], and appends to `leaves_a` the local number on `Side::A` of each
    /// reached source leaf (excluding node 0). Because every paired input on `Side::B` is replaced
    /// onto `Side::A`, this covers all paired inputs read by either cone.
    pub(crate) fn cone_vars_with_leaves(
        &mut self,
        irs: (&BitIr, &BitIr),
        roots: [(Side, Lit); 2],
        out: &mut Vec<sc_sat::Var>,
        leaves_a: &mut Vec<u32>,
    ) {
        self.cone_walk(irs, roots, out, Some(leaves_a));
    }

    fn cone_walk(
        &mut self,
        (ira, irb): (&BitIr, &BitIr),
        roots: [(Side, Lit); 2],
        out: &mut Vec<sc_sat::Var>,
        mut leaves_a: Option<&mut Vec<u32>>,
    ) {
        // A walk is told from the walks before it by its number, so the marks are never cleared.
        self.walk = self.walk.wrapping_add(1);
        if self.walk == 0 {
            self.seen_a.fill(0);
            self.seen_b.fill(0);
            self.walk = 1;
        }
        // A stack entry is a local number times two, plus one for the second circuit.
        let enter = |s: Side, k: usize| local_u32(k) << 1 | u32::from(s == Side::B);
        self.walk_stack.clear();
        for &(s, l) in &roots {
            let k = self.at(s, l.node());
            self.walk_stack.push(enter(s, k));
        }
        while let Some(e) = self.walk_stack.pop() {
            let side = if e & 1 == 1 { Side::B } else { Side::A };
            let (sd, k) = self.canon_k(side, (e >> 1) as usize);
            let seen = if sd == Side::A {
                &mut self.seen_a
            } else {
                &mut self.seen_b
            };
            if seen[k] == self.walk {
                continue;
            }
            seen[k] = self.walk;
            let var = if sd == Side::A {
                self.var_a[k]
            } else {
                self.var_b[k]
            };
            if let Some(v) = var {
                out.push(v.var());
            }
            let fan = if sd == Side::A {
                &mut self.fan_a
            } else {
                &mut self.fan_b
            };
            if fan[k][0] == UNSET {
                let ix = if sd == Side::A {
                    &self.ix_a
                } else {
                    &self.ix_b
                };
                let ir = if sd == Side::A { ira } else { irb };
                let n = ix.node(k);
                fan[k] = if n.raw() != 0 && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
                {
                    let [f0, f1] = ir.fanins(n);
                    let at = |f: Lit| match ix.get(f.node()) {
                        Some(i) => local_u32(i),
                        None => panic!("{} is not in the module of side {sd:?}", f.node()),
                    };
                    [at(f0), at(f1)]
                } else {
                    [SOURCE; 2]
                };
            }
            let [f0, f1] = fan[k];
            if f0 == SOURCE {
                if sd == Side::A
                    && k != 0
                    && let Some(leaves) = leaves_a.as_deref_mut()
                {
                    leaves.push(local_u32(k));
                }
            } else {
                self.walk_stack.push(enter(sd, f0 as usize));
                self.walk_stack.push(enter(sd, f1 as usize));
            }
        }
    }

    /// The solver variable of local number `k` on `Side::A`, if encoded.
    #[must_use]
    pub(crate) fn var_local_a(&self, k: usize) -> Option<sc_sat::Lit> {
        self.var_a[k]
    }

    /// The solver literal representing constant 0, if encoded.
    #[must_use]
    pub(crate) fn konst(&self) -> Option<sc_sat::Lit> {
        self.konst
    }

    /// The solver variable of node `n` of `side`, if it is encoded.
    ///
    /// # Panics
    /// Panics when `n` is not in the module of `side`.
    #[must_use]
    pub fn var(&self, side: Side, n: NodeId) -> Option<sc_sat::Lit> {
        let k = self.at(side, n);
        match side {
            Side::A => self.var_a[k],
            Side::B => self.var_b[k],
        }
    }

    fn set(&mut self, side: Side, n: NodeId, v: sc_sat::Lit) {
        let k = self.at(side, n);
        let k32 = u32::try_from(k).unwrap_or(u32::MAX);
        match side {
            Side::A => {
                self.var_a[k] = Some(v);
                self.used_a.push(k32);
            }
            Side::B => {
                self.var_b[k] = Some(v);
                self.used_b.push(k32);
            }
        }
    }

    /// Points node `n` of the second circuit at the solver literal `v`, for a node that was
    /// just proved equal to `v`: later cones read `v` instead of the node's own variable.
    /// The node must be encoded, so [`Encoder::forget`] already drops it.
    pub fn alias(&mut self, n: NodeId, v: sc_sat::Lit) {
        let k = self.at(Side::B, n);
        debug_assert!(self.var_b[k].is_some(), "alias of a node not encoded");
        self.var_b[k] = Some(v);
    }

    /// Points node `a` of the first circuit at the solver literal `v`, for a node that was
    /// just proved equal to `v` and replaced ([`Encoder::replace_a`]).
    pub fn alias_a(&mut self, a: NodeId, v: sc_sat::Lit) {
        let k = self.at(Side::A, a);
        debug_assert!(self.var_a[k].is_some(), "alias of a node not encoded");
        self.var_a[k] = Some(v);
    }

    /// The solver literal of `l` of `side`, encoding its cone first. The constant node is a
    /// variable that a unit clause fixes to 0, shared by both circuits. Any node that is not
    /// an AND or XOR is a source and is free unless replaced.
    pub fn lit(
        &mut self,
        s: &mut dyn SatSolver,
        (ira, irb): (&BitIr, &BitIr),
        side: Side,
        l: Lit,
    ) -> sc_sat::Lit {
        let mut stack = std::mem::take(&mut self.enc_stack);
        stack.clear();
        stack.push((side, l.node()));
        while let Some(&(sd, n)) = stack.last() {
            if self.var(sd, n).is_some() {
                stack.pop();
                continue;
            }
            if n.raw() == 0 {
                let k = if let Some(k) = self.konst {
                    k
                } else {
                    let k = sc_sat::Lit::pos(s.new_var());
                    s.add_clause(&[!k]);
                    self.konst = Some(k);
                    k
                };
                self.set(sd, n, k);
                stack.pop();
                continue;
            }
            let r = match sd {
                Side::B => {
                    let k = self.at(Side::B, n);
                    self.subst[k]
                        .map(|r| (Side::A, r))
                        .or(self.subst_b[k].map(|r| (Side::B, r)))
                }
                Side::A => self.subst_a[self.at(Side::A, n)].map(|r| (Side::A, r)),
            };
            if let Some((rs, r)) = r {
                if let Some(v) = self.var(rs, r.node()) {
                    self.set(sd, n, if r.is_compl() { !v } else { v });
                    stack.pop();
                } else {
                    stack.push((rs, r.node()));
                }
                continue;
            }
            let ir = if sd == Side::A { ira } else { irb };
            let kind = ir.node_kind(n);
            if matches!(kind, NodeKind::And | NodeKind::Xor) {
                let fanins = ir.fanins(n);
                let before = stack.len();
                for f in fanins {
                    if self.var(sd, f.node()).is_none() {
                        stack.push((sd, f.node()));
                    }
                }
                if stack.len() > before {
                    continue;
                }
                let a = self.edge(sd, fanins[0]);
                let b = self.edge(sd, fanins[1]);
                let o = sc_sat::Lit::pos(s.new_var());
                if kind == NodeKind::And {
                    s.add_clause(&[!o, a]);
                    s.add_clause(&[!o, b]);
                    s.add_clause(&[o, !a, !b]);
                } else {
                    s.add_clause(&[!o, a, b]);
                    s.add_clause(&[!o, !a, !b]);
                    s.add_clause(&[o, !a, b]);
                    s.add_clause(&[o, a, !b]);
                }
                self.set(sd, n, o);
            } else {
                let o = sc_sat::Lit::pos(s.new_var());
                self.set(sd, n, o);
            }
            stack.pop();
        }
        self.enc_stack = stack;
        self.edge(side, l)
    }

    /// The solver literal of an edge whose node is encoded.
    fn edge(&self, side: Side, l: Lit) -> sc_sat::Lit {
        let Some(v) = self.var(side, l.node()) else {
            unreachable!("the fanins of an encoded node are encoded")
        };
        if l.is_compl() { !v } else { v }
    }
}
