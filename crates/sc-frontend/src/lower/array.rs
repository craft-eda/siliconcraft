//! Unpacked arrays and structs.
//!
//! A variable of an unpacked type is stored as one packed leaf per element or field (see
//! `name`), the first leaf in the lowest bits, and an expression of such a type is the
//! `concat` of its leaves: a whole array is a flat value, and an element or a field is a
//! constant `slice` of it. This module holds what a computed index needs:
//!
//! - [`read_element`] reads `a[i]`. A constant index is a slice. A computed index is a tree of
//!   `mux` ops over the elements, balanced on the bits of the element position from the least
//!   significant, with the value of an invalid index (IEEE 1800-2023 7.4.5, Table 7-1) at the
//!   leaves that no element fills and where a compare finds the index outside the dimension:
//!   0 for a two-state element and `word.dontcare` for a four-state one, leaf by leaf for a
//!   struct, except a member with an initial assignment, which reads that value (Table 7-1,
//!   7.2.2).
//! - [`read_slice`] reads a slice `a[i:j]` with constant bounds: the elements are consecutive
//!   leaves, so a slice inside the dimension is one constant `slice` of the array, and an
//!   element of it outside the dimension reads the value of Table 7-1 (IEEE 1800-2023 7.4.5,
//!   page 156 and 157). 7.4.5 defines only an invalid index; a slice that sticks out is our
//!   reading, by analogy with 11.5.1 for packed vectors.
//! - [`position`] gives the element position that a write compares with each element number.
//! - [`warn_table`] warns for a constant table (an unpacked parameter) that a computed index
//!   reads and that is above `frontend.array_warn_bits` (`RTL0250`).
//! - [`check_sizes`] finds the variables whose storage is above the Word IR width (`RTL0222`)
//!   and warns for an array above `frontend.array_warn_bits` (`RTL0212`).
//!
//! The sizes come from the declared ranges in 64 bits, so nothing is allocated for an array
//! that is too large.

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, OpSpec, Pred, ValueId};

use super::expr::{
    and_all, concat, icmp, int_const, konst, mux, nary, resize_at, slice, width as value_width,
};
use super::name::Layouts;
use super::{Cx, location};
use crate::codes::{RTL0212, RTL0222, RTL0250};
use crate::exchange::model::{Exchange, FieldInit, Module, Span, Type};

type R<T> = Result<T, Diagnostic>;

/// The geometry of one unpacked dimension.
#[derive(Clone, Copy, Debug)]
pub(super) struct Geom {
    /// The element type.
    pub elem_ty: u32,
    /// The bits of one element.
    pub ew: u32,
    /// The declared left bound.
    pub left: i32,
    /// The declared right bound.
    pub right: i32,
}

impl Geom {
    /// The number of elements.
    pub(super) fn count(&self) -> u64 {
        (i64::from(self.left) - i64::from(self.right)).unsigned_abs() + 1
    }

    /// The position of the element with index `k` from the first leaf, or `None` when `k` is
    /// not in the dimension.
    pub(super) fn position_of(&self, k: i128) -> Option<u64> {
        let p = if self.left <= self.right {
            k - i128::from(self.left)
        } else {
            i128::from(self.left) - k
        };
        u64::try_from(p).ok().filter(|p| *p < self.count())
    }

    /// The lowest and highest index of the dimension.
    fn bounds(&self) -> (i128, i128) {
        (
            i128::from(self.left.min(self.right)),
            i128::from(self.left.max(self.right)),
        )
    }
}

/// The index of an element select.
#[derive(Clone, Copy, Debug)]
pub(super) enum Index {
    /// A constant; `None` when it has x bits.
    Const(Option<i128>),
    /// A computed value of the given signedness.
    Dyn(ValueId, bool),
}

/// A part of the value of an invalid index, from the lowest bits up.
enum Seg<'a> {
    /// Leaves of one kind with no initial assignment: the width and whether it is four-state.
    Run(u32, bool),
    /// The initial assignment of a struct member (IEEE 1800-2023 7.2.2) over `width` bits.
    Lit(&'a FieldInit, u32),
}

