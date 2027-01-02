//! One carry chain for signed and unsigned order.
//!
//! Flipping the sign bit maps signed order to unsigned order (Warren, Hacker's Delight): for width `N`,
//! `a <s b` iff `(a xor 2^(N-1)) <u (b xor 2^(N-1))`, which is `ult(a, b) xor a[N-1] xor b[N-1]`.
//! A module that holds `ult(a, b)` and a signed compare of the same operands (`slt`, `sle`,
//! `sgt`, `sge` in any operand order) therefore needs one chain: the signed compare becomes two
//! xors of the sign bits (a constant operand gives a known sign bit, so one of them is a `not` or
//! nothing) and, for `sle` and `sge`, a `not`. It fires only where the `ult` is in the module
//! already, so it adds no comparator, and only for widths of two or more (at width 1 the sign bit
//! is the whole value and nothing is saved).
//!
//! Marks. The two compares merge only with equal datapath region tags (none, in practice: the
//! lowering opens a record of its own for each compare). The `ult` stays and keeps its tag, so
//! the shared chain is one op for the stage `lower` and gets one record, which both readers use.
//! Nothing else is touched, and no member of a loop can come of it: the new ops read the
//! operands and the result of the `ult`, which already reads the operands.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_word::{OpId, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr};

use craft_kernel::try_map_costed;

use super::ShareFault;
use super::graph::ModGraph;

/// A signed compare to rewrite on the `ult` of the same operands.
pub(super) struct Rewrite {
    /// The signed compare.
    op: OpId,
    /// The result of the `ult` it shares.
    ult: ValueId,
    /// The operands of the `ult`.
    x: ValueId,
    y: ValueId,
    /// True when the compare is the complement of `ult(x, y)` (`sle`, `sge`).
    negate: bool,
    /// The sign bits of the operands that are constants.
    signs: [Option<bool>; 2],
}

/// The rewrites of one module.
fn plan(ir: &WordIr, g: &ModGraph, fault: Option<ShareFault>) -> Vec<Rewrite> {
    let mut ults: BTreeMap<(ValueId, ValueId), (OpId, Option<u32>)> = BTreeMap::new();
    for (i, op) in g.ops.iter().enumerate() {
        if g.kinds[i] == OpKind::Icmp && ir.icmp_pred(*op) == Some(Pred::Ult) {
            let key = (g.args[i][0], g.args[i][1]);
            let tag = ir.op_dp_region(*op).map(craft_core::id::DpRegionId::raw);
            ults.entry(key).or_insert((*op, tag));
        }
    }
    let mut out = Vec::new();
    if ults.is_empty() {
        return out;
    }
    for (i, op) in g.ops.iter().enumerate() {
        if g.kinds[i] != OpKind::Icmp {
            continue;
        }
        let (a, b) = (g.args[i][0], g.args[i][1]);
        let (x, y, negate) = match ir.icmp_pred(*op) {
            Some(Pred::Slt) => (a, b, false),
            Some(Pred::Sgt) => (b, a, false),
            Some(Pred::Sle) => (b, a, true),
            Some(Pred::Sge) => (a, b, true),
            _ => continue,
        };
        if ir.value_width(a) < 2 {
            continue;
        }
        let Some((uop, tag)) = ults.get(&(x, y)) else {
            continue;
        };
        if fault != Some(ShareFault::SignedIgnoresTag)
            && *tag != ir.op_dp_region(*op).map(craft_core::id::DpRegionId::raw)
        {
            continue;
        }
        let both_const = [x, y].iter().all(|v| {
            g.node_of(*v)
                .is_some_and(|n| g.kinds[n as usize] == OpKind::Const)
        });
        if both_const {
            continue;
        }
        out.push(Rewrite {
            op: *op,
            ult: ValueId::new(ir.op_results(*uop).start),
            x,
            y,
            negate,
            signs: [const_sign(ir, g, x), const_sign(ir, g, y)],
        });
    }
    out
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The sign bit of `v` when it is a constant.
fn const_sign(ir: &WordIr, g: &ModGraph, v: ValueId) -> Option<bool> {
    let n = g.node_of(v)?;
    (g.kinds[n as usize] == OpKind::Const)
        .then(|| ir.const_bits(g.ops[n as usize]).bit(ir.value_width(v) - 1))
}

/// Applies the rewrites of module `m`. Returns the number of compares replaced.
fn apply(
    ir: &mut WordIr,
    m: WModuleId,
    plan: &[Rewrite],
    fault: Option<ShareFault>,
) -> Result<u32, Diagnostic> {
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut chains: BTreeMap<(ValueId, ValueId), ValueId> = BTreeMap::new();
    let mut dead: Vec<OpId> = Vec::new();
    for r in plan {
        let [cx, cy] = r.signs;
        let key = (r.x, r.y);
        let chain = if let Some(v) = chains.get(&key) {
            *v
        } else {
            let w = ir.value_width(r.x);
            let mut terms = vec![r.ult];
            let mut flip = false;
            for (v, c) in [(r.x, cx), (r.y, cy)] {
                if fault == Some(ShareFault::SignedDropsSign) && v == r.y && v != r.x {
                    continue;
                }
                if let Some(bit) = c {
                    flip ^= bit;
                    continue;
                }
                let s = ir.add_op(
                    m,
                    OpSpec::Extract {
                        a: v,
                        low: w - 1,
                        width: 1,
                    },
                    None,
                    None,
                )?;
                terms.push(result(ir, s));
            }
            let x = ir.add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Xor,
                    args: &terms,
                },
                None,
                None,
            )?;
            let mut v = result(ir, x);
            if flip {
                let n = ir.add_op(
                    m,
                    OpSpec::Nary {
                        kind: OpKind::Not,
                        args: &[v],
                    },
                    None,
                    None,
                )?;
                v = result(ir, n);
            }
            chains.insert(key, v);
            v
        };
        let v = if r.negate && fault != Some(ShareFault::SignedNoNegate) {
            let n = ir.add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[chain],
                },
                None,
                None,
            )?;
            result(ir, n)
        } else {
            chain
        };
        map.insert(result(ir, r.op), v);
        dead.push(r.op);
    }
    ir.replace_uses_map(&map)?;
    ir.kill_ops(&dead)?;
    Ok(u32::try_from(dead.len()).unwrap_or(u32::MAX))
}

/// Shares one carry chain between the signed and unsigned compares of every module. Returns the
/// new Word IR and the number of signed compares replaced.
///
/// Parallel per module (costed by its op count) for the plans; the edits are applied one module
/// after the other in module order (serial, edit-sized), and a module that got edits is put in
/// order again. Memory is one graph per thread.
pub(super) fn share_signed(
    word: &WordIr,
    fault: Option<ShareFault>,
) -> Result<(WordIr, u32), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let plans = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| Ok(plan(word, &ModGraph::load(word, *m), fault)),
    )?;
    let mut ir = word.clone();
    let mut n = 0;
    let mut grown = Vec::new();
    for (m, p) in modules.iter().zip(&plans) {
        if p.is_empty() {
            continue;
        }
        n += apply(&mut ir, *m, p, fault)?;
        grown.push(*m);
    }
    let orders = try_map_costed(
        &grown,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| Ok(ir.topological_order(*m)),
    )?;
    for (m, order) in grown.iter().zip(&orders) {
        ir.reorder_module(*m, order)?;
    }
    Ok((ir, n))
}
