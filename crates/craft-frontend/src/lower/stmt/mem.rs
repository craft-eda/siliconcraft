//! The writes of a procedure to a memory (`lower::memory`): each is logged with the paths it is
//! on, and the procedure makes one write port for each at its end.
//!
//! Every form of write that `memory::plan` lets through is a write to one row: a constant part of
//! a constant row (`Fixed`, `Clipped`), a computed part of a constant row (`Dynamic`), or a
//! computed row with a constant or computed part (`Elem`).

use craft_word::{OpKind, OpSpec, ValueId};

use super::{Exec, R, offset_plus, window_plan};
use crate::exchange::model::Span;
use crate::lower::Cx;
use crate::lower::expr::support::{
    const_cone, const_value, emit_op, extract_value, fill, sx, value_width,
};
use crate::lower::expr::{BitSel, Extent, Level};
use crate::lower::lvalue::Target;
use crate::lower::memory::internal;
use crate::lower::state::{Cond, PortWrite};

/// The row of `ew` bits that has `parts` (lowest first) at bit `within` and 0 above and below.
fn placed(cx: &mut Cx<'_>, ew: u32, within: u32, parts: &[ValueId], span: &Span) -> R<ValueId> {
    let width: u32 = parts.iter().map(|p| value_width(cx, *p)).sum();
    let mut list: Vec<ValueId> = Vec::new();
    // `concat` takes the most significant operand first.
    if within + width < ew {
        list.push(fill(cx, ew - within - width, false, span)?);
    }
    list.extend(parts.iter().rev().copied());
    if within > 0 {
        list.push(fill(cx, within, false, span)?);
    }
    match list.as_slice() {
        [one] => Ok(*one),
        _ => emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &list,
            },
            span,
        ),
    }
}

