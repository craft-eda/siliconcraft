//! The one place that builds a multi-way select.
//!
//! A select is an object: its kind, its entries, its select signals and the arm that an
//! unmatched select takes. [`build`] returns the value of its bits. The read of an
//! unpacked array with a computed index builds through it, and so does the merge of the paths
//! of a `case` statement whose labels are distinct constants (`Merge::Exclusive` in `stmt.rs`, by
//! `state::exclusive`), so that how a select is implemented is decided here and nowhere else.
//!
//! - [`SelectKind::Indexed`]: the entries are picked by a position, entry `p` when the position
//!   is `p`. A position at or above the number of entries takes the default arm, when the
//!   caller gives one; the caller guards the positions that its type can reach and no entry
//!   covers (the window of an array read), so the decoded form may give 0 there.
//!   The form is the decoded AND-OR where it has fewer AND nodes than the tree of `mux` ops
//!   ([`decoded_is_smaller`]), else the tree.
//! - [`SelectKind::OneHot`]: the entries are picked by one condition each; with no condition
//!   true the result is 0. The conditions are taken as exclusive.
//!
//! A select keeps no identity in the Bit IR today: its gates carry no tag of their own, and
//! nothing reads a select again after it is built.

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, OpSpec, Pred, ValueId};

use super::Cx;
use super::expr::support::emit_op;
use super::expr::{icmp, int_const, mux, nary, resize_at, slice};
use crate::exchange::model::Span;

type R<T> = Result<T, Diagnostic>;

/// How the entries are picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectKind {
    Indexed,
    OneHot,
}

/// The select signals.
#[derive(Clone, Copy, Debug)]
pub(super) enum Signals<'a> {
    /// A position of `width` bits, bit 0 the least significant.
    Position { pos: ValueId, width: u32 },
    /// One one-bit condition for each entry.
    Conditions(&'a [ValueId]),
}

/// A select: what to build.
#[derive(Clone, Copy, Debug)]
pub(super) struct Select<'a> {
    pub(super) kind: SelectKind,
    pub(super) entries: &'a [ValueId],
    pub(super) signals: Signals<'a>,
    /// The arm of an unmatched select, when there is one.
    pub(super) default: Option<ValueId>,
}

/// The nodes of the decode of `k` distinct positions of `l` bits that the lowering builds: the
/// position is compared with each constant as a balanced AND of its bits (the list cut in the
/// middle, the first half the smaller), so terms over the low half of the bits are shared by
/// all that have them. A literal costs nothing.
pub(super) fn decode_nodes(l: u32, k: u64) -> u64 {
    if l <= 1 {
        return 0;
    }
    let a = l / 2;
    let b = l - a;
    decode_nodes(a, k.min(1u64 << a)) + decode_nodes(b, k.div_ceil(1u64 << a)) + k
}

/// Whether the decoded form of `n` entries of `w` bits has fewer AND nodes than the tree of
/// `mux` ops. A `mux` is three ANDs, so the tree costs `3 (n - 1)` a bit. The decoded form costs
/// `n` ANDs of the hits with the entries and `n - 1` ORs a bit, `2n - 1`, plus the decode once
/// for all bits, [`decode_nodes`]. It is smaller when `w (n - 2) > decode_nodes`. The tree is
/// an upper bound for a count that is no power of two, and the folding of constant entries
/// (a table) is not counted for either form.
pub(super) fn decoded_is_smaller(n: u64, w: u32) -> bool {
    let l = 64 - n.saturating_sub(1).leading_zeros();
    n >= 3 && u64::from(w) * (n - 2) > decode_nodes(l, n)
}

/// Whether every entry of a read is a constant: each a `const`, or a slice of one value that is
/// a `const` or a `concat` of `const`s (the elements of a constant table). Such a read is a
/// table, not the read of a memory. The base is looked at once, so the cost is the entries.
fn constant_entries(cx: &Cx<'_>, entries: &[ValueId]) -> bool {
    let is_const = |v: ValueId| cx.ir.op_kind(cx.ir.value_op(v)) == OpKind::Const;
    if entries.iter().all(|e| is_const(*e)) {
        return true;
    }
    let mut base = None;
    for e in entries {
        let op = cx.ir.value_op(*e);
        if cx.ir.op_kind(op) != OpKind::Slice {
            return false;
        }
        let b = cx.ir.op_args(op)[0];
        if *base.get_or_insert(b) != b {
            return false;
        }
    }
    base.is_some_and(|b| {
        let op = cx.ir.value_op(b);
        match cx.ir.op_kind(op) {
            OpKind::Const => true,
            OpKind::Concat => cx.ir.op_args(op).iter().all(|a| is_const(*a)),
            _ => false,
        }
    })
}

