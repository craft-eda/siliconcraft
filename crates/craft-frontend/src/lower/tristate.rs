//! Tri-state drivers.
//!
//! A continuous assignment (or a net declaration assignment) whose right side is a conditional
//! with one arm a constant of z bits only is a tri-state driver: `assign y = en ? d : 'z;` is
//! `word.tristate(en, d)` driving `y`, and `en ? 'z : d` is the same with the enable inverted.
//! The enable is the truth value of the condition. A z constant anywhere else stays `RTL0201`.
//!
//! Several drivers of the same bits of a `wire` or `tri` net are merged (IEEE 1800-2023 6.6.1,
//! Table 6-2). [`crate::tri_merge`] has the merge and the enable port of an instance output; this
//! module takes the enable and the data of a driver out of the value that the lowering made
//! ([`split`]) and removes the ops that the merge replaces ([`remove_merged`]). The data of a
//! driver may not read a net that can be z (`RTL0249`, `RTL0261` for an instance output). The
//! drivers are collected in `driver`.
//!
//! An instance output can be one of the drivers: `split` reads its enable from the port
//! `<port>#en` of the callee. An output that has no single enable (a `concat` of tri-state parts,
//! a port of several leaves) stays `RTL0246`. The data of an instance output reads only the
//! connections of the input ports that the callee records for it (`Drivers::data_inputs`).
use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_word::{OpId, OpKind, OpSpec, ValueId};

use super::expr::support::{emit_op, expr_kids, expr_node, extract_value, taken_arm, truth_value};
use super::expr::{ty_info, z_const};
use super::{Cx, location};
use crate::codes::RTL0252;
use crate::exchange::model::{ConvKind, Expr, Span};
use crate::tri_merge;

type R<T> = Result<T, Diagnostic>;

/// The parts of a tri-state driver: `cond ? data : 'z`, or `cond ? 'z : data` when `inverted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Driver {
    /// The condition, an expression.
    pub cond: u32,
    /// The driven value, an expression.
    pub data: u32,
    /// Whether the z arm is the true arm.
    pub inverted: bool,
    /// Where the driver is.
    pub span: Span,
    /// The width of the value when the condition is a constant that takes the z arm: the driver
    /// is idle, `data` is not read or lowered (IEEE 1800-2023 11.4.11) and its data is 0.
    pub idle: Option<u32>,
}

/// The tri-state driver that expression `rhs` is, looking through conversions that keep the
/// width; `None` for any other form.
///
/// # Errors
/// The errors of reading a constant.
pub(super) fn pattern(cx: &Cx<'_>, rhs: u32) -> R<Option<Driver>> {
    let mut cur = rhs;
    loop {
        let e = super::expr::support::expr_node(cx, cur)?;
        match e {
            Expr::Conv {
                kind: ConvKind::Keep,
                a,
                ..
            } => cur = *a,
            Expr::Cond { c, a, b, span, ty } => {
                let (cond, span) = (*c, *span);
                let (z_arm, data, inverted) = if z_const(cx, *b)? {
                    (*b, *a, false)
                } else if z_const(cx, *a)? {
                    (*a, *b, true)
                } else {
                    return Ok(None);
                };
                let idle = if taken_arm(cx, cond, *a, *b) == Some(z_arm) {
                    Some(ty_info(cx, *ty, &span)?.width)
                } else {
                    None
                };
                return Ok(Some(Driver {
                    cond,
                    data,
                    inverted,
                    span,
                    idle,
                }));
            }
            _ => return Ok(None),
        }
    }
}

/// The value of a tri-state driver from the lowered condition and data.
///
/// # Errors
/// The errors of the ops.
pub(super) fn drive(cx: &mut Cx<'_>, d: &Driver, cond: ValueId, data: ValueId) -> R<ValueId> {
    let t = truth_value(cx, cond, &d.span)?;
    let en = if d.inverted {
        emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[t],
            },
            &d.span,
        )?
    } else {
        t
    };
    emit_op(cx, OpSpec::Tristate { en, data }, &d.span)
}

/// The enable and the data of bits `[low, low + width)` of the value of a tri-state driver
/// (`drive`, or an `extract` of it), with the ops that the merge replaces: the `extract` if there is
/// one, and the `tristate` op.
///
/// # Errors
/// `RTL0252` when the value is not made by a `tristate` op.
pub(super) fn split(
    cx: &mut Cx<'_>,
    value: ValueId,
    (low, width): (u32, u32),
    en_port: Option<u32>,
    span: &Span,
) -> R<(tri_merge::Driver, Vec<OpId>)> {
    let mut op = cx.ir.value_op(value);
    let mut whole = value;
    let mut at = low;
    let mut ops = Vec::new();
    if cx.ir.op_kind(op) == OpKind::Extract {
        at += cx.ir.op_attr(op)[0];
        ops.push(op);
        whole = cx.ir.op_args(op)[0];
        op = cx.ir.value_op(whole);
    }
    let args = cx.ir.op_args(op);
    match (cx.ir.op_kind(op), args.as_slice()) {
        (OpKind::Tristate, [en, data]) => {
            let (en, data) = (*en, *data);
            ops.push(op);
            let data = extract_value(cx, data, at, width, span)?;
            Ok((tri_merge::Driver { en, data }, ops))
        }
        (OpKind::Inst, _) => match en_port {
            Some(j) => {
                let en = ValueId::new(cx.ir.op_results(op).start + j);
                let data = extract_value(cx, whole, at, width, span)?;
                Ok((tri_merge::Driver { en, data }, ops))
            }
            None => Err(
                Diagnostic::new(RTL0252, "an instance output does not export its enable")
                    .at(location(cx.ex, span)),
            ),
        },
        _ => Err(Diagnostic::new(
            RTL0252,
            "a tri-state driver does not give a tri-state value",
        )),
    }
}

/// The variables that expression `root` reads, ascending.
///
/// # Errors
/// `RTL0252` when an expression is not in the module.
pub(super) fn reads(cx: &Cx<'_>, root: u32) -> R<Vec<u32>> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let e = expr_node(cx, i)?;
        if let Expr::Ref { var, .. } = e {
            out.insert(*var);
        }
        stack.extend(expr_kids(cx, e));
    }
    Ok(out.into_iter().collect())
}

/// Removes the ops `ops` that nothing reads: the `tristate` ops and the extracts that `split`
/// returned. A `tristate` op that another target still reads stays.
///
/// # Errors
/// The errors of the kill.
pub(super) fn remove_merged(cx: &mut Cx<'_>, ops: &[OpId]) -> R<()> {
    let mod_ops = cx.ir.ops_of(cx.m);
    let mut users = super::proc::Users::new(cx, &mod_ops);
    // An extract is made after the `tristate` op that it cuts, so the later ops go first.
    let mut cand: Vec<OpId> = ops.to_vec();
    cand.sort_unstable_by_key(|o| std::cmp::Reverse(o.raw()));
    cand.dedup();
    let mut dead: Vec<OpId> = Vec::new();
    for o in cand {
        if cx.ir.op_results(o).all(|v| users.count(v) == 0) {
            for a in cx.ir.op_args(o) {
                users.dec(a.raw());
            }
            dead.push(o);
        }
    }
    if !dead.is_empty() {
        cx.ir.kill_ops(&dead)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
