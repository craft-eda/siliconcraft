//! The clause encoding of the cones of two circuits in one solver: one variable per node, AND
//! as 3 clauses and XOR as 4 (Tseitin, 1968). Cones are encoded when first asked for, so a
//! check pays only for the logic it looks at.
//!
//! A node of the second circuit can be replaced by a literal of the first (its inputs by
//! their pair, its gates once they are proved equal), so its cone is the cone of that
//! literal. A node of the first circuit can be replaced by an earlier literal of the first
//! that it is proved equal to. [`Encoder::forget`] drops the variables after a restart of the
//! solver; the replacements stay.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::sync::Arc;

use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_sat::SatSolver;

use crate::index::LocalIndex;

/// One of the two circuits of a comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The first circuit.
    A,
    /// The second circuit.
    B,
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
    konst: Option<sc_sat::Lit>,
}

impl Encoder {
    /// An encoder for the modules of the local indices `a` and `b` that has encoded
    /// nothing. Every node it is asked about must be in the index of its side.
    #[must_use]
    pub fn new(a: Arc<LocalIndex>, b: Arc<LocalIndex>) -> Encoder {
        let (na, nb) = (a.len(), b.len());
        Encoder {
            ix_a: a,
            ix_b: b,
            var_a: vec![None; na],
            var_b: vec![None; nb],
            used_a: Vec::new(),
            used_b: Vec::new(),
            subst: vec![None; nb],
            subst_a: vec![None; na],
            konst: None,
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

    /// Whether node `b` of the second circuit is replaced by a literal of the first.
    #[must_use]
    pub fn replaced(&self, b: NodeId) -> bool {
        self.subst[self.at(Side::B, b)].is_some()
    }

    /// The literal of the first circuit that node `b` of the second circuit is replaced by.
    #[must_use]
    pub fn replacement(&self, b: NodeId) -> Option<Lit> {
        self.subst[self.at(Side::B, b)]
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
        let mut stack = vec![(side, l.node())];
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
                Side::B => self.subst[self.at(Side::B, n)],
                Side::A => self.subst_a[self.at(Side::A, n)],
            };
            if let Some(r) = r {
                if let Some(v) = self.var(Side::A, r.node()) {
                    self.set(sd, n, if r.is_compl() { !v } else { v });
                    stack.pop();
                } else {
                    stack.push((Side::A, r.node()));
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
