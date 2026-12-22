//! The clause encoding of a cone in one solver: one variable per node, AND as 3 clauses and XOR
//! as 4 (Tseitin, 1968; `sc_sat::gates`). The logic of a literal is encoded when it is first
//! asked for, so a proof pays only for the logic it looks at.
//!
//! A node can be replaced by an earlier literal that it is proved equal to, so its logic is the
//! logic of that literal. [`Encoder::forget`] drops the variables after a restart of the solver;
//! the replacements stay.

use sc_sat::SatSolver;
use sc_sat::gates::{add_and, add_xor};

use crate::cone::{Cone, Lit};

/// The encoding of a cone in one solver, and the replacements of its nodes.
///
/// Every table is indexed by node, so it is sized by the cone.
#[derive(Clone, Debug)]
pub(crate) struct Encoder {
    /// The first node of the second side.
    split: u32,
    var: Vec<Option<sc_sat::Lit>>,
    used: Vec<u32>,
    /// Per node: an earlier literal that it is equal to.
    subst: Vec<Option<Lit>>,
    /// Per node: whether it was merged by structural hashing, not by a proof of its own
    /// function.
    hashed: Vec<bool>,
    /// Per node: the walk of [`Encoder::cone_vars`] that last reached it.
    seen: Vec<u32>,
    walk: u32,
    /// Scratch stacks reused across [`Encoder::cone_vars`] and [`Encoder::lit`] walks.
    walk_stack: Vec<u32>,
    enc_stack: Vec<u32>,
}

impl Encoder {
    /// An encoder for `cone` that has encoded nothing.
    pub(crate) fn new(cone: &Cone) -> Encoder {
        let n = cone.len();
        Encoder {
            split: cone.split(),
            var: vec![None; n],
            used: Vec::new(),
            subst: vec![None; n],
            hashed: vec![false; n],
            seen: vec![0; n],
            walk: 0,
            walk_stack: Vec::new(),
            enc_stack: Vec::new(),
        }
    }

    /// Makes node `n` equal to `to`, an earlier literal, after a proof that the two are equal.
    /// Logic encoded later reads `to` in place of `n`, and `n` follows any replacement of `to`.
    pub(crate) fn replace(&mut self, n: u32, to: Lit) {
        debug_assert!(to.node() < n, "a node is replaced by an earlier one");
        self.subst[n as usize] = Some(to);
    }

    /// Records that gate `n` was merged by structural hashing.
    pub(crate) fn mark_hashed(&mut self, n: u32) {
        self.hashed[n as usize] = true;
    }

    /// Whether gate `n` was merged by structural hashing.
    pub(crate) fn hashed(&self, n: u32) -> bool {
        self.hashed[n as usize]
    }

    /// The literal that `l` stands for: through the replacements, to a node that is not replaced.
    pub(crate) fn canon(&self, l: Lit) -> Lit {
        let mut l = l;
        while let Some(r) = self.subst[l.node() as usize] {
            l = r.flip(l.is_compl());
        }
        l
    }

    /// [`Encoder::canon`] by one replacement only. Local matching and the hints read the first side
    /// through it: a gate hashed onto a node that the reduction replaces later stands for that
    /// node there and not for its partner, so a few matches are left to the solver.
    pub(crate) fn canon_once(&self, l: Lit) -> Lit {
        self.subst[l.node() as usize].map_or(l, |r| r.flip(l.is_compl()))
    }

    /// The literal of the first side (the constant and the leaves are of it) that node `n`
    /// stands for, if it is not a gate of the second side.
    pub(crate) fn in_first(&self, n: u32) -> Option<Lit> {
        let c = self.canon(Lit::new(n, false));
        (c.node() < self.split).then_some(c)
    }

    /// Whether node `n` is replaced by another literal.
    pub(crate) fn is_replaced(&self, n: u32) -> bool {
        self.subst[n as usize].is_some()
    }

    /// Drops every variable, for a solver that was reset. The replacements stay.
    pub(crate) fn forget(&mut self) {
        for k in self.used.drain(..) {
            self.var[k as usize] = None;
        }
    }

