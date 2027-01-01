//! The cone of influence of a set of properties.

use crate::codes::FCT0010;
use crate::{Init, NodeKind, Ts};
use sc_api::diag::Diagnostic;
use std::collections::HashSet;

/// The properties whose cone is wanted: indices into the safety and justice properties.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Roots {
    /// Safety properties.
    pub safety: Vec<u32>,
    /// Justice properties. They bring the fairness literals with them.
    pub justice: Vec<u32>,
}

/// The nodes that a set of properties depends on, through the next-state literals of registers
/// as well. The assumptions are always roots, so the registers they read are in the cone; so
/// are the fairness literals when a justice property is.
///
/// The lists are sorted by node. The dense local index of an item is its position in its list
/// (`local_input`, `local_reg`, `local_and`) or, over all three, in `nodes`. No array is as
/// long as the design: the cost is the cone, with a hash set for the visited nodes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Cone {
    inputs: Vec<u32>,
    regs: Vec<u32>,
    ands: Vec<u32>,
    nodes: Vec<u32>,
    examined: usize,
}

impl Cone {
    /// The cone of `roots` and of the assumptions.
    ///
    /// # Errors
    ///
    /// `FCT0010` when a property of `roots` does not exist.
    pub fn of(ts: &Ts, roots: &Roots) -> Result<Cone, Diagnostic> {
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack: Vec<u32> = Vec::new();
        let push = |stack: &mut Vec<u32>, lit: crate::Lit| stack.push(lit.node());
        for &k in &roots.safety {
            let l = ts
                .safety
                .get(k as usize)
                .ok_or_else(|| Diagnostic::new(FCT0010, format!("no safety property {k}")))?;
            push(&mut stack, *l);
        }
        for &k in &roots.justice {
            if k >= ts.num_justice() {
                return Err(Diagnostic::new(FCT0010, format!("no justice property {k}")));
            }
            for &l in ts.justice(k) {
                push(&mut stack, l);
            }
        }
        if !roots.justice.is_empty() {
            for &l in &ts.fairness {
                push(&mut stack, l);
            }
        }
        for &l in &ts.assumptions {
            push(&mut stack, l);
        }
        let mut cone = Cone::default();
        while let Some(n) = stack.pop() {
            if n == 0 || !seen.insert(n) {
                continue;
            }
            cone.examined += 1;
            match ts.kind(n) {
                Some(NodeKind::Input(_)) => cone.inputs.push(n),
                Some(NodeKind::Reg(r)) => {
                    cone.regs.push(n);
                    push(&mut stack, ts.reg_next[r as usize]);
                    if let Init::Lit(l) = ts.reg_init[r as usize] {
                        push(&mut stack, l);
                    }
                }
                Some(NodeKind::And) => {
                    cone.ands.push(n);
                    if let Some(f) = ts.and_fanins(n) {
                        push(&mut stack, f[0]);
                        push(&mut stack, f[1]);
                    }
                }
                Some(NodeKind::Const) | None => {}
            }
        }
        cone.inputs.sort_unstable();
        cone.regs.sort_unstable();
        cone.ands.sort_unstable();
        cone.nodes = cone
            .inputs
            .iter()
            .chain(&cone.regs)
            .chain(&cone.ands)
            .copied()
            .collect();
        cone.nodes.sort_unstable();
        Ok(cone)
    }

    /// The input nodes of the cone, sorted.
    #[must_use]
    pub fn inputs(&self) -> &[u32] {
        &self.inputs
    }

    /// The register nodes of the cone, sorted.
    #[must_use]
    pub fn regs(&self) -> &[u32] {
        &self.regs
    }

    /// The AND nodes of the cone, sorted: a topological order.
    #[must_use]
    pub fn ands(&self) -> &[u32] {
        &self.ands
    }

    /// The input, register and AND nodes of the cone, sorted (no constant).
    #[must_use]
    pub fn nodes(&self) -> &[u32] {
        &self.nodes
    }

    /// The position of `node` among `nodes`.
    #[must_use]
    pub fn local(&self, node: u32) -> Option<u32> {
        position(&self.nodes, node)
    }

    /// The position of input node `node` among `inputs`.
    #[must_use]
    pub fn local_input(&self, node: u32) -> Option<u32> {
        position(&self.inputs, node)
    }

    /// The position of register node `node` among `regs`.
    #[must_use]
    pub fn local_reg(&self, node: u32) -> Option<u32> {
        position(&self.regs, node)
    }

    /// The position of AND node `node` among `ands`.
    #[must_use]
    pub fn local_and(&self, node: u32) -> Option<u32> {
        position(&self.ands, node)
    }

    /// How many nodes the search looked at: the size of the cone, whatever the design.
    #[must_use]
    pub fn examined(&self) -> usize {
        self.examined
    }
}

fn position(sorted: &[u32], node: u32) -> Option<u32> {
    sorted.binary_search(&node).ok().map(|p| p as u32)
}