/// The parts of the value of an invalid index into an array of `ty` (Table 7-1), from the
/// lowest bits up. Adjacent leaves of one kind are one run. The storage of `ty` must have been
/// checked against the Word IR width: the walk is linear in the number of leaves, which is at
/// most the number of bits.
fn default_segments<'a>(ex: &'a Exchange, layouts: &Layouts, ty: u32) -> Vec<Seg<'a>> {
    enum Task<'a> {
        Ty(u32),
        Lit(&'a FieldInit, u32),
    }
    let mut out: Vec<Seg<'a>> = Vec::new();
    let mut stack = vec![Task::Ty(ty)];
    while let Some(t) = stack.pop() {
        match t {
            Task::Lit(init, width) => out.push(Seg::Lit(init, width)),
            Task::Ty(t) => match usize::try_from(t).ok().and_then(|i| ex.types.get(i)) {
                Some(Type::Bits {
                    width, four_state, ..
                }) => match out.last_mut() {
                    Some(Seg::Run(w, f)) if *f == *four_state => *w += *width,
                    _ => out.push(Seg::Run(*width, *four_state)),
                },
                Some(Type::Array { elem, left, right }) => {
                    let count = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
                    for _ in 0..count {
                        stack.push(Task::Ty(*elem));
                    }
                }
                Some(Type::Struct { fields }) => {
                    for f in fields.iter().rev() {
                        match &f.init {
                            Some(init) => {
                                let w = layouts
                                    .storage(f.ty)
                                    .and_then(|b| u32::try_from(b).ok())
                                    .unwrap_or(u32::MAX);
                                stack.push(Task::Lit(init, w));
                            }
                            None => stack.push(Task::Ty(f.ty)),
                        }
                    }
                }
                None => {}
            },
        }
    }
    out
}

/// The value of an invalid index for type `ty` (IEEE 1800-2023 7.4.5, Table 7-1): 0 for the
/// two-state leaves and `word.dontcare` for the four-state ones, except a struct member with
/// an initial assignment (7.2.2), which reads that value.
///
/// # Errors
/// The errors of the ops; `RTL0201` when an initial assignment has z bits.
pub(super) fn default_value(cx: &mut Cx<'_>, ty: u32, span: &Span) -> R<ValueId> {
    let segs = default_segments(cx.ex, cx.layouts, ty);
    let mut parts = Vec::with_capacity(segs.len());
    // The parts go from the lowest bits up; a `concat` lists the most significant first.
    for seg in segs.into_iter().rev() {
        parts.push(match seg {
            Seg::Run(w, true) => super::expr::emit(cx, OpSpec::DontCare { width: w }, span)?,
            Seg::Run(w, false) => int_const(cx, w, 0, span)?,
            Seg::Lit(init, w) => konst(cx, &init.value, &init.x, &init.z, w, span)?,
        });
    }
    concat(cx, &parts, span)
}

/// The slice of `n` elements of the array value `base` whose lowest index is `first` (IEEE
/// 1800-2023 7.4.5, page 156: a slice name of an unpacked array is an unpacked array). The
/// slice has the direction of the dimension, so its first leaf is the left bound `i` of
/// `a[i:j]`. `ty` is the type of the slice. An element of the slice that is outside the
/// dimension is an invalid index and reads the value that Table 7-1 gives for its type (page
/// 156 and 157). That the elements outside read it, and that a write skips them, is our reading
/// by analogy with 11.5.1 for packed vectors: 7.4.5 defines only an invalid index.
///
/// # Errors
/// The errors of the ops, `RTL0222` when the slice is wider than the value.
pub(super) fn read_slice(
    cx: &mut Cx<'_>,
    g: &Geom,
    (base, ty): (ValueId, u32),
    (first, n): (i128, u32),
    span: &Span,
) -> R<ValueId> {
    let count = i128::from(n);
    let last = first + count - 1;
    let (lo_b, hi_b) = g.bounds();
    // The leaves of the slice from the lowest bits: the lowest index first in an ascending
    // dimension, the highest first in a descending one. Those inside the dimension are the
    // leaves `j0..j1`.
    let asc = g.left <= g.right;
    let (j0, j1) = if asc {
        ((lo_b - first).max(0), (hi_b - first + 1).min(count))
    } else {
        ((last - hi_b).max(0), (last - lo_b + 1).min(count))
    };
    if j0 >= j1 {
        return default_value(cx, ty, span);
    }
    let first_in = if asc { first + j0 } else { last - j0 };
    let p = g.position_of(first_in).ok_or_else(|| too_big(cx, span))?;
    let ew = u64::from(g.ew);
    let low = u32::try_from(p * ew).map_err(|_| too_big(cx, span))?;
    let len = u32::try_from(u64::try_from(j1 - j0).map_err(|_| too_big(cx, span))? * ew)
        .map_err(|_| too_big(cx, span))?;
    if u64::from(low) + u64::from(len) > u64::from(value_width(cx, base)) {
        return Err(too_big(cx, span));
    }
    let inside = slice(cx, base, low, len, span)?;
    if j0 == 0 && j1 == count {
        return Ok(inside);
    }
    // The leaves outside the dimension read the default of an element, most significant
    // first in the `concat`.
    let mut parts = Vec::new();
    if j1 < count {
        let d = default_value(cx, g.elem_ty, span)?;
        parts.extend(std::iter::repeat_n(
            d,
            usize::try_from(count - j1).unwrap_or(0),
        ));
    }
    parts.push(inside);
    if j0 > 0 {
        let d = default_value(cx, g.elem_ty, span)?;
        parts.extend(std::iter::repeat_n(d, usize::try_from(j0).unwrap_or(0)));
    }
    concat(cx, &parts, span)
}

