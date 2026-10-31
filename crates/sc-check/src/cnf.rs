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

use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_sat::SatSolver;

/// One of the two circuits of a comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The first circuit.
    A,
    /// The second circuit.
    B,
}

/// The encoding of two circuits in one solver.
#[derive(Clone, Debug)]
pub struct Encoder {
    var_a: Vec<Option<sc_sat::Lit>>,
    var_b: Vec<Option<sc_sat::Lit>>,
    used_a: Vec<u32>,
    used_b: Vec<u32>,
    /// Per node of the second circuit: the literal of the first circuit it is equal to.
    subst: Vec<Option<Lit>>,
    /// Per node of the first circuit: an earlier literal of the first circuit it is proved
    /// equal to, which is not replaced itself.
    subst_a: Vec<Option<Lit>>,
    konst: Option<sc_sat::Lit>,
}

impl Encoder {
    /// An encoder for circuits of `nodes_a` and `nodes_b` node numbers that has encoded
    /// nothing.
    #[must_use]
    pub fn new(nodes_a: u32, nodes_b: u32) -> Encoder {
        Encoder {
            var_a: vec![None; nodes_a as usize],
            var_b: vec![None; nodes_b as usize],
            used_a: Vec::new(),
            used_b: Vec::new(),
            subst: vec![None; nodes_b as usize],
            subst_a: vec![None; nodes_a as usize],
            konst: None,
        }
    }

    /// Makes node `b` of the second circuit equal to `a` of the first. Call it for an input
    /// before its node is encoded; for a gate, after the solver proved the two equal.
    pub fn replace(&mut self, b: NodeId, a: Lit) {
        self.subst[b.raw() as usize] = Some(a);
    }

    /// Makes node `a` of the first circuit equal to `to`, an earlier literal of the first
    /// circuit that is not replaced itself, after the solver proved the two equal. Cones
    /// encoded later read `to` in place of `a`.
    pub fn replace_a(&mut self, a: NodeId, to: Lit) {
        debug_assert!(self.subst_a[to.node().raw() as usize].is_none());
        self.subst_a[a.raw() as usize] = Some(to);
    }

    /// The literal that node `a` of the first circuit stands for: the literal it is replaced
    /// by, or the node itself.
    #[must_use]
    pub fn canon(&self, a: NodeId) -> Lit {
        self.subst_a[a.raw() as usize].unwrap_or(Lit::new(a, false))
    }

    /// Whether node `b` of the second circuit is replaced by a literal of the first.
    #[must_use]
    pub fn replaced(&self, b: NodeId) -> bool {
        self.subst[b.raw() as usize].is_some()
    }

    /// The literal of the first circuit that node `b` of the second circuit is replaced by.
    #[must_use]
    pub fn replacement(&self, b: NodeId) -> Option<Lit> {
        self.subst[b.raw() as usize]
    }

    /// Drops every variable, for a solver that was reset. The replacements stay.
    pub fn forget(&mut self) {
        for n in self.used_a.drain(..) {
            self.var_a[n as usize] = None;
        }
        for n in self.used_b.drain(..) {
            self.var_b[n as usize] = None;
        }
        self.konst = None;
    }

    /// The solver variable of node `n` of `side`, if it is encoded.
    #[must_use]
    pub fn var(&self, side: Side, n: NodeId) -> Option<sc_sat::Lit> {
        match side {
            Side::A => self.var_a[n.raw() as usize],
            Side::B => self.var_b[n.raw() as usize],
        }
    }

    fn set(&mut self, side: Side, n: NodeId, v: sc_sat::Lit) {
        match side {
            Side::A => {
                self.var_a[n.raw() as usize] = Some(v);
                self.used_a.push(n.raw());
            }
            Side::B => {
                self.var_b[n.raw() as usize] = Some(v);
                self.used_b.push(n.raw());
            }
        }
    }

    /// Points node `n` of the second circuit at the solver literal `v`, for a node that was
    /// just proved equal to `v`: later cones read `v` instead of the node's own variable.
    /// The node must be encoded, so [`Encoder::forget`] already drops it.
    pub fn alias(&mut self, n: NodeId, v: sc_sat::Lit) {
        debug_assert!(
            self.var_b[n.raw() as usize].is_some(),
            "alias of a node not encoded"
        );
        self.var_b[n.raw() as usize] = Some(v);
    }

    /// Points node `a` of the first circuit at the solver literal `v`, for a node that was
    /// just proved equal to `v` and replaced ([`Encoder::replace_a`]).
    pub fn alias_a(&mut self, a: NodeId, v: sc_sat::Lit) {
        debug_assert!(
            self.var_a[a.raw() as usize].is_some(),
            "alias of a node not encoded"
        );
        self.var_a[a.raw() as usize] = Some(v);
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
                Side::B => self.subst[n.raw() as usize],
                Side::A => self.subst_a[n.raw() as usize],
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
