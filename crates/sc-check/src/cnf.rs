//! The clause encoding of cones: one variable per node, AND as 3 clauses and XOR as 4
//! (Tseitin, 1968). Cones are encoded when first asked for, so a check pays only for
//! the logic it looks at.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::collections::BTreeMap;

use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_sat::{SatSolver, Var};

/// The encoding of one circuit in a solver. Each circuit of a comparison has its own encoder;
/// they share a solver and the variables of the paired inputs, which [`Encoder::bind`] fixes.
#[derive(Clone, Debug, Default)]
pub struct Encoder {
    vars: BTreeMap<u32, sc_sat::Lit>,
}

impl Encoder {
    /// An encoder that has encoded nothing.
    #[must_use]
    pub fn new() -> Encoder {
        Encoder::default()
    }

    /// Makes `node` take the solver literal `l`. A source node that is not bound gets a new
    /// free variable when first used. Bind before the node is encoded.
    pub fn bind(&mut self, node: NodeId, l: sc_sat::Lit) {
        self.vars.insert(node.raw(), l);
    }

    /// The solver literal of `l`, encoding its cone first. The constant node is a variable
    /// that a unit clause fixes to 0. Any node that is not an AND or XOR is a source and is
    /// free unless bound.
    pub fn lit(&mut self, s: &mut dyn SatSolver, ir: &BitIr, l: Lit) -> sc_sat::Lit {
        let mut stack = vec![l.node()];
        while let Some(&n) = stack.last() {
            if self.vars.contains_key(&n.raw()) {
                stack.pop();
                continue;
            }
            let kind = if n.raw() == 0 {
                NodeKind::Const0
            } else {
                ir.node_kind(n)
            };
            if matches!(kind, NodeKind::And | NodeKind::Xor) {
                let fanins = ir.fanins(n);
                let pending: Vec<NodeId> = fanins
                    .iter()
                    .map(|f| f.node())
                    .filter(|c| !self.vars.contains_key(&c.raw()))
                    .collect();
                if !pending.is_empty() {
                    stack.extend(pending);
                    continue;
                }
                let a = self.edge(fanins[0]);
                let b = self.edge(fanins[1]);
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
                self.vars.insert(n.raw(), o);
            } else {
                let v: Var = s.new_var();
                let o = sc_sat::Lit::pos(v);
                if kind == NodeKind::Const0 {
                    s.add_clause(&[!o]);
                }
                self.vars.insert(n.raw(), o);
            }
            stack.pop();
        }
        self.edge(l)
    }

    /// The solver literal of an edge whose node is encoded.
    fn edge(&self, l: Lit) -> sc_sat::Lit {
        let v = self.vars[&l.node().raw()];
        if l.is_compl() { !v } else { v }
    }

    /// The solver literal of a node that is already encoded, with its polarity.
    #[must_use]
    pub fn known(&self, l: Lit) -> Option<sc_sat::Lit> {
        self.vars
            .get(&l.node().raw())
            .map(|&v| if l.is_compl() { !v } else { v })
    }
}
