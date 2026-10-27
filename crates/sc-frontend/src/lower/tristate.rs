//! Tri-state drivers.
//!
//! A continuous assignment (or a net declaration assignment) whose right side is a conditional
//! with one arm a constant of z bits only is a tri-state driver: `assign y = en ? d : 'z;` is
//! `word.tristate(en, d)` driving `y`, and `en ? 'z : d` is the same with the enable inverted.
//! The enable is the truth value of the condition. A z constant anywhere else stays `RTL0201`.
//!
//! Several drivers of the same bits of a `wire` or `tri` net are merged (IEEE 1800-2023 6.6.1,
//! Table 6-2): a driver that is off leaves the net to the others, one driver on gives its data,
//! two drivers on with the same data give that data, and two on with different data give x. The
//! result is one `word.tristate` whose enable is the `or` of the enables and whose data is a
//! priority `mux` chain in driver order (see `merge`): the data of the first enabled driver, and
//! a don't care when none is enabled. The x of two enabled drivers with different data is a
//! don't care in the two-state Word IR, so the priority is one choice of it. The chain is not a
//! `onehot_mux`: that op makes two or more enables a don't care, which would also free the case
//! of enabled drivers that agree, and Table 6-2 gives their common value. The data of a driver
//! may not read a net that can be z (`RTL0249`): a z there is no data. The drivers are collected
//! in `driver`.
use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, OpSpec, ValueId};

use super::Cx;
use super::expr::support::{emit_op, expr_kids, expr_node, slice_value, truth_value};
use super::expr::z_const;
use crate::codes::RANGE_SELECT;
use crate::exchange::model::{ConvKind, Expr, Span};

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
            Expr::Cond { c, a, b, span, .. } => {
                let (cond, span) = (*c, *span);
                return Ok(if z_const(cx, *b)? {
                    Some(Driver {
                        cond,
                        data: *a,
                        inverted: false,
                        span,
                    })
                } else if z_const(cx, *a)? {
                    Some(Driver {
                        cond,
                        data: *b,
                        inverted: true,
                        span,
                    })
                } else {
                    None
                });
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
/// (`drive`, or a `slice` of it), with the ops that the merge replaces: the `slice` if there is
/// one, and the `tristate` op.
///
/// # Errors
/// `RTL0116` when the value is not made by a `tristate` op.
pub(super) fn split(
    cx: &mut Cx<'_>,
    value: ValueId,
    low: u32,
    width: u32,
    span: &Span,
) -> R<((ValueId, ValueId), Vec<OpId>)> {
    let mut op = cx.ir.value_op(value);
    let mut at = low;
    let mut ops = Vec::new();
    if cx.ir.op_kind(op) == OpKind::Slice {
        at += cx.ir.op_attr(op)[0];
        ops.push(op);
        op = cx.ir.value_op(cx.ir.op_args(op)[0]);
    }
    let args = cx.ir.op_args(op);
    match (cx.ir.op_kind(op), args.as_slice()) {
        (OpKind::Tristate, [en, data]) => {
            let (en, data) = (*en, *data);
            ops.push(op);
            Ok(((en, slice_value(cx, data, at, width, span)?), ops))
        }
        _ => Err(Diagnostic::new(
            RANGE_SELECT,
            "a tri-state driver does not give a tri-state value",
        )),
    }
}

/// The variables that expression `root` reads, ascending.
///
/// # Errors
/// `RTL0104` when an expression is not in the module.
pub(super) fn reads(cx: &Cx<'_>, root: u32) -> R<Vec<u32>> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let e = expr_node(cx, i)?;
        if let Expr::Ref { var, .. } = e {
            out.insert(*var);
        }
        stack.extend(expr_kids(e));
    }
    Ok(out.into_iter().collect())
}

/// The value of several tri-state drivers of the same bits: `tristate(or(en_i), mux(en_0, d_0,
/// mux(en_1, d_1, ... d_n)))`. `parts` holds the enable and the data of each driver, in driver
/// order, and has at least two entries.
///
/// # Errors
/// The errors of the ops.
pub(super) fn merge(cx: &mut Cx<'_>, parts: &[(ValueId, ValueId)], span: &Span) -> R<ValueId> {
    let Some(((_, last), init)) = parts.split_last() else {
        return Err(Diagnostic::new(RANGE_SELECT, "a merge has no driver"));
    };
    let mut data = *last;
    for (en, d) in init.iter().rev() {
        data = emit_op(
            cx,
            OpSpec::Mux {
                sel: *en,
                t: *d,
                f: data,
            },
            span,
        )?;
    }
    let ens: Vec<ValueId> = parts.iter().map(|p| p.0).collect();
    let en = emit_op(
        cx,
        OpSpec::Nary {
            kind: OpKind::Or,
            args: &ens,
        },
        span,
    )?;
    emit_op(cx, OpSpec::Tristate { en, data }, span)
}

/// Removes the ops `ops` that nothing reads: the `tristate` ops and the slices that `split`
/// returned. A `tristate` op that another target still reads stays.
///
/// # Errors
/// The errors of the kill.
pub(super) fn remove_merged(cx: &mut Cx<'_>, ops: &[OpId]) -> R<()> {
    let mut users = vec![0u32; cx.ir.value_count() as usize];
    for o in cx.ir.ops_of(cx.m) {
        for a in cx.ir.op_args(o) {
            users[a.raw() as usize] += 1;
        }
    }
    // A slice is made after the `tristate` op that it cuts, so the later ops go first.
    let mut cand: Vec<OpId> = ops.to_vec();
    cand.sort_unstable_by_key(|o| std::cmp::Reverse(o.raw()));
    cand.dedup();
    let mut dead: Vec<OpId> = Vec::new();
    for o in cand {
        if cx.ir.op_results(o).all(|v| users[v as usize] == 0) {
            for a in cx.ir.op_args(o) {
                users[a.raw() as usize] -= 1;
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
