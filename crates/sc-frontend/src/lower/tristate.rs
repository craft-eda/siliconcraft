//! Tri-state drivers.
//!
//! A continuous assignment (or a net declaration assignment) whose right side is a conditional
//! with one arm a constant of z bits only is a tri-state driver: `assign y = en ? d : 'z;` is
//! `word.tristate(en, d)` driving `y`, and `en ? 'z : d` is the same with the enable inverted.
//! The enable is the truth value of the condition. A z constant anywhere else stays `RTL0201`.
//! Two such drivers of the same bits are `RTL0214` (see `driver`).

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, OpSpec, ValueId};

use super::Cx;
use super::expr::support::{emit_op, truth_value};
use super::expr::z_const;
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

#[cfg(test)]
mod tests;
