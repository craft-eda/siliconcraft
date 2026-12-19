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
//! free value in the two-state Word IR: one `undef` with an anchor, selected where an enabled
//! driver differs from the chain, and `refine_undef` gives it a value and a record. The chain is
//! not a `onehot_mux`: that op makes two or more enables a don't care, which would also free the
//! case of enabled drivers that agree, and Table 6-2 gives their common value. The data of a driver
//! may not read a net that can be z (`RTL0249`, `RTL0261` for an instance output): a z there is
//! no data. The drivers are collected in `driver`.
//!
//! An instance output can be one of the drivers. The enable of the driver is inside the callee,
//! so a callee that some module instantiates exports it as one more `output` port, `<port>#en`
//! (`EN_SUFFIX`), after its declared ports: the enable of the `tristate` that drives the output,
//! or the enable that an instance below gives for it. An `inst` op then has the enable as one
//! more result, and `split` reads the enable and the data of such an output like those of a
//! `tristate` op. An output that has no single enable (a `concat` of tri-state parts, a port of
//! several leaves) exports none and stays `RTL0246`. The declared ports and the operands of an
//! `inst` op do not change, so instance operand `i` is still input port `i`. The data of an
//! instance output reads only the connections of the input ports that the callee records for it
//! (`Drivers::data_inputs`).
use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, OpSpec, Pred, ValueId, WordIr};

use super::expr::support::{emit_op, expr_kids, expr_node, extract_value, taken_arm, truth_value};
use super::expr::{ty_info, z_const};
use super::{Cx, location};
use crate::codes::RTL0252;
use crate::exchange::model::{ConvKind, Expr, Span};

type R<T> = Result<T, Diagnostic>;

/// The end of the name of the output port that exports the enable of the tri-state output of
/// the same name. A module with a port of that name exports none for the port.
pub(super) const EN_SUFFIX: &str = "#en";

/// The enable of the tri-state value `v` of a module: the enable of its `tristate` op, or the
/// result of an `inst` op that is the enable port of the callee output that `v` is. `exports`
/// holds, per module (by raw id), the position of the enable port of each output of the module.
pub(super) fn enable_of(
    ir: &WordIr,
    v: ValueId,
    exports: &BTreeMap<u32, Vec<Option<u32>>>,
) -> Option<ValueId> {
    let op = ir.value_op(v);
    match ir.op_kind(op) {
        OpKind::Tristate => ir.op_args(op).first().copied(),
        OpKind::Inst => {
            let start = ir.op_results(op).start;
            let k = v.raw().checked_sub(start)? as usize;
            let en = (*exports.get(&ir.op_attr(op)[0])?.get(k)?)?;
            Some(ValueId::new(start + en))
        }
        _ => None,
    }
}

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
) -> R<((ValueId, ValueId), Vec<OpId>)> {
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
            Ok(((en, extract_value(cx, data, at, width, span)?), ops))
        }
        (OpKind::Inst, _) => match en_port {
            Some(j) => {
                let en = ValueId::new(cx.ir.op_results(op).start + j);
                Ok(((en, extract_value(cx, whole, at, width, span)?), ops))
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

/// The value of several tri-state drivers of the same bits: `tristate(or(en_i), mux(clash,
/// undef, mux(en_0, d_0, mux(en_1, d_1, ... d_n))))`, where `clash` is true when an enabled
/// driver carries data that differs from the chain (two enabled drivers with different data, x in
/// IEEE 1800-2023 Table 6-2). `parts` holds the enable and the data of each driver, in driver
/// order, and has at least two entries.
///
/// # Errors
/// The errors of the ops.
pub(super) fn merge(cx: &mut Cx<'_>, parts: &[(ValueId, ValueId)], span: &Span) -> R<ValueId> {
    let Some(((_, last), init)) = parts.split_last() else {
        return Err(Diagnostic::new(RTL0252, "a merge has no driver"));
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
    // The first driver never differs from the chain where it is enabled.
    let chain = data;
    let width = super::expr::support::value_width(cx, chain);
    let mut clashes = Vec::with_capacity(parts.len());
    for (en, d) in parts.iter().skip(1) {
        let differs = emit_op(
            cx,
            OpSpec::Icmp {
                pred: Pred::Ne,
                a: *d,
                b: chain,
            },
            span,
        )?;
        clashes.push(emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[*en, differs],
            },
            span,
        )?);
    }
    let clash = if let [one] = clashes.as_slice() {
        *one
    } else {
        emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Or,
                args: &clashes,
            },
            span,
        )?
    };
    let free = emit_op(cx, OpSpec::Undef { width }, span)?;
    let data = emit_op(
        cx,
        OpSpec::Mux {
            sel: clash,
            t: free,
            f: chain,
        },
        span,
    )?;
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