/// The element position of a computed index: `index - left` for an ascending dimension and
/// `left - index` for a descending one, as an exact signed value in `max(width, 32) + 2` bits.
/// A position outside `0..count` is an invalid index.
///
/// # Errors
/// The errors of the ops.
pub(super) fn position(cx: &mut Cx<'_>, g: &Geom, idx: (ValueId, bool), span: &Span) -> R<ValueId> {
    let w = value_width(cx, idx.0).max(32) + 2;
    let k = resize_at(cx, idx.0, w, idx.1, span)?;
    if g.left == 0 && g.left <= g.right {
        return Ok(k);
    }
    let left = int_const(cx, w, i128::from(g.left), span)?;
    if g.left <= g.right {
        nary(cx, OpKind::Sub, &[k, left], span)
    } else {
        nary(cx, OpKind::Sub, &[left, k], span)
    }
}

/// The condition that a computed index is in the dimension, or `None` when its type cannot hold
/// a value outside.
fn in_window(cx: &mut Cx<'_>, g: &Geom, idx: (ValueId, bool), span: &Span) -> R<Option<ValueId>> {
    let (v, signed) = idx;
    let ws = value_width(cx, v);
    let (lo_b, hi_b) = g.bounds();
    let (imin, imax) = if ws > 100 {
        (i128::MIN, i128::MAX)
    } else if signed {
        (-(1i128 << (ws - 1)), (1i128 << (ws - 1)) - 1)
    } else {
        (0, (1i128 << ws) - 1)
    };
    let (need_lo, need_hi) = (imin < lo_b, imax > hi_b);
    if !need_lo && !need_hi {
        return Ok(None);
    }
    // The bounds are 32-bit numbers, so 34 signed bits hold them and the extended index.
    let wc = (ws + 1).max(34);
    let x = resize_at(cx, v, wc, signed, span)?;
    let mut conds = Vec::new();
    if need_lo {
        let k = int_const(cx, wc, lo_b, span)?;
        conds.push(icmp(cx, Pred::Sge, x, k, span)?);
    }
    if need_hi {
        let k = int_const(cx, wc, hi_b, span)?;
        conds.push(icmp(cx, Pred::Sle, x, k, span)?);
    }
    Ok(Some(and_all(cx, &conds, span)?))
}

/// Whether the decoded read of `n` elements of `w` bits has fewer AND nodes than the tree of
/// `mux` ops, counting a `mux` as three ANDs. The tree costs `3 (n - 1)` per bit. The decoded
/// form costs `n` ANDs of the hits with the elements and `n - 1` ORs per bit, `2n - 1`, and the
/// decode of the position, `n (l - 1)` ANDs at most (`l` the bits of the position), once for
/// all `w` bits. So it is smaller when `w (n - 2) > n (l - 1)`. Readers of the same array
/// with the same index share the decode in the Bit IR, which only makes it smaller.
fn decoded_is_smaller(n: u64, w: u32) -> bool {
    let l = u64::from(level_count(n));
    n >= 4 && u64::from(w) * (n - 2) > n * (l - 1)
}

/// The number of bits that a position needs: the width of `count - 1`, at least 0.
fn level_count(count: u64) -> u32 {
    64 - count.saturating_sub(1).leading_zeros()
}