impl Exec<'_> {
    /// A write to a memory: the write of `part` to the bits the target names becomes a logged
    /// write of one row, with a mask when it is not the whole row.
    pub(super) fn write_memory(
        &mut self,
        cx: &mut Cx<'_>,
        t: Target,
        part: ValueId,
        nonblocking: bool,
        span: &Span,
    ) -> R<()> {
        let var = t.var();
        self.check_writable(cx, var, span)?;
        let Some(mem) = cx.mems.get(var).filter(|_| nonblocking) else {
            return Err(internal(cx, var, span));
        };
        let (ew, rows) = (mem.geom.ew, mem.rows);
        match t {
            Target::Fixed { lo, width, .. } => self.fixed_write(cx, (var, lo, width), part, span),
            Target::Clipped {
                lo,
                width,
                skip,
                unpacked,
                ..
            } => {
                // Only the bits of the select that are inside the element are written.
                self.partial_writes.push((var, *span, unpacked));
                let sub = extract_value(cx, part, skip, width, span)?;
                self.fixed_write(cx, (var, lo, width), sub, span)
            }
            Target::Dynamic {
                offset,
                width,
                lo,
                hi,
                extents,
                ..
            } => {
                // A computed part of the row that the constant part of the address names.
                let row = lo / ew;
                if row >= rows || (hi - 1) / ew != row {
                    return Err(internal(cx, var, span));
                }
                let addr = const_value(cx, 32, u128::from(row), span)?;
                let rel = offset_plus(cx, offset, -i128::from(row) * i128::from(ew), span)?;
                let at = lo - row * ew;
                self.window_write(
                    cx,
                    (var, addr),
                    (ew, at, hi - lo),
                    (rel, width, &extents),
                    part,
                    span,
                )
            }
            Target::Elem {
                lo,
                width,
                skip,
                levels,
                bit,
                ..
            } => {
                let part = if skip > 0 || value_width(cx, part) != width {
                    self.partial_writes.push((var, *span, true));
                    extract_value(cx, part, skip, width, span)?
                } else {
                    part
                };
                self.elem_write(cx, (var, lo, width), (&levels, bit.as_ref()), part, span)
            }
            // `write_target` keeps a write outside the variable out of here.
            Target::Outside { .. } => Err(internal(cx, var, span)),
        }
    }

    /// The write of `part` to the constant bits `[lo, lo + width)` of the variable: one row.
    fn fixed_write(
        &mut self,
        cx: &mut Cx<'_>,
        (var, lo, width): (u32, u32, u32),
        part: ValueId,
        span: &Span,
    ) -> R<()> {
        let Some(mem) = cx.mems.get(var) else {
            return Err(internal(cx, var, span));
        };
        let (ew, rows) = (mem.geom.ew, mem.rows);
        let (row, within) = (lo / ew, lo % ew);
        if row >= rows || within + width > ew {
            return Err(internal(cx, var, span));
        }
        let addr = const_value(cx, 32, u128::from(row), span)?;
        self.log_part(cx, (var, addr), (ew, within), part, span)
    }

    /// The write of a row selected by `levels`, in the part of the row that `bit` or the
    /// offset `lo` names.
    fn elem_write(
        &mut self,
        cx: &mut Cx<'_>,
        (var, lo, width): (u32, u32, u32),
        (levels, bit): (&[Level], Option<&BitSel>),
        part: ValueId,
        span: &Span,
    ) -> R<()> {
        let Some(mem) = cx.mems.get(var) else {
            return Err(internal(cx, var, span));
        };
        let (ew, rows) = (mem.geom.ew, mem.rows);
        let [level] = levels else {
            return Err(internal(cx, var, span));
        };
        if level.count != rows || level.stride != ew || level.at != 0 {
            return Err(internal(cx, var, span));
        }
        let within = lo;
        let addr = if let Some((pw, raw)) = const_cone(cx, level.pos) {
            let p = sx(raw, pw);
            if p < 0 || p >= i128::from(rows) {
                self.outside_writes.push((var, *span));
                return Ok(());
            }
            const_value(cx, 32, p.cast_unsigned(), span)?
        } else {
            level.pos
        };
        match bit {
            None => {
                if within + width > ew {
                    return Err(internal(cx, var, span));
                }
                self.log_part(cx, (var, addr), (ew, within), part, span)
            }
            // A select with a computed start inside the row.
            Some(b) => {
                let abs = offset_plus(cx, b.offset, i128::from(within), span)?;
                self.window_write(
                    cx,
                    (var, addr),
                    (ew, within, b.region),
                    (abs, width, &b.extents),
                    part,
                    span,
                )
            }
        }
    }

    /// The write of the `width` bits of `part` at the computed offset `offset` (from the start of
    /// the row) into the bits `[at, at + total)` of the row at `addr`: each bit of the window that
    /// the offset reaches is written, and the mask is the paths that reach it.
    fn window_write(
        &mut self,
        cx: &mut Cx<'_>,
        (var, addr): (u32, ValueId),
        (ew, at, total): (u32, u32, u32),
        (offset, width, extents): (ValueId, u32, &[Extent]),
        part: ValueId,
        span: &Span,
    ) -> R<()> {
        if at + total > ew {
            return Err(internal(cx, var, span));
        }
        let plan = window_plan(
            cx,
            var,
            (at, at + total),
            (offset, width, extents),
            part,
            span,
        )?;
        let (mut vals, mut hits) = (Vec::new(), Vec::new());
        for (v, h) in &plan {
            vals.push(*v);
            hits.push(match h {
                Cond::Always => const_value(cx, 1, 1, span)?,
                Cond::Never => const_value(cx, 1, 0, span)?,
                Cond::Val(x) => *x,
            });
        }
        let data = placed(cx, ew, at, &vals, span)?;
        let mask = placed(cx, ew, at, &hits, span)?;
        let en = self.st.pc.and(self.st.live, cx, span)?;
        self.st
            .ports
            .push(PortWrite::new(var, addr, en, data, Some(mask)));
        Ok(())
    }

    /// The write of `part` at bit `within` of the row at `addr`.
    fn log_part(
        &mut self,
        cx: &mut Cx<'_>,
        (var, addr): (u32, ValueId),
        (ew, within): (u32, u32),
        part: ValueId,
        span: &Span,
    ) -> R<()> {
        let width = value_width(cx, part);
        let (data, mask) = if within == 0 && width == ew {
            (part, None)
        } else {
            let data = placed(cx, ew, within, &[part], span)?;
            // The mask is one constant row where the row fits a constant.
            let mask = if ew <= 128 {
                let run = u128::MAX >> (128 - width);
                const_value(cx, ew, run << within, span)?
            } else {
                let one = fill(cx, width, true, span)?;
                placed(cx, ew, within, &[one], span)?
            };
            (data, Some(mask))
        };
        let en = self.st.pc.and(self.st.live, cx, span)?;
        self.st
            .ports
            .push(PortWrite::new(var, addr, en, data, mask));
        Ok(())
    }
}
