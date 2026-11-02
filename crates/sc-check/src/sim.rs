//! Bit-parallel simulation of a cut: 64 patterns per word.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};

use crate::codes::{CHK0102, CHK0103, CHK0105, CHK0106};
use crate::cut::Cut;
use crate::index::LocalIndex;
use crate::patterns::Patterns;

const ABSENT: u32 = u32::MAX;

/// The value of every live node of a module under a set of patterns.
///
/// The rows are held by the local index of the module ([`LocalIndex`]), so the memory
/// follows the module and not the design; a node is still asked for by its ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    words: u32,
    /// The nodes simulated: node 0 and the live nodes of the module.
    index: Arc<LocalIndex>,
    /// Row `k` (local number `k`) is `data[k * words..(k + 1) * words]`.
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
        let k = self.index.get(n)?;
        let w = self.words as usize;
        self.data.get(k * w..(k + 1) * w)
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

/// The live nodes of the module of the local index `ix` in an order where every fanin comes
/// before its node. The marks are sized by the module.
///
/// # Errors
/// `CHK0102` for a loop, `CHK0105` for a fanin that is deleted, `CHK0106` for a fanin in
/// another module.
pub(crate) fn topo_in(ir: &BitIr, ix: &LocalIndex) -> Result<Vec<NodeId>, Diagnostic> {
    // 0 unseen, 1 on the stack, 2 done; by local number.
    let mut state = vec![0u8; ix.len()];
    let mut order = Vec::with_capacity(ix.len().saturating_sub(1));
    for k in 1..ix.len() {
        if state[k] != 0 {
            continue;
        }
        let mut stack = vec![(ix.node(k), k, 0usize)];
        state[k] = 1;
        while let Some(&(n, kn, next)) = stack.last() {
            let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            if gate && next < 2 {
                let child = ir.fanins(n)[next].node();
                if let Some(top) = stack.last_mut() {
                    top.2 += 1;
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
                let Some(kc) = ix.get(child) else {
                    return Err(Diagnostic::new(
                        CHK0106,
                        format!("{n} uses {child}, which is in another module"),
                    ));
                };
                match state[kc] {
                    0 => {
                        state[kc] = 1;
                        stack.push((child, kc, 0));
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
                state[kn] = 2;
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
/// literal is outside the circuit or in another module; `CHK0105` when a cut literal or a
/// gate uses a deleted node; `CHK0102` for a combinational loop; `CHK0106` for a gate that
/// reads a node of another module.
pub fn simulate(
    ir: &BitIr,
    m: BModuleId,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Values, Diagnostic> {
    let ix = Arc::new(LocalIndex::new(ir, m));
    let order = check_cut(ir, &ix, cut, pats)?;
    simulate_in(ir, &ix, &order, cut, pats)
}

/// The checks of [`simulate`] on the cut and the patterns, then the topological order of the
/// module of `ix`.
///
/// # Errors
/// As [`simulate`].
pub(crate) fn check_cut(
    ir: &BitIr,
    ix: &LocalIndex,
    cut: &Cut,
    pats: &Patterns,
) -> Result<Vec<NodeId>, Diagnostic> {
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
        if ix.get(l.node()).is_none() {
            return Err(Diagnostic::new(
                CHK0103,
                format!("a {what} uses {}, which is in another module", l.node()),
            ));
        }
    }
    let mut seen = vec![false; ix.len()];
    for (_, l) in &cut.inputs {
        if let Some(k) = ix.get(l.node()) {
            if seen[k] {
                return Err(Diagnostic::new(
                    CHK0103,
                    format!("{} is listed twice in the cut inputs", l.node()),
                ));
            }
            seen[k] = true;
        }
    }
    topo_in(ir, ix)
}

/// [`simulate`] after [`check_cut`] accepted `cut` and `pats` and gave `order`, over the
/// local index `ix` of the module.
///
/// # Errors
/// `CHK0103` for a source node that is not a cut input.
pub(crate) fn simulate_in(
    ir: &BitIr,
    ix: &Arc<LocalIndex>,
    order: &[NodeId],
    cut: &Cut,
    pats: &Patterns,
) -> Result<Values, Diagnostic> {
    let mut input_of = vec![ABSENT; ix.len()];
    for (i, (_, l)) in cut.inputs.iter().enumerate() {
        if let Some(k) = ix.get(l.node()) {
            input_of[k] = u32::try_from(i).unwrap_or(ABSENT);
        }
    }
    let words = pats.words();
    let w = words as usize;
    let size = ix.len().checked_mul(w).ok_or_else(|| {
        Diagnostic::new(CHK0103, "the simulation has more values than it can index")
    })?;
    // Row 0 is node 0, the constant: all zeros.
    let mut data: Vec<u64> = vec![0; size];
    for &n in order {
        let Some(k) = ix.get(n) else { continue };
        match ir.node_kind(n) {
            NodeKind::And | NodeKind::Xor => {
                let is_and = ir.node_kind(n) == NodeKind::And;
                let [a, b] = ir.fanins(n);
                // `topo_in` checked that every fanin is in the index.
                let (Some(ka), Some(kb)) = (ix.get(a.node()), ix.get(b.node())) else {
                    continue;
                };
                let fa = if a.is_compl() { u64::MAX } else { 0 };
                let fb = if b.is_compl() { u64::MAX } else { 0 };
                for j in 0..w {
                    let (x, y) = (data[ka * w + j] ^ fa, data[kb * w + j] ^ fb);
                    data[k * w + j] = if is_and { x & y } else { x ^ y };
                }
            }
            NodeKind::Const0 => {}
            _ => {
                let i = input_of[k];
                if i == ABSENT {
                    return Err(Diagnostic::new(
                        CHK0103,
                        format!("{n} is a source of the logic and is not a cut input"),
                    ));
                }
                let flip = cut.inputs[i as usize].1.is_compl();
                for (j, &v) in pats.row(i).iter().take(w).enumerate() {
                    data[k * w + j] = if flip { !v } else { v };
                }
            }
        }
    }
    Ok(Values {
        words,
        index: Arc::clone(ix),
        data,
    })
}
