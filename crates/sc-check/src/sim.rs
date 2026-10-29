//! Bit-parallel simulation of a cut: 64 patterns per word.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};

use crate::codes::{CHK0102, CHK0103, CHK0105};
use crate::cut::Cut;
use crate::patterns::Patterns;

const ABSENT: u32 = u32::MAX;

/// The value of every live node of a module under a set of patterns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    words: u32,
    /// Per node number: the row start in `data`, or `ABSENT`.
    slot: Vec<u32>,
    data: Vec<u64>,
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
        let s = *self.slot.get(n.raw() as usize)?;
        (s != ABSENT).then(|| &self.data[s as usize..s as usize + self.words as usize])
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

/// The live nodes of module `m` in an order where every fanin comes before its node.
///
/// # Errors
/// `CHK0102` for a loop, `CHK0105` for a fanin that is deleted.
pub(crate) fn topo(ir: &BitIr, m: BModuleId) -> Result<Vec<NodeId>, Diagnostic> {
    let nodes = ir.nodes_of(m);
    // 0 unseen, 1 on the stack, 2 done.
    let mut state = vec![0u8; ir.node_count() as usize];
    let mut order = Vec::with_capacity(nodes.len());
    for &root in &nodes {
        if state[root.raw() as usize] != 0 {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        state[root.raw() as usize] = 1;
        while let Some(&(n, next)) = stack.last() {
            let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            if gate && next < 2 {
                let child = ir.fanins(n)[next].node();
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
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
                match state[child.raw() as usize] {
                    0 => {
                        state[child.raw() as usize] = 1;
                        stack.push((child, 0));
                    }
                    1 => {
                        return Err(Diagnostic::new(
                            CHK0102,
                            format!("{child} is on a combinational loop"),
                        ));
                    }
                    _ => {}
                }
            } else {
                state[n.raw() as usize] = 2;
                order.push(n);
                stack.pop();
            }
        }
    }
    Ok(order)
}

/// Simulates the logic of module `m` between the points of `cut`. Row `i` of `pats` is the
/// value of input `i` of the cut. The node of an input literal that is complemented takes the
/// complement of the row.
///
/// # Errors
/// `CHK0103` when the patterns have a different number of rows than the cut has inputs, when
/// a source node of the module is missing from the cut inputs or listed twice, or when a cut
/// literal is outside the circuit; `CHK0105` when a cut literal or a gate uses a deleted
/// node; `CHK0102` for a combinational loop.
pub fn simulate(
    ir: &BitIr,
    m: BModuleId,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Values, Diagnostic> {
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
    }
    let mut input_of = vec![ABSENT; ir.node_count() as usize];
    for (i, (_, l)) in cut.inputs.iter().enumerate() {
        let slot = input_of.get_mut(l.node().raw() as usize).ok_or_else(|| {
            Diagnostic::new(CHK0103, format!("cut input {i} is outside the circuit"))
        })?;
        if *slot != ABSENT {
            return Err(Diagnostic::new(
                CHK0103,
                format!("{} is listed twice in the cut inputs", l.node()),
            ));
        }
        *slot = u32::try_from(i).unwrap_or(ABSENT);
    }
    let order = topo(ir, m)?;
    let words = pats.words();
    let w = words as usize;
    let mut slot = vec![ABSENT; ir.node_count() as usize];
    let mut data: Vec<u64> = vec![0; w];
    slot[0] = 0;
    for n in order {
        let start = data.len();
        slot[n.raw() as usize] = u32::try_from(start).map_err(|_| {
            Diagnostic::new(CHK0103, "the simulation has more values than it can index")
        })?;
        match ir.node_kind(n) {
            NodeKind::And | NodeKind::Xor => {
                let is_and = ir.node_kind(n) == NodeKind::And;
                let [a, b] = ir.fanins(n);
                for k in 0..w {
                    let get = |l: Lit| {
                        let v = data[slot[l.node().raw() as usize] as usize + k];
                        if l.is_compl() { !v } else { v }
                    };
                    let v = if is_and {
                        get(a) & get(b)
                    } else {
                        get(a) ^ get(b)
                    };
                    data.push(v);
                }
            }
            NodeKind::Const0 => data.extend(std::iter::repeat_n(0, w)),
            _ => {
                let i = input_of[n.raw() as usize];
                if i == ABSENT {
                    return Err(Diagnostic::new(
                        CHK0103,
                        format!("{n} is a source of the logic and is not a cut input"),
                    ));
                }
                let flip = cut.inputs[i as usize].1.is_compl();
                data.extend(pats.row(i).iter().map(|&v| if flip { !v } else { v }));
            }
        }
    }
    Ok(Values { words, slot, data })
}