    /// The solver variables of the logic of `roots`, read through the replacements, each node
    /// once: the variables that a query about the roots may decide on; and the leaves that it
    /// reads. Every node of that logic must be encoded ([`Encoder::lit`] for each root first).
    /// The constant is in it when the logic reaches it.
    pub(crate) fn cone_vars(
        &mut self,
        cone: &Cone,
        roots: [Lit; 2],
        out: &mut Vec<sc_sat::Var>,
        leaves: &mut Vec<u32>,
    ) {
        // A walk is told from the walks before it by its number, so the marks are never cleared.
        self.walk = self.walk.wrapping_add(1);
        if self.walk == 0 {
            self.seen.fill(0);
            self.walk = 1;
        }
        self.walk_stack.clear();
        self.walk_stack.extend(roots.map(Lit::node));
        while let Some(e) = self.walk_stack.pop() {
            let n = self.canon(Lit::new(e, false)).node();
            if self.seen[n as usize] == self.walk {
                continue;
            }
            self.seen[n as usize] = self.walk;
            if let Some(v) = self.var[n as usize] {
                out.push(v.var());
            }
            if cone.is_gate(n) {
                self.walk_stack.extend(cone.fanins(n).map(Lit::node));
            } else if let Some(i) = cone.leaf_of(n) {
                leaves.push(i);
            }
        }
    }

    /// The solver literal of the constant 0, if it is encoded.
    pub(crate) fn konst(&self) -> Option<sc_sat::Lit> {
        self.var[0]
    }

    /// The solver literal of node `n`, if it is encoded.
    pub(crate) fn var(&self, n: u32) -> Option<sc_sat::Lit> {
        self.var[n as usize]
    }

    fn set(&mut self, n: u32, v: sc_sat::Lit) {
        self.var[n as usize] = Some(v);
        self.used.push(n);
    }

    /// Points node `n` at the solver literal `v`, for a node that was just proved equal to `v`:
    /// logic encoded later reads `v` instead of the node's own variable. The node must be
    /// encoded, so [`Encoder::forget`] already drops it.
    pub(crate) fn alias(&mut self, n: u32, v: sc_sat::Lit) {
        debug_assert!(
            self.var[n as usize].is_some(),
            "alias of a node not encoded"
        );
        self.var[n as usize] = Some(v);
    }

    /// The solver literal of `l`, encoding its logic first. The constant is a variable that a
    /// unit clause fixes to 0. A leaf is free.
    pub(crate) fn lit(&mut self, s: &mut dyn SatSolver, cone: &Cone, l: Lit) -> sc_sat::Lit {
        let mut stack = std::mem::take(&mut self.enc_stack);
        stack.clear();
        stack.push(l.node());
        while let Some(&n) = stack.last() {
            if self.var(n).is_some() {
                stack.pop();
                continue;
            }
            if let Some(r) = self.subst[n as usize] {
                if let Some(v) = self.var(r.node()) {
                    self.set(n, if r.is_compl() { !v } else { v });
                    stack.pop();
                } else {
                    stack.push(r.node());
                }
                continue;
            }
            if !cone.is_gate(n) {
                let v = sc_sat::Lit::pos(s.new_var());
                if n == 0 {
                    s.add_clause(&[!v]);
                }
                self.set(n, v);
                stack.pop();
                continue;
            }
            let fanins = cone.fanins(n);
            let before = stack.len();
            for f in fanins {
                if self.var(f.node()).is_none() {
                    stack.push(f.node());
                }
            }
            if stack.len() > before {
                continue;
            }
            let [a, b] = fanins.map(|f| self.edge(f));
            let o = sc_sat::Lit::pos(s.new_var());
            if cone.is_xor(n) {
                add_xor(s, o, a, b);
            } else {
                add_and(s, o, a, b);
            }
            self.set(n, o);
            stack.pop();
        }
        self.enc_stack = stack;
        self.edge(l)
    }

    /// The solver literal of an edge whose node is encoded.
    fn edge(&self, l: Lit) -> sc_sat::Lit {
        let Some(v) = self.var(l.node()) else {
            unreachable!("the fanins of an encoded node are encoded")
        };
        if l.is_compl() { !v } else { v }
    }
}