/// The OR of the AND terms: one `or` over all of them, which lowers as a balanced tree. Groups
/// of three terms (the shape of the three-term and-or-invert cells) were measured and give the
/// same netlist within 0.01 % of area, because the logic optimisation restructures the tree.
fn or_of_terms(cx: &mut Cx<'_>, terms: &[ValueId], span: &Span) -> R<ValueId> {
    match terms {
        [one] => Ok(*one),
        _ => nary(cx, OpKind::Or, terms, span),
    }
}

/// `cond ? entry : 0` over the width of the entry.
fn gated(cx: &mut Cx<'_>, cond: ValueId, entry: ValueId, w: u32, span: &Span) -> R<ValueId> {
    let mask = resize_at(cx, cond, w, true, span)?;
    nary(cx, OpKind::And, &[mask, entry], span)
}

/// Builds the select and returns its value.
///
/// # Errors
/// The errors of the ops, and `None` entries or a select signal that does not fit its kind
/// give the error of `bad`.
pub(super) fn build(
    cx: &mut Cx<'_>,
    s: &Select<'_>,
    w: u32,
    bad: &dyn Fn(&Cx<'_>) -> Diagnostic,
    span: &Span,
) -> R<ValueId> {
    match (s.kind, s.signals) {
        (SelectKind::Indexed, Signals::Position { pos, width }) => {
            indexed(cx, s, pos, width, w, bad, span)
        }
        (SelectKind::OneHot, Signals::Conditions(c)) if c.len() == s.entries.len() => {
            let mut terms = Vec::with_capacity(c.len());
            for (k, e) in c.iter().zip(s.entries) {
                terms.push(gated(cx, *k, *e, w, span)?);
            }
            or_of_terms(cx, &terms, span)
        }
        _ => Err(bad(cx)),
    }
}

fn indexed(
    cx: &mut Cx<'_>,
    s: &Select<'_>,
    pos: ValueId,
    width: u32,
    w: u32,
    bad: &dyn Fn(&Cx<'_>) -> Diagnostic,
    span: &Span,
) -> R<ValueId> {
    let n = s.entries.len() as u64;
    if n == 0 {
        return Err(bad(cx));
    }
    if decoded_is_smaller(n, w) {
        if cx.opts.array_marks && n >= cx.opts.array_min_rows && !constant_entries(cx, s.entries) {
            let mut hits = Vec::with_capacity(s.entries.len());
            for p in 0..n {
                let k = int_const(cx, width, i128::from(p), span)?;
                hits.push(icmp(cx, Pred::Eq, pos, k, span)?);
            }
            // The hits are exclusive, so the one-hot select is exact. The first row is the
            // lowest bit of the select. The op is marked as the read of an array: the stage `lower`
            // tags only these ops, never a `case` merge or a table.
            hits.reverse();
            let sel = nary(cx, OpKind::Concat, &hits, span)?;
            let data: Vec<ValueId> = s.entries.to_vec();
            let v = emit_op(cx, OpSpec::OnehotMux { sel, data: &data }, span)?;
            let op = cx.ir.value_op(v);
            cx.ir.set_array_read(op)?;
            return Ok(v);
        }
        let mut terms = Vec::with_capacity(s.entries.len());
        for (p, e) in (0..n).zip(s.entries) {
            let k = int_const(cx, width, i128::from(p), span)?;
            let hit = icmp(cx, Pred::Eq, pos, k, span)?;
            terms.push(gated(cx, hit, *e, w, span)?);
        }
        return or_of_terms(cx, &terms, span);
    }
    // The tree, balanced on the bits of the position from the least significant; an entry
    // past the last takes the default.
    let mut layer: Vec<ValueId> = s.entries.to_vec();
    for j in 0..width {
        if layer.len() == 1 {
            break;
        }
        let sel = slice(cx, pos, j, 1, span)?;
        let mut next = Vec::with_capacity(layer.len().div_ceil(2));
        for pair in layer.chunks(2) {
            next.push(match pair {
                [lo, hi] => mux(cx, sel, *hi, *lo, span)?,
                [lo] => {
                    let Some(d) = s.default else {
                        return Err(bad(cx));
                    };
                    mux(cx, sel, d, *lo, span)?
                }
                _ => return Err(bad(cx)),
            });
        }
        layer = next;
    }
    layer.first().copied().ok_or_else(|| bad(cx))
}