/// The element selected by `idx` of the array value `base`.
///
/// # Errors
/// The errors of the ops.
#[allow(
    clippy::many_single_char_names,
    reason = "the index is v, the count n and the position p, as in the rules above"
)]
pub(super) fn read_element(
    cx: &mut Cx<'_>,
    g: &Geom,
    base: ValueId,
    idx: Index,
    span: &Span,
) -> R<ValueId> {
    let ew = g.ew;
    let (v, signed) = match idx {
        Index::Const(None) => return default_value(cx, g.elem_ty, span),
        Index::Const(Some(k)) => {
            return match g.position_of(k) {
                None => default_value(cx, g.elem_ty, span),
                Some(p) => {
                    let low = u32::try_from(p * u64::from(ew)).map_err(|_| too_big(cx, span))?;
                    slice(cx, base, low, ew, span)
                }
            };
        }
        Index::Dyn(v, s) => (v, s),
    };
    let n = g.count();
    // The elements are slices of `base`, so their number is bounded by its width.
    if n.saturating_mul(u64::from(ew)) != u64::from(value_width(cx, base)) {
        return Err(too_big(cx, span));
    }
    let levels = level_count(n);
    let mut dflt: Option<ValueId> = None;
    // The elements, in position order.
    let mut layer: Vec<ValueId> = Vec::new();
    for p in 0..n {
        let low = u32::try_from(p * u64::from(ew)).map_err(|_| too_big(cx, span))?;
        layer.push(slice(cx, base, low, ew, span)?);
    }
    if levels > 0 {
        // The low bits of the position are exact inside the dimension, whatever the index
        // is outside it: the arithmetic is modular.
        let wp = levels;
        let k = resize_at(cx, v, wp, signed, span)?;
        let pos = if g.left == 0 && g.left <= g.right {
            k
        } else {
            let left = int_const(cx, wp, i128::from(g.left), span)?;
            if g.left <= g.right {
                nary(cx, OpKind::Sub, &[k, left], span)?
            } else {
                nary(cx, OpKind::Sub, &[left, k], span)?
            }
        };
        if decoded_is_smaller(n, ew) && n == 1u64 << levels {
            // The decoded form: one compare of the position per element, shared by every bit
            // and every reader, and an AND-OR of the elements with those hits.
            let mut terms = Vec::with_capacity(layer.len());
            for (p, e) in (0..n).zip(layer.iter()) {
                let k = int_const(cx, wp, i128::from(p), span)?;
                let hit = icmp(cx, Pred::Eq, pos, k, span)?;
                let mask = resize_at(cx, hit, ew, true, span)?;
                terms.push(nary(cx, OpKind::And, &[mask, *e], span)?);
            }
            layer = vec![nary(cx, OpKind::Or, &terms, span)?];
        }
        for j in 0..levels {
            if layer.len() == 1 {
                break;
            }
            let sel = slice(cx, pos, j, 1, span)?;
            let mut next = Vec::with_capacity(layer.len().div_ceil(2));
            let mut it = layer.chunks(2);
            for pair in it.by_ref() {
                next.push(match pair {
                    [lo, hi] => mux(cx, sel, *hi, *lo, span)?,
                    [lo] => {
                        // An element beyond the last is an invalid index.
                        let d = if let Some(d) = dflt {
                            d
                        } else {
                            let d = default_value(cx, g.elem_ty, span)?;
                            dflt = Some(d);
                            d
                        };
                        mux(cx, sel, d, *lo, span)?
                    }
                    _ => return Err(too_big(cx, span)),
                });
            }
            layer = next;
        }
    }
    let tree = layer.first().copied().ok_or_else(|| too_big(cx, span))?;
    match in_window(cx, g, (v, signed), span)? {
        None => Ok(tree),
        Some(inwin) => {
            let d = if let Some(d) = dflt {
                d
            } else {
                default_value(cx, g.elem_ty, span)?
            };
            mux(cx, inwin, tree, d, span)
        }
    }
}

/// Warns when a constant table (the `pattern` of an unpacked parameter) of type `ty` is read
/// with a computed index and has more bits than `frontend.array_warn_bits` (`RTL0250`).
pub(super) fn warn_table(cx: &mut Cx<'_>, ty: u32, span: &Span) {
    let limit = cx.opts.array_warn_bits;
    let bits = cx.layouts.storage(ty).unwrap_or(0);
    if bits > limit {
        let d = Diagnostic::new(
            RTL0250,
            format!(
                "a constant table of {bits} bits is read with a computed index, above `frontend.array_warn_bits` ({limit})"
            ),
        )
        .at(location(cx.ex, span))
        .with_payload(serde_json::json!({ "bits": bits, "limit": limit }));
        cx.diags.push(d);
    }
}

fn too_big(cx: &Cx<'_>, span: &Span) -> Diagnostic {
    Diagnostic::new(
        RTL0222,
        "the array has more elements than one Word IR value holds",
    )
    .at(location(cx.ex, span))
}

/// Checks the storage of every variable of a module before anything is built, and warns for an
/// array above `array_warn_bits`.
///
/// # Errors
/// `RTL0222` for each variable with more storage than one Word IR value holds. The size comes
/// from the declared ranges in 64 bits.
pub(super) fn check_sizes(
    ex: &Exchange,
    md: &Module,
    layouts: &Layouts,
    array_warn_bits: u64,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let mut errs = Vec::new();
    for v in &md.vars {
        if let Err(e) = layouts.width_of(ex, v.ty, &v.name, &v.span) {
            errs.push(e);
            continue;
        }
        let bits = layouts.storage(v.ty).unwrap_or(0);
        if layouts.has_array(v.ty) && bits > array_warn_bits {
            diags.push(
                Diagnostic::new(
                    RTL0212,
                    format!(
                        "`{}` is an array of {bits} bits, above `frontend.array_warn_bits` ({array_warn_bits})",
                        v.name
                    ),
                )
                .at(location(ex, &v.span))
                .with_payload(serde_json::json!({
                    "variable": v.name,
                    "bits": bits,
                    "limit": array_warn_bits,
                })),
            );
        }
    }
    errs
}

#[cfg(test)]
mod tests;
