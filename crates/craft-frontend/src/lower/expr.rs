//! Expressions and constants to the Word IR.
//!
//! [`expr`] lowers one expression of a module to a Word value. It walks the tree with an
//! explicit stack: a node is planned when it is entered, its operands are visited, and the
//! node is built when it is left. Operands have lower indices than their parents, so the
//! call stack never grows with the depth of an expression.
//!
//! Four-state values are not carried: an `x` bit of a constant, a division by zero, a compare
//! with an `x` operand and an index out of range give `word.undef` for a four-state result
//! type and 0 for a two-state one (IEEE 1800-2023 11.4.3, 11.4.4, 11.5.1 and Table 6-7). A
//! `z` bit is `RTL0201`: a z value is lowered only as the idle arm of a tri-state driver
//! (`tristate`).

#![allow(
    clippy::many_single_char_names,
    reason = "operands are a, b and c, and widths are w, as in the IR rules"
)]

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use craft_api::diag::Diagnostic;
use craft_word::fold::{Decided, Operand, decide_operands, fold_constants};
use craft_word::{Bits, OpId, OpKind, OpSpec, Pred, SrcSpan, ValueId};

use super::array::{self, Geom, Index};
use super::order::Picks;
use super::{Cx, Reads, file_path, location, needed_error};
use crate::codes::{
    CALL_ARGS, RANGE_SELECT, RTL0201, RTL0213, RTL0223, RTL0224, RTL0252, RTL0255, RTL0257,
    RTL0263, RTL0264, SYS_NAME, UNKNOWN_TWO_STATE, WIDTH_RULE,
};
use crate::exchange::check::{SYS_NAMES, expr_ty};
use crate::exchange::model::{
    BinOp, ConvKind, Exchange, Expr, InsideItem, PartDir, Span, Type, UnaryOp,
};

type R<T> = Result<T, Diagnostic>;

pub(crate) mod support;

/// A packed type.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ty {
    pub(crate) width: u32,
    pub(crate) signed: bool,
    pub(crate) four: bool,
}

// ----- plumbing -----

pub(super) fn err(
    cx: &Cx<'_>,
    code: craft_api::diag::Code,
    span: &Span,
    msg: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(code, msg).at(location(cx.ex, span))
}

/// The constant table that a select reads from: the `pattern` at the bottom of a chain of
/// field, element and member selects, with its type and place.
fn table_root(cx: &Cx<'_>, mut at: u32) -> Option<(u32, Span)> {
    loop {
        match node(cx, at).ok()? {
            Expr::Pattern { ty, span, .. } => return Some((*ty, *span)),
            Expr::Field { base, .. } | Expr::Index { base, .. } | Expr::Member { base, .. } => {
                at = *base;
            }
            _ => return None,
        }
    }
}

fn node<'a>(cx: &Cx<'a>, i: u32) -> R<&'a Expr> {
    let md = cx.md;
    usize::try_from(i)
        .ok()
        .and_then(|i| md.exprs.get(i))
        .ok_or_else(|| Diagnostic::new(RTL0252, format!("expression {i} is not in the module")))
}

pub(super) fn ty_info(cx: &Cx<'_>, t: u32, span: &Span) -> R<Ty> {
    match usize::try_from(t).ok().and_then(|i| cx.ex.types.get(i)) {
        Some(Type::Bits {
            width,
            signed,
            four_state,
            ..
        }) => Ok(Ty {
            width: *width,
            signed: *signed,
            four: *four_state,
        }),
        _ => Err(err(
            cx,
            RTL0223,
            span,
            "the value of this expression is not a packed value",
        )),
    }
}

/// The packed type of expression `i`.
fn ty_of(cx: &Cx<'_>, i: u32) -> R<Ty> {
    let e = node(cx, i)?;
    ty_info(cx, expr_ty(e), span_of(e))
}

/// The type of a value that is stored as bits: a packed type, or an unpacked array or struct,
/// which is the `concat` of its leaves. The width is the storage in bits.
///
/// # Errors
/// `RTL0222` when the storage is more than the Word IR holds, `RTL0252` for a type that is not
/// in the exchange.
fn flat_info(cx: &Cx<'_>, t: u32, span: &Span) -> R<Ty> {
    match usize::try_from(t).ok().and_then(|i| cx.ex.types.get(i)) {
        Some(Type::Bits { .. }) => ty_info(cx, t, span),
        Some(_) => Ok(Ty {
            width: cx
                .layouts
                .width_of(cx.ex, t, "an expression of an unpacked type", span)?,
            signed: false,
            four: cx.layouts.is_four(t),
        }),
        None => Err(err(
            cx,
            RTL0252,
            span,
            "the type of this expression is not in the exchange",
        )),
    }
}

/// The unpacked dimension that expression `base` has: its geometry, or `None` for a packed
/// value.
fn unpacked_dim(cx: &Cx<'_>, base: u32, span: &Span) -> R<Option<Geom>> {
    let t = expr_ty(node(cx, base)?);
    let Some(Type::Array { elem, left, right }) =
        usize::try_from(t).ok().and_then(|i| cx.ex.types.get(i))
    else {
        return Ok(None);
    };
    let ew = cx
        .layouts
        .storage(*elem)
        .and_then(|b| u32::try_from(b).ok())
        .ok_or_else(|| {
            err(
                cx,
                crate::codes::RTL0222,
                span,
                "an element of this array has more storage than one Word IR value holds",
            )
        })?;
    Ok(Some(Geom {
        elem_ty: *elem,
        ew,
        left: *left,
        right: *right,
    }))
}

fn is_bits(cx: &Cx<'_>, i: u32) -> bool {
    node(cx, i)
        .ok()
        .and_then(|e| cx.ex.types.get(usize::try_from(expr_ty(e)).ok()?))
        .is_some_and(|t| matches!(t, Type::Bits { .. }))
}

fn span_of(e: &Expr) -> &Span {
    match e {
        Expr::Const { span, .. }
        | Expr::Ref { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Cond { span, .. }
        | Expr::Inside { span, .. }
        | Expr::Concat { span, .. }
        | Expr::Repl { span, .. }
        | Expr::Conv { span, .. }
        | Expr::Reorder { span, .. }
        | Expr::Index { span, .. }
        | Expr::Range { span, .. }
        | Expr::Part { span, .. }
        | Expr::Member { span, .. }
        | Expr::Field { span, .. }
        | Expr::Call { span, .. }
        | Expr::Sys { span, .. }
        | Expr::Pattern { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Unsupported { span, .. } => span,
    }
}

fn span_mut(e: &mut Expr) -> &mut Span {
    match e {
        Expr::Const { span, .. }
        | Expr::Ref { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Cond { span, .. }
        | Expr::Inside { span, .. }
        | Expr::Concat { span, .. }
        | Expr::Repl { span, .. }
        | Expr::Conv { span, .. }
        | Expr::Reorder { span, .. }
        | Expr::Index { span, .. }
        | Expr::Range { span, .. }
        | Expr::Part { span, .. }
        | Expr::Member { span, .. }
        | Expr::Field { span, .. }
        | Expr::Call { span, .. }
        | Expr::Sys { span, .. }
        | Expr::Pattern { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Unsupported { span, .. } => span,
    }
}

/// The operand indices of a node, as mutable slots.
fn slots(e: &mut Expr) -> Vec<&mut u32> {
    match e {
        Expr::Const { .. } | Expr::Ref { .. } | Expr::Unsupported { .. } => Vec::new(),
        Expr::Unary { a, .. }
        | Expr::Repl { a, .. }
        | Expr::Conv { a, .. }
        | Expr::Reorder { a, .. }
        | Expr::Range { base: a, .. }
        | Expr::Member { base: a, .. }
        | Expr::Field { base: a, .. } => vec![a],
        Expr::Binary { a, b, .. }
        | Expr::Index {
            base: a, index: b, ..
        }
        | Expr::Part {
            base: a, start: b, ..
        }
        | Expr::Assign { lhs: a, rhs: b, .. } => vec![a, b],
        Expr::Cond { c, a, b, .. } => vec![c, a, b],
        Expr::Inside { a, items, .. } => {
            let mut v = vec![a];
            for it in items {
                v.extend(it.lo.as_mut());
                v.extend(it.hi.as_mut());
            }
            v
        }
        Expr::Concat { items, .. } | Expr::Pattern { items, .. } => items.iter_mut().collect(),
        Expr::Call { args, .. } | Expr::Sys { args, .. } => args.iter_mut().collect(),
    }
}

/// Whether two expressions are the same tree. The worker writes a fresh node for each use,
/// so equal trees are different nodes; spans are not compared.
fn same_tree(cx: &Cx<'_>, i: u32, j: u32) -> bool {
    let mut stack = vec![(i, j)];
    while let Some((p, q)) = stack.pop() {
        if p == q {
            continue;
        }
        let (Ok(a), Ok(b)) = (node(cx, p), node(cx, q)) else {
            return false;
        };
        let (mut ea, mut eb) = (a.clone(), b.clone());
        *span_mut(&mut ea) = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        *span_mut(&mut eb) = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        let ca: Vec<u32> = slots(&mut ea).into_iter().map(std::mem::take).collect();
        let cb: Vec<u32> = slots(&mut eb).into_iter().map(std::mem::take).collect();
        if ca.len() != cb.len() || ea != eb {
            return false;
        }
        stack.extend(ca.into_iter().zip(cb));
    }
    true
}

fn src<'a>(ex: &'a Exchange, span: &Span) -> SrcSpan<'a> {
    SrcSpan {
        file: file_path(ex, span),
        start: span.start,
        end: span.end,
    }
}

fn emit_sp(cx: &mut Cx<'_>, spec: OpSpec<'_>, sp: Option<SrcSpan<'_>>) -> R<ValueId> {
    let folded = match &spec {
        OpSpec::Mux { sel, t, f } => fold_op(cx, OpKind::Mux, &[*sel, *t, *f], None),
        OpSpec::Nary { kind, args } => fold_op(cx, *kind, args, None),
        _ => None,
    };
    if folded.is_some() {
        cx.fold.note_folded();
    }
    match folded {
        Some(Folded::Value(v)) => Ok(v),
        Some(Folded::Bits(bits)) => emit_sp(cx, OpSpec::Const(&bits), sp),
        None => {
            // A `mux` of which an arm is the integer form of an array is the integer form of the
            // `mux` of the arrays: the same bits, and the array keeps its type through the
            // merge of paths.
            if let OpSpec::Mux { sel, t, f } = &spec
                && width(cx, *sel) == 1
                && width(cx, *t) == width(cx, *f)
                && let Some(arr) = array_source(cx, *t).or_else(|| array_source(cx, *f))
            {
                let ty = cx.ir.value_ty(arr);
                let ta = array_of_sp(cx, *t, ty, sp)?;
                let fa = array_of_sp(cx, *f, ty, sp)?;
                let m = emit_sp(
                    cx,
                    OpSpec::Mux {
                        sel: *sel,
                        t: ta,
                        f: fa,
                    },
                    sp,
                )?;
                return flat_view_sp(cx, m, sp);
            }
            let op = cx.ir.add_op(cx.m, spec, None, sp)?;
            Ok(ValueId::new(cx.ir.op_results(op).start))
        }
    }
}

/// The array that `v` is the integer form of: `v` is a `bitcast` of an array value.
pub(super) fn array_source(cx: &Cx<'_>, v: ValueId) -> Option<ValueId> {
    let op = cx.ir.value_op(v);
    if cx.ir.op_kind(op) != OpKind::Bitcast {
        return None;
    }
    let src = cx.ir.op_args(op)[0];
    cx.ir.value_ty(src).is_array().then_some(src)
}

/// The integer form of the array value `a`, its elements in order with the first one lowest. An
/// array that is itself the cast of an integer is that integer.
fn flat_view_sp(cx: &mut Cx<'_>, a: ValueId, sp: Option<SrcSpan<'_>>) -> R<ValueId> {
    let op = cx.ir.value_op(a);
    if cx.ir.op_kind(op) == OpKind::Bitcast {
        let src = cx.ir.op_args(op)[0];
        if !cx.ir.value_ty(src).is_array() {
            return Ok(src);
        }
    }
    let w = width(cx, a);
    emit_sp(
        cx,
        OpSpec::Bitcast {
            a,
            to: craft_word::Ty::Int(w),
        },
        sp,
    )
}

/// The value `v` of integer type as the array of type `ty`: the array that `v` is the integer
/// form of, a constant array for a constant, else one `bitcast` (recorded, `array::cancel_casts`).
fn array_of_sp(
    cx: &mut Cx<'_>,
    v: ValueId,
    ty: craft_word::Ty,
    sp: Option<SrcSpan<'_>>,
) -> R<ValueId> {
    if let Some(src) = array_source(cx, v)
        && cx.ir.value_ty(src) == ty
    {
        return Ok(src);
    }
    let craft_word::Ty::Array { elem, .. } = ty else {
        return emit_sp(cx, OpSpec::Bitcast { a: v, to: ty }, sp);
    };
    let op = cx.ir.value_op(v);
    if cx.ir.op_kind(op) == OpKind::Const && !cx.ir.value_ty(v).is_array() {
        let bits = cx.ir.const_bits(op);
        return emit_sp(cx, OpSpec::ConstArray { bits: &bits, elem }, sp);
    }
    let a = emit_sp(cx, OpSpec::Bitcast { a: v, to: ty }, sp)?;
    cx.array_casts.push(a);
    Ok(a)
}

/// [`array_of_sp`] with the source place of a span of the exchange.
pub(super) fn array_of(cx: &mut Cx<'_>, v: ValueId, ty: craft_word::Ty, span: &Span) -> R<ValueId> {
    let ex = cx.ex;
    array_of_sp(cx, v, ty, Some(src(ex, span)))
}

/// [`flat_view_sp`] with the source place of a span of the exchange.
pub(super) fn flat_view(cx: &mut Cx<'_>, a: ValueId, span: &Span) -> R<ValueId> {
    let ex = cx.ex;
    flat_view_sp(cx, a, Some(src(ex, span)))
}

/// What an op with a deciding constant operand is built as.
enum Folded {
    /// An existing value: the taken arm of a `mux`.
    Value(ValueId),
    /// A constant of any width.
    Bits(Bits),
}

/// The bits of `v` when its op is a `const`.
fn const_bits(cx: &Cx<'_>, v: ValueId) -> Option<Bits> {
    let op = cx.ir.value_op(v);
    (cx.ir.op_kind(op) == OpKind::Const).then(|| cx.ir.const_bits(op))
}

/// The op `kind` on `args` when a constant operand decides it, as its value, so that the
/// operands it would not read are no operands and add no path: `and` with an all-zero
/// operand is 0, `or` with an all-ones operand is all ones, a `mux` with a constant select
/// is the arm it takes, a `mux` with two equal constant arms is that constant (whatever its
/// select reads), and `not`, `or_r` and `and_r` of a constant are constants. A
/// constant is defined, and a defined 0 (1) decides an `and` (`or`) for every value of the
/// other operands, free values included (Word IR text, table of the bitwise ops), so the
/// value and its care mask are those of the op. Nothing else is folded: an operand that is
/// the identity of its op (`and` with ones, `or` with zeros) stays an operand, and so does
/// every operand of an op that no constant decides. An op of a shape that the IR refuses
/// (a wrong operand count or width) is not folded, so `add_op` reports it.
///
/// `later` is `Some((low, width))` when the ops are folded again after the module is
/// resolved (`refold`): `low` is the offset of an `extract` and `width` the width of the
/// result, and then an `extract` or a `concat` of constants only is a constant too.
fn fold_op(
    cx: &Cx<'_>,
    kind: OpKind,
    args: &[ValueId],
    later: Option<(u32, u32)>,
) -> Option<Folded> {
    let w = width(cx, *args.first()?);
    // The shapes that the IR refuses are not folded, so `add_op` reports them.
    let (attr, out) = match (kind, args) {
        (OpKind::Mux, [sel, t, f]) => {
            if width(cx, *sel) != 1 || width(cx, *t) != width(cx, *f) {
                return None;
            }
            ([0, 0], w)
        }
        (OpKind::And | OpKind::Or, [_, _, ..]) => {
            if !args.iter().all(|a| width(cx, *a) == w) {
                return None;
            }
            ([0, 0], w)
        }
        (OpKind::Not, [_]) => ([0, 0], w),
        (OpKind::OrR | OpKind::AndR, [_]) => ([0, 0], 1),
        // An `extract` or a `concat` of constants folds only once the module is resolved.
        (OpKind::Extract, [a]) => {
            let (low, out) = later?;
            if out == 0 || u64::from(low) + u64::from(out) > u64::from(width(cx, *a)) {
                return None;
            }
            ([low, 0], out)
        }
        (OpKind::Concat, [_, _, ..]) => {
            later?;
            let total = args
                .iter()
                .try_fold(0u32, |t, a| t.checked_add(width(cx, *a)))?;
            ([0, 0], total)
        }
        _ => return None,
    };
    let consts: Vec<Option<Bits>> = args.iter().map(|a| const_bits(cx, *a)).collect();
    let operands: Vec<Operand<'_>> = consts
        .iter()
        .map(|c| c.as_ref().map_or(Operand::Opaque, Operand::Const))
        .collect();
    // The rules of the Word IR decide. An `and`, an `or` and a `mux` are folded only by an
    // operand that decides them: the identity operand stays, and so does an op over constants
    // that no operand decides.
    let decided = if matches!(kind, OpKind::And | OpKind::Or | OpKind::Mux) {
        decide_operands(kind, out, &operands)?.1
    } else {
        Decided::Const(fold_constants(kind, attr, out, &operands)?)
    };
    Some(match decided {
        Decided::Arg(i) => Folded::Value(args[i]),
        Decided::Const(b) => Folded::Bits(b),
    })
}

/// The value an operand stands for after the folds so far: follows `rep` to its end. A
/// replacement is never a value that has one itself, so the walk is at most one step longer
/// than `rep`; a longer walk is a loop of replacements and `RTL0264`.
fn find(rep: &mut HashMap<ValueId, ValueId>, v: ValueId) -> R<ValueId> {
    let mut end = v;
    let mut steps = 0usize;
    while let Some(next) = rep.get(&end) {
        steps += 1;
        if steps > rep.len() {
            return Err(Diagnostic::new(
                RTL0264,
                format!("the replacements of {v} come back to themselves"),
            ));
        }
        end = *next;
    }
    let mut at = v;
    while at != end {
        let next = rep[&at];
        rep.insert(at, end);
        at = next;
    }
    Ok(end)
}

/// Folds again the ops that read a value which `resolve` replaced by a constant: a read of
/// a driven net or variable is a placeholder while the module is built, so a tie-off
/// (`wire t = 1'b0;`) reaches its users only after `resolve`. `seeds` are the replacement
/// values. An op that folds stands for its value from then on, and its users are folded
/// again when that value is a constant (a value that is not one cannot decide an op, and
/// a value that folds later brings its users with it), until nothing changes. The
/// operands are rewritten and the folded ops are killed once at the end. Every user list
/// entry is moved to a constant at most once, so the pops are bounded by the operands of
/// the module. Returns whether an op was folded.
///
/// # Errors
/// The errors of the edits, and `RTL0264`.
pub(super) fn refold(cx: &mut Cx<'_>, seeds: &[ValueId]) -> R<bool> {
    let seeds: Vec<ValueId> = seeds
        .iter()
        .copied()
        .filter(|v| const_bits(cx, *v).is_some())
        .collect();
    if seeds.is_empty() {
        return Ok(false);
    }
    let ops = cx.ir.ops_of(cx.m);
    // The ops that read each value, over the live ops of the module.
    let mut users: HashMap<ValueId, Vec<OpId>> = HashMap::new();
    for op in &ops {
        for a in cx.ir.op_args(*op) {
            users.entry(a).or_default().push(*op);
        }
    }
    let mut work: Vec<OpId> = seeds
        .iter()
        .flat_map(|s| users.get(s).into_iter().flatten().copied())
        .collect();
    let mut rep: HashMap<ValueId, ValueId> = HashMap::new();
    let mut killed: HashSet<OpId> = HashSet::new();
    let mut order: Vec<OpId> = Vec::new();
    while let Some(op) = work.pop() {
        cx.ir.probes().fold_pops.add(1);
        if killed.contains(&op) {
            continue;
        }
        let kind = cx.ir.op_kind(op);
        if !matches!(
            kind,
            OpKind::Mux
                | OpKind::And
                | OpKind::Or
                | OpKind::Not
                | OpKind::OrR
                | OpKind::AndR
                | OpKind::Extract
                | OpKind::Concat
        ) {
            continue;
        }
        let mut args: Vec<ValueId> = Vec::new();
        for a in cx.ir.op_args(op) {
            args.push(find(&mut rep, a)?);
        }
        let old = ValueId::new(cx.ir.op_results(op).start);
        let at = (cx.ir.op_attr(op)[0], cx.ir.value_width(old));
        let Some(folded) = fold_op(cx, kind, &args, Some(at)) else {
            continue;
        };
        let new = match folded {
            Folded::Value(v) => v,
            Folded::Bits(bits) => emit_sp(cx, OpSpec::Const(&bits), None)?,
        };
        // An op that takes its own result (a loop through a tied-off select) stays: the
        // verifier reports the loop.
        if find(&mut rep, new)? == old {
            continue;
        }
        debug_assert!(
            !rep.contains_key(&new),
            "{new} has a replacement of its own"
        );
        rep.insert(old, new);
        killed.insert(op);
        order.push(op);
        let mut moved = users.remove(&old).unwrap_or_default();
        if const_bits(cx, new).is_some() {
            // The users now read a constant; the killed ones are dropped here.
            moved.retain(|u| !killed.contains(u));
            work.extend(moved.iter().copied());
        }
        let into = users.entry(new).or_default();
        if into.len() < moved.len() {
            std::mem::swap(into, &mut moved);
        }
        into.extend(moved);
    }
    if order.is_empty() {
        return Ok(false);
    }
    for op in ops {
        if killed.contains(&op) {
            continue;
        }
        for (i, a) in cx.ir.op_args(op).into_iter().enumerate() {
            let r = find(&mut rep, a)?;
            if r != a {
                cx.ir.set_arg(op, u32::try_from(i).unwrap_or(u32::MAX), r)?;
            }
        }
    }
    cx.ir.kill_ops(&order)?;
    Ok(true)
}

pub(super) fn emit(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> R<ValueId> {
    let ex = cx.ex;
    emit_sp(cx, spec, Some(src(ex, span)))
}

pub(super) fn width(cx: &Cx<'_>, v: ValueId) -> u32 {
    cx.ir.value_width(v)
}

pub(super) fn nary(cx: &mut Cx<'_>, kind: OpKind, args: &[ValueId], span: &Span) -> R<ValueId> {
    emit(cx, OpSpec::Nary { kind, args }, span)
}

pub(super) fn icmp(cx: &mut Cx<'_>, pred: Pred, a: ValueId, b: ValueId, span: &Span) -> R<ValueId> {
    emit(cx, OpSpec::Icmp { pred, a, b }, span)
}

pub(super) fn extract(cx: &mut Cx<'_>, a: ValueId, low: u32, w: u32, span: &Span) -> R<ValueId> {
    if low == 0 && width(cx, a) == w {
        return Ok(a);
    }
    emit(cx, OpSpec::Extract { a, low, width: w }, span)
}

pub(super) fn mux(
    cx: &mut Cx<'_>,
    sel: ValueId,
    t: ValueId,
    f: ValueId,
    span: &Span,
) -> R<ValueId> {
    emit(cx, OpSpec::Mux { sel, t, f }, span)
}

/// The stream `a` reordered in blocks of `block` bits (IEEE 1800-2023 11.4.14.2, page 292): the
/// blocks are cut from the right, the left-most one may be shorter, and they are written in
/// reverse order, each with its bits in order. Block 0, the right-most, becomes the most
/// significant block of the result.
fn reorder(cx: &mut Cx<'_>, a: ValueId, block: u32, span: &Span) -> R<ValueId> {
    let n = width(cx, a);
    if block == 0 || block >= n {
        return Ok(a);
    }
    let mut parts = Vec::new();
    let mut low = 0;
    while low < n {
        let w = block.min(n - low);
        parts.push(extract(cx, a, low, w, span)?);
        low += w;
    }
    concat(cx, &parts, span)
}

pub(super) fn concat(cx: &mut Cx<'_>, parts: &[ValueId], span: &Span) -> R<ValueId> {
    match parts {
        [one] => Ok(*one),
        _ => nary(cx, OpKind::Concat, parts, span),
    }
}

/// The constant `v` in `w` bits, two's complement.
fn int_bits(w: u32, v: i128) -> R<Bits> {
    let n = (w as usize).div_ceil(32);
    let mut words = Vec::with_capacity(n);
    for i in 0..n {
        let sh = 32 * i;
        let word = if sh >= 128 {
            if v < 0 { u32::MAX } else { 0 }
        } else {
            u32::try_from((v >> sh) & i128::from(u32::MAX)).unwrap_or(0)
        };
        words.push(word);
    }
    if !w.is_multiple_of(32)
        && let Some(last) = words.last_mut()
    {
        *last &= (1u32 << (w % 32)) - 1;
    }
    Bits::from_words(w, &words)
}

pub(super) fn int_const(cx: &mut Cx<'_>, w: u32, v: i128, span: &Span) -> R<ValueId> {
    let bits = int_bits(w, v)?;
    emit(cx, OpSpec::Const(&bits), span)
}

/// The value of a result type that is x: `undef` for a four-state type, else 0.
fn unknown(cx: &mut Cx<'_>, t: Ty, w: u32, span: &Span) -> R<ValueId> {
    if t.four {
        emit(cx, OpSpec::Undef { width: w }, span)
    } else {
        int_const(cx, w, 0, span)
    }
}

fn resize_sp(
    cx: &mut Cx<'_>,
    v: ValueId,
    w: u32,
    signed: bool,
    sp: Option<SrcSpan<'_>>,
) -> R<ValueId> {
    let have = width(cx, v);
    match w.cmp(&have) {
        std::cmp::Ordering::Equal => Ok(v),
        std::cmp::Ordering::Less => emit_sp(
            cx,
            OpSpec::Extract {
                a: v,
                low: 0,
                width: w,
            },
            sp,
        ),
        std::cmp::Ordering::Greater => {
            let kind = if signed { OpKind::Sext } else { OpKind::Zext };
            emit_sp(
                cx,
                OpSpec::Ext {
                    kind,
                    a: v,
                    width: w,
                },
                sp,
            )
        }
    }
}

pub(super) fn resize_at(
    cx: &mut Cx<'_>,
    v: ValueId,
    w: u32,
    signed: bool,
    span: &Span,
) -> R<ValueId> {
    let ex = cx.ex;
    resize_sp(cx, v, w, signed, Some(src(ex, span)))
}

/// The span of the op of `v`, as owned text.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "only `resize` and `truth` call it, and only tests call them"
    )
)]
fn span_of_value(cx: &Cx<'_>, v: ValueId) -> Option<(String, u32, u32)> {
    cx.ir
        .op_span(cx.ir.value_op(v))
        .map(|s| (s.file.to_owned(), s.start, s.end))
}

/// Zero-extends, sign-extends or extracts `v` to `width` bits. The ops carry the span of the
/// op that made `v`. An error cannot happen for a value of this module; it is added to the
/// diagnostics and `v` is returned.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "only tests call it: module lowering needs no resize or truth value"
    )
)]
pub(crate) fn resize(cx: &mut Cx<'_>, v: ValueId, width: u32, signed: bool) -> ValueId {
    let owned = span_of_value(cx, v);
    let sp = owned.as_ref().map(|(f, s, e)| SrcSpan {
        file: f,
        start: *s,
        end: *e,
    });
    match resize_sp(cx, v, width, signed, sp) {
        Ok(r) => r,
        Err(d) => {
            cx.diags.push(d);
            v
        }
    }
}

/// The truth value of `v` as one bit: `or_r`, unless `v` has one bit already. The op carries
/// the span of the op that made `v`; an error is handled as in [`resize`].
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "only tests call it: module lowering needs no resize or truth value"
    )
)]
pub(crate) fn truth(cx: &mut Cx<'_>, v: ValueId) -> ValueId {
    if width(cx, v) == 1 {
        return v;
    }
    let owned = span_of_value(cx, v);
    let sp = owned.as_ref().map(|(f, s, e)| SrcSpan {
        file: f,
        start: *s,
        end: *e,
    });
    match emit_sp(
        cx,
        OpSpec::Nary {
            kind: OpKind::OrR,
            args: &[v],
        },
        sp,
    ) {
        Ok(r) => r,
        Err(d) => {
            cx.diags.push(d);
            v
        }
    }
}

fn truth_at(cx: &mut Cx<'_>, v: ValueId, span: &Span) -> R<ValueId> {
    if width(cx, v) == 1 {
        Ok(v)
    } else {
        nary(cx, OpKind::OrR, &[v], span)
    }
}

// ----- constants -----

fn word_get(w: &[u32], i: u32) -> bool {
    w.get((i / 32) as usize)
        .is_some_and(|x| x >> (i % 32) & 1 == 1)
}

fn word_put(w: &mut [u32], i: u32, b: bool) {
    if let Some(x) = w.get_mut((i / 32) as usize) {
        if b {
            *x |= 1 << (i % 32);
        } else {
            *x &= !(1 << (i % 32));
        }
    }
}

fn any_set(w: &[u32]) -> bool {
    w.iter().any(|x| *x != 0)
}

/// Lower-case hex without leading zeros to little-endian words of `width` bits.
pub(super) fn parse_hex(s: &str, width: u32) -> Option<Vec<u32>> {
    if s.is_empty() {
        return None;
    }
    let mut words = vec![0u32; (width as usize).div_ceil(32)];
    for (k, ch) in s.bytes().rev().enumerate() {
        let d = match ch {
            b'0'..=b'9' => ch - b'0',
            b'a'..=b'f' => ch - b'a' + 10,
            _ => return None,
        };
        let base = u32::try_from(k).ok()?.checked_mul(4)?;
        for j in 0..4u32 {
            if d >> j & 1 == 1 {
                let idx = base.checked_add(j)?;
                if idx >= width {
                    return None;
                }
                word_put(&mut words, idx, true);
            }
        }
    }
    Some(words)
}

fn bad_const(cx: &Cx<'_>, span: &Span, what: &str) -> Diagnostic {
    err(
        cx,
        WIDTH_RULE,
        span,
        format!("the constant {what} is not valid hex that fits the width"),
    )
}

/// A constant of the exchange: `value`, `x` and `z` masks as hex, in `width` bits.
///
/// Bits under `x` become `word.undef` extracts, joined by `concat` with the extracts of
/// known bits, most significant first.
///
/// # Errors
/// `RTL0201` when a bit is `z`; `RTL0106` when the text is not hex that fits the width.
pub(crate) fn konst(
    cx: &mut Cx<'_>,
    value: &str,
    x: &str,
    z: &str,
    width: u32,
    span: &Span,
) -> R<ValueId> {
    let v = parse_hex(value, width).ok_or_else(|| bad_const(cx, span, "value"))?;
    let xs = parse_hex(x, width).ok_or_else(|| bad_const(cx, span, "x mask"))?;
    let zs = parse_hex(z, width).ok_or_else(|| bad_const(cx, span, "z mask"))?;
    emit_words(cx, &v, &xs, &zs, width, span)
}

/// The hex text of little-endian words, without leading zeros.
fn hex_of(words: &[u32]) -> String {
    let mut out = String::new();
    for w in words.iter().rev() {
        let _ = write!(out, "{w:08x}");
    }
    let t = out.trim_start_matches('0');
    if t.is_empty() {
        "0".to_owned()
    } else {
        t.to_owned()
    }
}

/// A constant from its words; see [`konst`].
fn emit_words(
    cx: &mut Cx<'_>,
    v: &[u32],
    xs: &[u32],
    zs: &[u32],
    width: u32,
    span: &Span,
) -> R<ValueId> {
    if any_set(zs) {
        return Err(err(
            cx,
            RTL0201,
            span,
            format!(
                "a constant has z bits (mask 0x{}) outside a tri-state driver",
                hex_of(zs)
            ),
        ));
    }
    if !any_set(xs) {
        let bits = Bits::from_words(width, v)?;
        return emit(cx, OpSpec::Const(&bits), span);
    }
    // Runs of bits of one kind, most significant first.
    let mut parts = Vec::new();
    let mut hi = width;
    while hi > 0 {
        let is_x = word_get(xs, hi - 1);
        let mut lo = hi - 1;
        while lo > 0 && word_get(xs, lo - 1) == is_x {
            lo -= 1;
        }
        let len = hi - lo;
        parts.push(if is_x {
            emit(cx, OpSpec::Undef { width: len }, span)?
        } else {
            let mut w = vec![0u32; (len as usize).div_ceil(32)];
            for b in 0..len {
                word_put(&mut w, b, word_get(v, lo + b));
            }
            let bits = Bits::from_words(len, &w)?;
            emit(cx, OpSpec::Const(&bits), span)?
        });
        hi = lo;
    }
    concat(cx, &parts, span)
}

/// A constant that the expression tree holds: the value, x and z masks, in `width` bits.
struct CVal {
    width: u32,
    signed: bool,
    v: Vec<u32>,
    x: Vec<u32>,
    z: Vec<u32>,
}

impl CVal {
    fn has_xz(&self) -> bool {
        any_set(&self.x) || any_set(&self.z)
    }

    /// The constant in a two-state type: x and z bits are 0 (IEEE 1800-2023 6.11.2).
    fn into_two_state(mut self) -> CVal {
        self.x.fill(0);
        self.z.fill(0);
        self
    }

    /// The value as an integer; one that does not fit 64 bits saturates far outside every
    /// index range.
    fn as_int(&self) -> i128 {
        let low = u64::from(self.v.first().copied().unwrap_or(0))
            | u64::from(self.v.get(1).copied().unwrap_or(0)) << 32;
        let neg = self.signed && word_get(&self.v, self.width - 1);
        if self.width <= 64 {
            if neg {
                i128::from(low) - (1i128 << self.width)
            } else {
                i128::from(low)
            }
        } else {
            let fits_pos = (64..self.width).all(|i| !word_get(&self.v, i));
            let fits_neg = neg && (63..self.width).all(|i| word_get(&self.v, i));
            if !neg && fits_pos {
                i128::from(low)
            } else if fits_neg {
                i128::from(low.cast_signed())
            } else if neg {
                -(1i128 << 80)
            } else {
                1i128 << 80
            }
        }
    }

    fn resized(&self, w: u32, ext_signed: bool, signed: bool) -> CVal {
        let words = (w as usize).div_ceil(32);
        let mut out = CVal {
            width: w,
            signed,
            v: vec![0; words],
            x: vec![0; words],
            z: vec![0; words],
        };
        for (src, dst) in [
            (&self.v, &mut out.v),
            (&self.x, &mut out.x),
            (&self.z, &mut out.z),
        ] {
            let fill = ext_signed && word_get(src, self.width - 1);
            for i in 0..w {
                let b = if i < self.width {
                    word_get(src, i)
                } else {
                    fill
                };
                word_put(dst, i, b);
            }
        }
        out
    }
}

/// The constant that expression `e` is, looking through conversions; `None` when it is not
/// a constant.
fn cval(cx: &Cx<'_>, e: u32) -> R<Option<CVal>> {
    // The conversions from the constant outwards: target type, and the signedness and
    // state of the operand.
    let mut chain: Vec<(Ty, bool, bool)> = Vec::new();
    let mut cur = e;
    let mut c = loop {
        match node(cx, cur)? {
            Expr::Const {
                value,
                x,
                z,
                ty,
                span,
            } => {
                let t = ty_info(cx, *ty, span)?;
                let v = parse_hex(value, t.width).ok_or_else(|| bad_const(cx, span, "value"))?;
                let xs = parse_hex(x, t.width).ok_or_else(|| bad_const(cx, span, "x mask"))?;
                let zs = parse_hex(z, t.width).ok_or_else(|| bad_const(cx, span, "z mask"))?;
                let c = CVal {
                    width: t.width,
                    signed: t.signed,
                    v,
                    x: xs,
                    z: zs,
                };
                break if t.four { c } else { c.into_two_state() };
            }
            Expr::Conv {
                kind, a, ty, span, ..
            } => {
                let to = ty_info(cx, *ty, span)?;
                let from = ty_of(cx, *a)?;
                let resize = *kind == ConvKind::Resize;
                chain.push((
                    Ty {
                        width: if resize { to.width } else { from.width },
                        signed: to.signed,
                        four: to.four,
                    },
                    from.signed,
                    from.four,
                ));
                cur = *a;
            }
            _ => return Ok(None),
        }
    };
    while let Some((to, from_signed, from_four)) = chain.pop() {
        c = c.resized(to.width, from_signed, to.signed);
        if from_four && !to.four {
            c = c.into_two_state();
        }
    }
    Ok(Some(c))
}

/// The constant that expression `e` is, looking through conversions, concatenations and
/// replications of constants; `None` when it is not a constant. An explicit stack, no recursion.
fn cval_tree(cx: &Cx<'_>, e: u32) -> R<Option<CVal>> {
    enum Step {
        Enter(u32),
        /// The operands of a concatenation, or of a replication, are the last values: how many,
        /// and how often they repeat.
        Join(usize, u32, Ty),
        /// The last value is converted: the type, and the sign and state of the operand.
        Convert(Ty, bool, bool),
    }
    let mut steps = vec![Step::Enter(e)];
    let mut vals: Vec<CVal> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Enter(i) => match node(cx, i)? {
                Expr::Const { .. } => match cval(cx, i)? {
                    Some(c) => vals.push(c),
                    None => return Ok(None),
                },
                Expr::Concat { items, .. } => {
                    steps.push(Step::Join(items.len(), 1, ty_of(cx, i)?));
                    steps.extend(items.iter().rev().map(|x| Step::Enter(*x)));
                }
                Expr::Repl { count, a, .. } => {
                    steps.push(Step::Join(1, *count, ty_of(cx, i)?));
                    steps.push(Step::Enter(*a));
                }
                Expr::Conv {
                    kind, a, ty, span, ..
                } => {
                    let (to, from) = (ty_info(cx, *ty, span)?, ty_of(cx, *a)?);
                    let width = if *kind == ConvKind::Resize {
                        to.width
                    } else {
                        from.width
                    };
                    steps.push(Step::Convert(Ty { width, ..to }, from.signed, from.four));
                    steps.push(Step::Enter(*a));
                }
                _ => return Ok(None),
            },
            Step::Join(n, times, ty) => {
                let items = vals.split_off(vals.len().saturating_sub(n));
                let one: u64 = items.iter().map(|c| u64::from(c.width)).sum();
                if one * u64::from(times) != u64::from(ty.width) {
                    return Ok(None);
                }
                let words = (ty.width as usize).div_ceil(32);
                let mut out = CVal {
                    width: ty.width,
                    signed: ty.signed,
                    v: vec![0; words],
                    x: vec![0; words],
                    z: vec![0; words],
                };
                let mut at = 0;
                for _ in 0..times {
                    for c in items.iter().rev() {
                        for b in 0..c.width {
                            word_put(&mut out.v, at, word_get(&c.v, b));
                            word_put(&mut out.x, at, word_get(&c.x, b));
                            word_put(&mut out.z, at, word_get(&c.z, b));
                            at += 1;
                        }
                    }
                }
                vals.push(out);
            }
            Step::Convert(to, from_signed, from_four) => {
                let Some(c) = vals.pop() else {
                    return Ok(None);
                };
                let c = c.resized(to.width, from_signed, to.signed);
                vals.push(if from_four && !to.four {
                    c.into_two_state()
                } else {
                    c
                });
            }
        }
    }
    Ok(vals.pop())
}

/// The value of the constant `rhs` for a left side whose operands have the types `parts`, most
/// significant first, when some x or z bit of it goes to an operand of a two-state type: such a
/// bit is 0 there (IEEE 1800-2023 6.11.2), and the operands of a four-state type keep theirs.
/// `None` when `rhs` is no constant or no bit changes, so that the caller lowers it as it is.
///
/// The left side is a concatenation, whose type is four-state as soon as one operand is, or the
/// target of a stream: slang writes no conversion to the types of the operands there. The bit
/// is reported as [`UNKNOWN_TWO_STATE`], as the worker does for the conversions it sees.
///
/// # Errors
/// The errors of reading a constant.
pub(crate) fn two_state_constant(
    cx: &mut Cx<'_>,
    parts: &[Ty],
    rhs: u32,
    span: &Span,
) -> R<Option<ValueId>> {
    if parts.iter().all(|p| p.four) || !ty_of(cx, rhs)?.four {
        return Ok(None);
    }
    let Some(mut c) = cval_tree(cx, rhs)?.filter(CVal::has_xz) else {
        return Ok(None);
    };
    if parts.iter().map(|p| u64::from(p.width)).sum::<u64>() != u64::from(c.width) {
        return Ok(None);
    }
    let mut changed = false;
    let mut at = 0;
    for p in parts.iter().rev() {
        for b in at..at + p.width {
            if !p.four && (word_get(&c.x, b) || word_get(&c.z, b)) {
                for w in [&mut c.v, &mut c.x, &mut c.z] {
                    word_put(w, b, false);
                }
                changed = true;
            }
        }
        at += p.width;
    }
    // A z that is left makes a three-state driver or an error, which the caller decides.
    if !changed || any_set(&c.z) {
        return Ok(None);
    }
    cx.diags.push(
        Diagnostic::new(
            UNKNOWN_TWO_STATE,
            "the assignment gives x or z bits of a constant to an operand of a two-state type on \
             its left side; they become 0 (IEEE 1800-2023 6.11.2)"
                .to_owned(),
        )
        .at(location(cx.ex, span)),
    );
    emit_words(cx, &c.v, &c.x, &c.z, c.width, span).map(Some)
}

/// Whether expression `e` is a constant whose bits are all z: the idle value of a tri-state
/// driver. `'z`, `4'bz`, a replication `{4{1'bz}}` and a concatenation of such constants are
/// this; a two-state constant has no z bits. A conversion that keeps the width is looked
/// through.
///
/// # Errors
/// The errors of reading a constant.
pub(crate) fn z_const(cx: &Cx<'_>, e: u32) -> R<bool> {
    let mut stack = vec![e];
    while let Some(cur) = stack.pop() {
        match node(cx, cur)? {
            Expr::Repl { a, count, .. } if *count > 0 => stack.push(*a),
            Expr::Concat { items, .. } if !items.is_empty() => stack.extend(items.iter()),
            Expr::Conv {
                kind: ConvKind::Keep,
                a,
                ty,
                span,
            } if ty_info(cx, *ty, span)?.four => stack.push(*a),
            _ => {
                let all_z = cval(cx, cur)?.is_some_and(|c| {
                    c.width > 0 && !any_set(&c.x) && (0..c.width).all(|i| word_get(&c.z, i))
                });
                if !all_z {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// The truth of expression `e` as a condition when it is constants joined by `&&` (the
/// conditions of `&&&`) and one of them has an x or z bit: a known 1 bit makes a constant
/// true, a constant with no known 1 bit and an x or z bit is x, and the conjunction is false
/// when a constant is 0, else x (false as a condition) when one is x (IEEE 1800-2023 12.4,
/// 11.4.7). `None` when an operand is not a constant or no operand has an x or z bit.
pub(crate) fn unknown_cond(cx: &Cx<'_>, e: u32) -> R<Option<bool>> {
    let mut stack = vec![e];
    let mut leaves = Vec::new();
    while let Some(cur) = stack.pop() {
        match node(cx, cur)? {
            Expr::Binary {
                op: BinOp::Land,
                a,
                b,
                ..
            } => {
                stack.push(*b);
                stack.push(*a);
            }
            _ => leaves.push(cur),
        }
    }
    let (mut any_xz, mut false_leaf, mut x_leaf) = (false, false, false);
    for l in leaves {
        let Some(c) = cval(cx, l)? else {
            return Ok(None);
        };
        let known_one =
            c.v.iter()
                .zip(&c.x)
                .zip(&c.z)
                .any(|((v, x), z)| v & !x & !z != 0);
        any_xz |= c.has_xz();
        if known_one {
            continue;
        }
        if c.has_xz() {
            x_leaf = true;
        } else {
            false_leaf = true;
        }
    }
    Ok(if any_xz {
        Some(!false_leaf && !x_leaf)
    } else {
        None
    })
}

fn has_xz(cx: &Cx<'_>, e: u32) -> R<bool> {
    Ok(cval(cx, e)?.is_some_and(|c| c.has_xz()))
}

/// For `==` and `!=`: the operand that is not a constant with x or z bits, and the constant,
/// when one operand is such a constant.
fn xz_operand(cx: &Cx<'_>, a: u32, b: u32) -> R<Option<(u32, u32)>> {
    Ok(if has_xz(cx, b)? {
        Some((a, b))
    } else if has_xz(cx, a)? {
        Some((b, a))
    } else {
        None
    })
}

// ----- selects -----

/// Where a select starts.
#[derive(Clone, Copy)]
enum Start {
    /// The first element index when it is a constant; `None` when it has x bits.
    Const(Option<i128>),
    /// The start expression; the first element is its value plus `Sel::delta`.
    Dyn(u32),
}

/// The geometry of an element select, a range select or an indexed part select.
struct Sel<'a> {
    base: u32,
    start: Start,
    /// The number of elements.
    n: u32,
    /// The width of an element.
    elem: u32,
    left: i32,
    right: i32,
    /// The first element is `start + delta`.
    delta: i128,
    ty: u32,
    /// The geometry of the dimension when the base is an unpacked array. `left` and `right`
    /// are then swapped, because the first leaf of an unpacked array is the lowest bits (the
    /// left bound), the other way round from a packed dimension.
    arr: Option<Geom>,
    span: &'a Span,
}

fn sel_of<'a>(cx: &Cx<'_>, e: &'a Expr) -> R<Option<Sel<'a>>> {
    Ok(Some(match e {
        Expr::Index {
            base,
            index,
            left,
            right,
            elem,
            ty,
            span,
        } => {
            let arr = unpacked_dim(cx, *base, span)?;
            let (left, right, elem) = match &arr {
                Some(g) => (g.right, g.left, g.ew),
                None => (*left, *right, *elem),
            };
            Sel {
                base: *base,
                start: start_of(cx, *index, 0)?,
                n: 1,
                elem,
                left,
                right,
                delta: 0,
                ty: *ty,
                arr,
                span,
            }
        }
        Expr::Range {
            base,
            msb,
            lsb,
            left,
            right,
            elem,
            ty,
            span,
        } => {
            // A slice of an unpacked array takes its geometry from the array type, like an
            // element select; the first leaf is the left bound.
            let arr = if is_bits(cx, *base) {
                None
            } else {
                match unpacked_dim(cx, *base, span)? {
                    Some(g) => Some(g),
                    None => return Ok(None),
                }
            };
            let (left, right, elem) = match &arr {
                Some(g) => (g.right, g.left, g.ew),
                None => (*left, *right, *elem),
            };
            let n = (i128::from(*msb) - i128::from(*lsb)).unsigned_abs() + 1;
            Sel {
                base: *base,
                start: Start::Const(Some(i128::from((*msb).min(*lsb)))),
                n: u32::try_from(n)
                    .map_err(|_| err(cx, RANGE_SELECT, span, "the range select is too wide"))?,
                elem,
                left,
                right,
                delta: 0,
                ty: *ty,
                arr,
                span,
            }
        }
        Expr::Part {
            base,
            start,
            width: n,
            dir,
            left,
            right,
            elem,
            ty,
            span,
        } => {
            if !is_bits(cx, *base) {
                return Ok(None);
            }
            let delta = match dir {
                PartDir::Up => 0,
                PartDir::Down => -(i128::from(*n) - 1),
            };
            Sel {
                base: *base,
                start: start_of(cx, *start, delta)?,
                n: *n,
                elem: *elem,
                left: *left,
                right: *right,
                delta,
                ty: *ty,
                arr: None,
                span,
            }
        }
        _ => return Ok(None),
    }))
}

fn start_of(cx: &Cx<'_>, start: u32, delta: i128) -> R<Start> {
    Ok(match cval(cx, start)? {
        Some(c) if c.has_xz() => Start::Const(None),
        Some(c) => Start::Const(Some(c.as_int() + delta)),
        // A start that is constant once the constants of the loop variables are known.
        None => match support::kval(cx, start)? {
            Some(k) => Start::Const(Some(k.as_int() + delta)),
            None => Start::Dyn(start),
        },
    })
}

/// For a constant first index: where the elements that are in range sit, as
/// `(position in the result, low bit in the base, length)`, all in bits; `None` when no
/// element is in range.
fn const_seg(first: i128, n: u32, elem: u32, left: i32, right: i32) -> Option<(u64, u64, u64)> {
    let (lo_b, hi_b) = (i128::from(left.min(right)), i128::from(left.max(right)));
    let last = first + i128::from(n) - 1;
    let (kv_lo, kv_hi) = (first.max(lo_b), last.min(hi_b));
    if kv_lo > kv_hi {
        return None;
    }
    let el = i128::from(elem);
    let (pos, base) = if left >= right {
        ((kv_lo - first) * el, (kv_lo - i128::from(right)) * el)
    } else {
        ((last - kv_hi) * el, (i128::from(right) - kv_hi) * el)
    };
    Some((
        u64::try_from(pos).ok()?,
        u64::try_from(base).ok()?,
        u64::try_from((kv_hi - kv_lo + 1) * el).ok()?,
    ))
}

/// A read of a variable that the selects of expression `i` narrow to constant bits.
struct Window {
    var: u32,
    lo: u64,
}

/// Whether the chain of selects `i` ends at the name of a memory: its reads are ports, and no
/// window of a value.
fn reads_memory(cx: &Cx<'_>, mut at: u32) -> bool {
    while let Ok(e) = node(cx, at) {
        match e {
            Expr::Ref { var, .. } => return cx.mems.has(*var),
            Expr::Index { base, .. }
            | Expr::Range { base, .. }
            | Expr::Part { base, .. }
            | Expr::Member { base, .. }
            | Expr::Field { base, .. } => at = *base,
            _ => return false,
        }
    }
    false
}

/// The variable, lowest bit, width and signedness of a select that follows member, field and
/// constant selects down to a variable.
pub(crate) fn static_window(cx: &Cx<'_>, i: u32) -> R<Option<(u32, u32, u32, bool)>> {
    if !matches!(
        node(cx, i)?,
        Expr::Field { .. }
            | Expr::Member { .. }
            | Expr::Index { .. }
            | Expr::Range { .. }
            | Expr::Part { .. }
    ) || !is_bits(cx, i)
    {
        return Ok(None);
    }
    let t = ty_of(cx, i)?;
    let Some(w) = window(cx, i)? else {
        return Ok(None);
    };
    Ok(u32::try_from(w.lo)
        .ok()
        .map(|lo| (w.var, lo, t.width, t.signed)))
}

/// Follows member selects, field selects and constant, fully in-range selects down to a
/// variable.
fn window(cx: &Cx<'_>, i: u32) -> R<Option<Window>> {
    let mut cur = i;
    let mut lo = 0u64;
    loop {
        let e = node(cx, cur)?;
        match e {
            Expr::Ref { var, .. } => return Ok(Some(Window { var: *var, lo })),
            Expr::Member { base, lo: l, .. } => {
                if !is_bits(cx, *base) {
                    return Ok(None);
                }
                lo += u64::from(*l);
                cur = *base;
            }
            Expr::Field {
                base, index, span, ..
            } => {
                let off = field_offset(cx, *base, *index, span)?;
                lo += off;
                cur = *base;
            }
            Expr::Index { .. } | Expr::Range { .. } | Expr::Part { .. } => {
                let Some(s) = sel_of(cx, e)? else {
                    return Ok(None);
                };
                let Start::Const(Some(first)) = s.start else {
                    return Ok(None);
                };
                let full = u64::from(s.n) * u64::from(s.elem);
                match const_seg(first, s.n, s.elem, s.left, s.right) {
                    Some((0, base, len)) if len == full => {
                        lo += base;
                        cur = s.base;
                    }
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        }
    }
}

/// The bit offset of field `index` in the struct value `base`.
fn field_offset(cx: &Cx<'_>, base: u32, index: u32, span: &Span) -> R<u64> {
    let t = expr_ty(node(cx, base)?);
    cx.layouts
        .field_offset(cx.ex, t, index)
        .filter(|o| *o <= u64::from(craft_word::MAX_WIDTH))
        .ok_or_else(|| range_err(cx, span))
}

fn range_err(cx: &Cx<'_>, span: &Span) -> Diagnostic {
    err(
        cx,
        RANGE_SELECT,
        span,
        "the select does not fit the value it selects from",
    )
}

/// The number of bits of `v`.
fn bit_len(v: u64) -> u32 {
    64 - v.leading_zeros()
}

/// A select of a value that is not a window of a variable: the base is `args[0]`, and a
/// computed start is `args[1]`.
#[allow(clippy::too_many_lines, reason = "one path per kind of start")]
fn build_select(cx: &mut Cx<'_>, s: &Sel<'_>, args: &[ValueId]) -> R<ValueId> {
    let span = s.span;
    let t = ty_info(cx, s.ty, span)?;
    let base = args[0];
    let b_w = width(cx, base);
    let n_bits = u64::from(s.n) * u64::from(s.elem);
    let n_w = u32::try_from(n_bits).map_err(|_| range_err(cx, span))?;
    let first = match s.start {
        Start::Const(None) => return unknown(cx, t, n_w, span),
        Start::Const(Some(f)) => f,
        Start::Dyn(_) => 0,
    };
    if let Start::Const(_) = s.start {
        let Some((pos, low, len)) = const_seg(first, s.n, s.elem, s.left, s.right) else {
            return unknown(cx, t, n_w, span);
        };
        if low + len > u64::from(b_w) || pos + len > n_bits {
            return Err(range_err(cx, span));
        }
        let (pos, low, len) = (
            u32::try_from(pos).map_err(|_| range_err(cx, span))?,
            u32::try_from(low).map_err(|_| range_err(cx, span))?,
            u32::try_from(len).map_err(|_| range_err(cx, span))?,
        );
        let mut parts = Vec::new();
        if pos + len < n_w {
            parts.push(unknown(cx, t, n_w - pos - len, span)?);
        }
        parts.push(extract(cx, base, low, len, span)?);
        if pos > 0 {
            parts.push(unknown(cx, t, pos, span)?);
        }
        return concat(cx, &parts, span);
    }
    // A computed start. The value is padded by the elements that a partly out-of-range
    // select reads, shifted right by the offset of the first element, and cut to the
    // result. A start outside the window of valid starts gives the pad.
    let st = args[1];
    let st_ty = {
        let Start::Dyn(i) = s.start else {
            return Err(range_err(cx, span));
        };
        ty_of(cx, i)?
    };
    let ws = width(cx, st);
    let pad_w =
        u32::try_from((u64::from(s.n) - 1) * u64::from(s.elem)).map_err(|_| range_err(cx, span))?;
    let padded = if pad_w > 0 {
        let hi = unknown(cx, t, pad_w, span)?;
        let lo = unknown(cx, t, pad_w, span)?;
        concat(cx, &[hi, base, lo], span)?
    } else {
        base
    };
    let (lo_b, hi_b) = (
        i128::from(s.left.min(s.right)),
        i128::from(s.left.max(s.right)),
    );
    let n1 = i128::from(s.n) - 1;
    let (lo_w, hi_w) = (lo_b - n1 - s.delta, hi_b - s.delta);
    let need = 128 - lo_w.unsigned_abs().max(hi_w.unsigned_abs()).leading_zeros() + 2;
    let wc = (ws + 1).max(need);
    let s_ext = resize_at(cx, st, wc, st_ty.signed, span)?;
    let mut conds = Vec::new();
    if st_ty.signed || lo_w > 0 {
        let k = int_const(cx, wc, lo_w, span)?;
        conds.push(icmp(cx, Pred::Sge, s_ext, k, span)?);
    }
    let k = int_const(cx, wc, hi_w, span)?;
    conds.push(icmp(cx, Pred::Sle, s_ext, k, span)?);
    let inwin = and_all(cx, &conds, span)?;
    // The offset in elements is exact in `wp` bits, so a start outside the window gives an
    // offset at or above the number of elements (a negative one is a huge unsigned number):
    // the select reads past the value and the op gives `undef` there.
    let wp = bit_len(u64::from(b_w) + 2 * n_bits + 2).max(wc) + 2 + bit_len(u64::from(s.elem));
    let t_s = resize_at(cx, st, wp, st_ty.signed, span)?;
    let off = if s.left >= s.right {
        let k = s.delta - i128::from(s.right) + n1;
        if k == 0 {
            t_s
        } else {
            let kc = int_const(cx, wp, k, span)?;
            nary(cx, OpKind::Add, &[t_s, kc], span)?
        }
    } else {
        let kc = int_const(cx, wp, i128::from(s.right) - s.delta, span)?;
        nary(cx, OpKind::Sub, &[kc, t_s], span)?
    };
    // A select of one element of a packed array: the array of its elements and the element
    // `off`; the index is at or above the number of elements outside the window, and the read
    // is `undef` there (the guard below is for two-state types).
    if s.elem > 1 && s.n == 1 {
        let count = b_w / s.elem;
        let ty = craft_word::Ty::array(count, s.elem).ok_or_else(|| range_err(cx, span))?;
        if count * s.elem != b_w {
            return Err(range_err(cx, span));
        }
        let arr = array_of(cx, base, ty, span)?;
        let picked = emit(cx, OpSpec::ArrayGet { a: arr, i: off }, span)?;
        return guarded(cx, t, inwin, picked, n_w, span);
    }
    // Any other select with a computed start: the bits of the padded value from the start.
    let start = if s.elem > 1 {
        let k = int_const(cx, wp, i128::from(s.elem), span)?;
        nary(cx, OpKind::Mul, &[off, k], span)?
    } else {
        off
    };
    let picked = emit(
        cx,
        OpSpec::Shiftx {
            a: padded,
            start,
            width: n_w,
        },
        span,
    )?;
    guarded(cx, t, inwin, picked, n_w, span)
}

/// `picked` where the start is in the window; a two-state type reads 0 outside it (IEEE 1800-2023
/// 11.5.1), a four-state one `undef`, which the op already gives.
fn guarded(
    cx: &mut Cx<'_>,
    t: Ty,
    inwin: ValueId,
    picked: ValueId,
    w: u32,
    span: &Span,
) -> R<ValueId> {
    if t.four {
        cx.x_reads += 1;
        return Ok(picked);
    }
    let zero = int_const(cx, w, 0, span)?;
    mux(cx, inwin, picked, zero, span)
}

pub(super) fn and_all(cx: &mut Cx<'_>, conds: &[ValueId], span: &Span) -> R<ValueId> {
    match conds {
        [one] => Ok(*one),
        _ => nary(cx, OpKind::And, conds, span),
    }
}

// ----- shifts and powers -----

/// `kind` (`shl`, `shru` or `shrs`) of `a` by `amt`, an unsigned amount of any width. An
/// amount at or above the width of `a` shifts everything out; for a wider amount the high
/// bits are tested here, because the op takes an amount of the width of `a`.
fn shift(cx: &mut Cx<'_>, kind: OpKind, a: ValueId, amt: ValueId, span: &Span) -> R<ValueId> {
    let (wa, wb) = (width(cx, a), width(cx, amt));
    if wb <= wa {
        let amt = resize_at(cx, amt, wa, false, span)?;
        return nary(cx, kind, &[a, amt], span);
    }
    let low = extract(cx, amt, 0, wa, span)?;
    let high = extract(cx, amt, wa, wb - wa, span)?;
    let big = truth_at(cx, high, span)?;
    let shifted = nary(cx, kind, &[a, low], span)?;
    let fill = if kind == OpKind::ShrS {
        let msb = extract(cx, a, wa - 1, 1, span)?;
        if wa == 1 {
            msb
        } else {
            emit(cx, OpSpec::Replicate { a: msb, count: wa }, span)?
        }
    } else {
        int_const(cx, wa, 0, span)?
    };
    mux(cx, big, fill, shifted, span)
}

/// Whether expression `a` is the constant 2 with no x or z bits.
fn is_const_two(cx: &Cx<'_>, a: u32) -> R<bool> {
    Ok(cval(cx, a)?.is_some_and(|c| {
        !c.has_xz()
            && c.width >= 2
            && c.v.first() == Some(&2)
            && c.v.iter().skip(1).all(|w| *w == 0)
    }))
}

/// `a ** n` for a constant exponent (11.4.3, Table 11-4).
/// `t` is the result type, with the signedness of the base.
fn pow_const(cx: &mut Cx<'_>, a: ValueId, c: &CVal, t: Ty, span: &Span) -> R<ValueId> {
    let w = width(cx, a);
    let neg = c.signed && word_get(&c.v, c.width - 1);
    if !neg {
        let sig = (0..c.width)
            .rev()
            .find(|i| word_get(&c.v, *i))
            .map_or(0, |i| i + 1);
        if sig > 64 {
            return Err(err(
                cx,
                RTL0224,
                span,
                format!("the constant exponent of `**` needs {sig} bits; at most 64 are lowered"),
            ));
        }
        let mut n = u64::from(c.v.first().copied().unwrap_or(0))
            | u64::from(c.v.get(1).copied().unwrap_or(0)) << 32;
        if n == 0 {
            return int_const(cx, w, 1, span);
        }
        // A constant base is a constant power, modulo `2^w`.
        if let Some((cw, base)) = support::const_cone(cx, a)
            && cw == w
            && w <= 128
        {
            let m = if w == 128 {
                u128::MAX
            } else {
                (1u128 << w) - 1
            };
            let (mut r, mut sq, mut k) = (1u128, base, n);
            while k > 0 {
                if k & 1 == 1 {
                    r = r.wrapping_mul(sq) & m;
                }
                sq = sq.wrapping_mul(sq) & m;
                k >>= 1;
            }
            return int_const(cx, w, (r & m).cast_signed(), span);
        }
        // Square and multiply, Knuth, TAOCP vol. 2, 4.6.3.
        let (mut result, mut sq) = (None, a);
        while n > 0 {
            if n & 1 == 1 {
                result = Some(match result {
                    None => sq,
                    Some(r) => nary(cx, OpKind::Mul, &[r, sq], span)?,
                });
            }
            n >>= 1;
            if n > 0 {
                sq = nary(cx, OpKind::Mul, &[sq, sq], span)?;
            }
        }
        return result.ok_or_else(|| range_err(cx, span));
    }
    pow_negative(cx, a, Parity::Const(word_get(&c.v, 0)), t, span)
}

/// The parity of a negative exponent: known, or a one-bit value (1 for odd).
#[derive(Clone, Copy)]
enum Parity {
    Const(bool),
    Value(ValueId),
}

/// `a ** n` for a negative exponent `n` (11.4.3, Table 11-4): base 0 is x, base 1 is 1, base
/// -1 is -1 for an odd `n` and 1 for an even one, and every other base is 0. The base -1
/// exists only for a signed base.
fn pow_negative(cx: &mut Cx<'_>, a: ValueId, odd: Parity, t: Ty, span: &Span) -> R<ValueId> {
    let w = width(cx, a);
    let zero = int_const(cx, w, 0, span)?;
    let one = int_const(cx, w, 1, span)?;
    let mut r = zero;
    if t.signed {
        let m1 = int_const(cx, w, -1, span)?;
        let is_m1 = icmp(cx, Pred::Eq, a, m1, span)?;
        let val = match odd {
            Parity::Const(true) => m1,
            Parity::Const(false) => one,
            Parity::Value(p) => mux(cx, p, m1, one, span)?,
        };
        r = mux(cx, is_m1, val, r, span)?;
    }
    if !(t.signed && w == 1) {
        let is1 = icmp(cx, Pred::Eq, a, one, span)?;
        r = mux(cx, is1, one, r, span)?;
    }
    let is0 = icmp(cx, Pred::Eq, a, zero, span)?;
    let x = unknown(cx, t, w, span)?;
    mux(cx, is0, x, r, span)
}

/// The first exponent bit `k` from which `a^(2^k) mod 2^w` is `a[0]` for every `w`-bit base:
/// an even base has `2^k >= w` factors of two, and an odd base is 1 modulo `2^(k+2)`, which
/// is `2^w` for `k + 2 >= w` (the odd part is the subgroup of exponent `2^(w-2)`). So
/// `K = max(w - 2, ceil(log2 w))`.
fn pow_collapse_bit(w: u32) -> u32 {
    w.saturating_sub(2)
        .max(w.next_power_of_two().trailing_zeros())
}

/// `a ** e` for a computed exponent `e`, self-determined, signed when `signed`. `two` says
/// that the base is the constant 2.
///
/// An exponent that is a constant after the ops above it fold is lowered as a constant
/// exponent. Base 2 with a signed exponent is `sign ? 0 : 1 << e` (Table 11-4: base 2 with a
/// negative exponent is 0). Otherwise the value is the product over the magnitude bits `k` of
/// the exponent of `e[k] ? a^(2^k) : 1`, the squares made by repeated squaring (Knuth,
/// TAOCP vol. 2, 4.6.3). From `K = pow_collapse_bit(w)` up, `a^(2^k)` is `a[0]` modulo `2^w`,
/// so the bits from `K` up are one term, `(any of them) ? a[0] : 1`: at most `2K - 1`
/// multipliers of the width of the base for an exponent of any width. A signed exponent with
/// the sign bit set is the negative case of the table. Zero-extensions above the exponent are
/// dropped (the value is then unsigned); sign extensions are kept.
fn pow_computed(
    cx: &mut Cx<'_>,
    a: ValueId,
    e: ValueId,
    (signed, two): (bool, bool),
    t: Ty,
    span: &Span,
) -> R<ValueId> {
    let ew = width(cx, e);
    if let Some((cw, v)) = support::const_cone(cx, e)
        && cw == ew
    {
        let n = ew.div_ceil(32) as usize;
        let words: Vec<u32> = (0..n)
            .map(|i| u32::try_from((v >> (32 * i)) & 0xffff_ffff).unwrap_or(0))
            .collect();
        let c = CVal {
            width: ew,
            signed,
            v: words,
            x: vec![0; n],
            z: vec![0; n],
        };
        return pow_const(cx, a, &c, t, span);
    }
    let w = width(cx, a);
    let one = int_const(cx, w, 1, span)?;
    if two && signed {
        let sign = extract(cx, e, ew - 1, 1, span)?;
        let zero = int_const(cx, w, 0, span)?;
        let sh = shift(cx, OpKind::Shl, one, e, span)?;
        return mux(cx, sign, zero, sh, span);
    }
    let (mut src, mut sg) = (e, signed);
    while cx.ir.op_kind(cx.ir.value_op(src)) == OpKind::Zext {
        let Some(inner) = cx.ir.op_args(cx.ir.value_op(src)).first().copied() else {
            break;
        };
        src = inner;
        sg = false;
    }
    let bits = width(cx, src);
    let mag = if sg { bits - 1 } else { bits };
    let k_max = pow_collapse_bit(w);
    let low = mag.min(k_max);
    let mut result: Option<ValueId> = None;
    let mut sq = a;
    for k in 0..low {
        let bit = extract(cx, src, k, 1, span)?;
        let term = mux(cx, bit, sq, one, span)?;
        result = Some(match result {
            None => term,
            Some(r) => nary(cx, OpKind::Mul, &[r, term], span)?,
        });
        if k + 1 < low {
            sq = nary(cx, OpKind::Mul, &[sq, sq], span)?;
        }
    }
    if mag > k_max {
        let hi = extract(cx, src, k_max, mag - k_max, span)?;
        let any = truth_at(cx, hi, span)?;
        let a0 = extract(cx, a, 0, 1, span)?;
        let a0 = resize_at(cx, a0, w, false, span)?;
        let term = mux(cx, any, a0, one, span)?;
        result = Some(match result {
            None => term,
            Some(r) => nary(cx, OpKind::Mul, &[r, term], span)?,
        });
    }
    let pos = result.unwrap_or(one);
    if !sg {
        return Ok(pos);
    }
    let sign = extract(cx, src, bits - 1, 1, span)?;
    let odd = extract(cx, src, 0, 1, span)?;
    let neg = pow_negative(cx, a, Parity::Value(odd), t, span)?;
    mux(cx, sign, neg, pos, span)
}

// ----- sets and system functions -----

/// One item of `inside`, classified.
enum Item {
    /// A value that is compared for equality; the operand is the expression.
    Single(u32),
    /// A constant with x or z bits: those bits are wildcards.
    Wild(CVal),
    /// A range `lo` to `hi`; a bound written `$` is `None` and every value satisfies it.
    Range(Option<u32>, Option<u32>),
    /// A range with a bound that has x or z bits and no other bound that decides: the term
    /// is x.
    Unknown,
    /// A range of which one bound has x or z bits and the other is the expression `bound`
    /// (`low` says that it is the low bound): the compare with the x bound is x, and `0 && x`
    /// is 0 (IEEE 1800-2023 11.4.7, page 280), so the term is 0 where the known bound excludes
    /// the value and x elsewhere (our reading of 11.4.13).
    Half { low: bool, bound: u32 },
}

fn inside_items(cx: &Cx<'_>, items: &[InsideItem]) -> R<Vec<Item>> {
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        // A single value is two equal nodes (the format forbids one index twice).
        if let (Some(lo), Some(hi)) = (it.lo, it.hi)
            && same_tree(cx, lo, hi)
        {
            out.push(match cval(cx, lo)? {
                Some(c) if c.has_xz() => Item::Wild(c),
                _ => Item::Single(lo),
            });
            continue;
        }
        let bad = |b: Option<u32>| match b {
            Some(b) => has_xz(cx, b),
            None => Ok(false),
        };
        let (lo_bad, hi_bad) = (bad(it.lo)?, bad(it.hi)?);
        out.push(match (lo_bad, hi_bad, it.lo, it.hi) {
            (false, false, ..) => Item::Range(it.lo, it.hi),
            (true, false, _, Some(h)) => Item::Half {
                low: false,
                bound: h,
            },
            (false, true, Some(l), _) => Item::Half {
                low: true,
                bound: l,
            },
            _ => Item::Unknown,
        });
    }
    Ok(out)
}

/// `a ==? c` (or `!=?`) where the x and z bits of the constant `c` are wildcards.
fn wild_compare(
    cx: &mut Cx<'_>,
    a: ValueId,
    a_signed: bool,
    c: &CVal,
    ne: bool,
    span: &Span,
) -> R<ValueId> {
    let w = width(cx, a).max(c.width);
    let sgn = a_signed && c.signed;
    let av = resize_at(cx, a, w, sgn, span)?;
    let c = c.resized(w, sgn, sgn);
    let pred = if ne { Pred::Ne } else { Pred::Eq };
    if !c.has_xz() {
        let bits = Bits::from_words(w, &c.v)?;
        let k = emit(cx, OpSpec::Const(&bits), span)?;
        return icmp(cx, pred, av, k, span);
    }
    let mut mask = vec![0u32; (w as usize).div_ceil(32)];
    let mut val = vec![0u32; mask.len()];
    for i in 0..w {
        if !word_get(&c.x, i) && !word_get(&c.z, i) {
            word_put(&mut mask, i, true);
            word_put(&mut val, i, word_get(&c.v, i));
        }
    }
    let mask_bits = Bits::from_words(w, &mask)?;
    let val_bits = Bits::from_words(w, &val)?;
    let mk = emit(cx, OpSpec::Const(&mask_bits), span)?;
    let masked = nary(cx, OpKind::And, &[av, mk], span)?;
    let kv = emit(cx, OpSpec::Const(&val_bits), span)?;
    icmp(cx, pred, masked, kv, span)
}

/// The sum of the bits of `x` as a tree of `add`, in `bit_len(width)` bits.
fn count_ones(cx: &mut Cx<'_>, x: ValueId, span: &Span) -> R<(ValueId, u32)> {
    let w = width(cx, x);
    let cw = (32 - w.leading_zeros()).max(1);
    let mut level = Vec::new();
    for i in 0..w {
        let bit = extract(cx, x, i, 1, span)?;
        level.push(resize_at(cx, bit, cw, false, span)?);
    }
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            next.push(match pair {
                [a, b] => nary(cx, OpKind::Add, &[*a, *b], span)?,
                [a] => *a,
                _ => return Err(range_err(cx, span)),
            });
        }
        level = next;
    }
    let sum = level.first().copied().ok_or_else(|| range_err(cx, span))?;
    Ok((sum, cw))
}

// ----- the walk -----

enum Plan {
    /// The node needs no operand: its value is made.
    Leaf(ValueId),
    /// The node is a read of bits of a variable, through [`Reads`].
    Read(ValueId),
    /// The operands to lower first, in order.
    Kids(Vec<u32>),
}

/// The bits that the chain of selects `i` can read of the constant window at its root; `None`
/// when the root is no variable. A select of more than one element with a computed start, or one
/// that sticks out of its base, counts as all of the base.
fn picks(cx: &Cx<'_>, i: u32) -> R<Option<Picks>> {
    let e = node(cx, i)?;
    let mut p = Picks {
        lo: 0,
        width: flat_info(cx, expr_ty(e), span_of(e))?.width,
        levels: Vec::new(),
    };
    let mut cur = i;
    loop {
        if cur != i && window(cx, cur)?.is_some() {
            return Ok(Some(p));
        }
        let e = node(cx, cur)?;
        cur = match e {
            Expr::Member { base, lo, .. } => {
                p.lo = p.lo.saturating_add(*lo);
                *base
            }
            Expr::Field {
                base, index, span, ..
            } => {
                let at = u32::try_from(field_offset(cx, *base, *index, span)?)
                    .map_err(|_| range_err(cx, span))?;
                p.lo = p.lo.saturating_add(at);
                *base
            }
            _ => {
                let Some(s) = sel_of(cx, e)? else {
                    return Ok(None);
                };
                let count = s.left.abs_diff(s.right).saturating_add(1);
                let inside = match s.start {
                    Start::Const(Some(first)) => {
                        match const_seg(first, s.n, s.elem, s.left, s.right) {
                            Some((0, at, len)) if len == u64::from(s.n) * u64::from(s.elem) => {
                                u32::try_from(at).ok().map(|at| (at, None))
                            }
                            _ => None,
                        }
                    }
                    Start::Dyn(_) if s.n == 1 => Some((0, Some((count, s.elem)))),
                    Start::Const(None) | Start::Dyn(_) => None,
                };
                if let Some((at, level)) = inside {
                    p.lo = p.lo.saturating_add(at);
                    p.levels.extend(level);
                } else {
                    p = Picks {
                        lo: 0,
                        width: count.saturating_mul(s.elem),
                        levels: Vec::new(),
                    };
                }
                s.base
            }
        };
    }
}

/// Lowers expression `e` of the module of `cx`, reading variables through `rd`.
///
/// # Errors
/// `RTL0201` for a z bit, `RTL0213` for an operand that must be constant, `RTL0223` for a form
/// that is not a packed value, `RTL0224` for a constant exponent that is too large, `RTL0302`
/// for a construct that is not supported, `RTL0303` when the table disagrees with a record, and
/// the codes of the Word IR when an op does not fit.
pub(crate) fn expr(cx: &mut Cx<'_>, rd: &mut dyn Reads, e: u32) -> R<ValueId> {
    enum Step {
        Enter(u32),
        Exit(u32, usize),
    }
    // A reader that an earlier failed call left a flag in starts clean.
    rd.unknown();
    let mut steps = vec![Step::Enter(e)];
    let mut vals: Vec<ValueId> = Vec::new();
    // Whether each value may be x: an `undef` or a division by zero is in its cone.
    let mut maybe_x: Vec<bool> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Enter(i) => {
                let before = (cx.ir.op_count(), cx.x_reads);
                match plan(cx, rd, i)? {
                    Plan::Leaf(v) => {
                        vals.push(v);
                        maybe_x.push(made_undef(cx, before));
                    }
                    // The ops that a read makes may be placeholders, which are `undef` ops
                    // that are not unknown values, so the reader says whether the bits are.
                    Plan::Read(v) => {
                        vals.push(v);
                        maybe_x.push(rd.unknown());
                    }
                    Plan::Kids(kids) => {
                        steps.push(Step::Exit(i, kids.len()));
                        steps.extend(kids.into_iter().rev().map(Step::Enter));
                    }
                }
            }
            Step::Exit(i, n) => {
                let at = vals
                    .len()
                    .checked_sub(n)
                    .ok_or_else(|| Diagnostic::new(RTL0252, "the operand stack is short"))?;
                let args = vals.split_off(at);
                let arg_x = maybe_x.split_off(at);
                let before = (cx.ir.op_count(), cx.x_reads);
                let mut zero_div = false;
                let v = build(cx, i, &args, arg_x.iter().any(|x| *x), &mut zero_div)?;
                vals.push(v);
                maybe_x.push(arg_x.contains(&true) || zero_div || made_undef(cx, before));
            }
        }
    }
    vals.pop()
        .ok_or_else(|| Diagnostic::new(RTL0252, "the expression gave no value"))
}

/// Whether an op that `build` or `plan` made, from op `before` on, is an `undef`, or a read of
/// a four-state value that may be out of range was built.
fn made_undef(cx: &Cx<'_>, before: (u32, u32)) -> bool {
    cx.x_reads != before.1
        || (before.0..cx.ir.op_count())
            .any(|o| cx.ir.op_kind(craft_word::OpId::new(o)) == OpKind::Undef)
}

/// The error of a construct record that an `unsupported` expression points to.
fn unsupported(cx: &Cx<'_>, use_: u32) -> Diagnostic {
    match usize::try_from(use_)
        .ok()
        .and_then(|i| cx.ex.constructs.get(i))
    {
        Some(u) => needed_error(cx.ex, &u.context, &u.name, location(cx.ex, &u.span)),
        None => Diagnostic::new(
            RTL0252,
            format!("construct record {use_} is not in the exchange"),
        ),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per kind of expression")]
fn plan(cx: &mut Cx<'_>, rd: &mut dyn Reads, i: u32) -> R<Plan> {
    let e = node(cx, i)?;
    Ok(match e {
        Expr::Const {
            value,
            x,
            z,
            ty,
            span,
        } => {
            let t = ty_info(cx, *ty, span)?;
            // In a two-state type the x and z bits are 0 (IEEE 1800-2023 6.11.2).
            let (x, z) = if t.four {
                (x.as_str(), z.as_str())
            } else {
                ("0", "0")
            };
            Plan::Leaf(konst(cx, value, x, z, t.width, span)?)
        }
        Expr::Ref { var, ty, span } => {
            let t = flat_info(cx, *ty, span)?;
            Plan::Read(rd.read(cx, *var, 0, t.width, span)?)
        }
        Expr::Conv { a, span, .. } => match cval(cx, i)? {
            // A conversion of a constant is a constant; x and z bits become 0 in a two-state
            // type.
            Some(c) => Plan::Leaf(emit_words(cx, &c.v, &c.x, &c.z, c.width, span)?),
            None => Plan::Kids(vec![*a]),
        },
        Expr::Unary { a, .. } | Expr::Repl { a, .. } | Expr::Reorder { a, .. } => {
            Plan::Kids(vec![*a])
        }
        Expr::Binary { op, a, b, span, .. } => bin_plan(cx, *op, *a, *b, span)?,
        // A constant condition without x or z bits takes one operand and the other is not
        // lowered, so a read in the operand that is never selected makes no path (IEEE
        // 1800-2023 11.4.11).
        Expr::Cond { c, a, b, .. } => match support::taken_arm(cx, *c, *a, *b) {
            Some(arm) => Plan::Kids(vec![arm]),
            None => Plan::Kids(vec![*c, *a, *b]),
        },
        Expr::Inside { a, items, .. } => {
            let mut kids = vec![*a];
            for it in inside_items(cx, items)? {
                match it {
                    Item::Single(v) => kids.push(v),
                    Item::Range(l, h) => kids.extend(l.into_iter().chain(h)),
                    Item::Half { bound, .. } => kids.push(bound),
                    Item::Wild(_) | Item::Unknown => {}
                }
            }
            Plan::Kids(kids)
        }
        Expr::Concat { items, .. } | Expr::Pattern { items, .. } => Plan::Kids(items.clone()),
        Expr::Index { .. }
        | Expr::Range { .. }
        | Expr::Part { .. }
        | Expr::Member { .. }
        | Expr::Field { .. } => select_plan(cx, rd, i, e)?,
        Expr::Sys {
            name, args, span, ..
        } => match name.as_str() {
            n if SYS_NAMES.contains(&n) => {
                if args.len() != 1 {
                    return Err(err(
                        cx,
                        CALL_ARGS,
                        span,
                        format!("`{name}` takes 1 argument, not {}", args.len()),
                    ));
                }
                Plan::Kids(args.clone())
            }
            _ => {
                return Err(err(
                    cx,
                    SYS_NAME,
                    span,
                    format!("`{name}` is not a system function of the exchange"),
                ));
            }
        },
        Expr::Call { span, .. } => match rd.effect(i) {
            Some(v) => Plan::Leaf(v),
            None => {
                return Err(err(
                    cx,
                    RTL0223,
                    span,
                    "a subroutine call is not a value here",
                ));
            }
        },
        Expr::Assign { span, .. } => match rd.effect(i) {
            Some(v) => Plan::Leaf(v),
            None => {
                return Err(err(cx, RTL0223, span, "an assignment is not a value here"));
            }
        },
        Expr::Unsupported { use_, .. } => return Err(unsupported(cx, *use_)),
    })
}

fn select_plan(cx: &mut Cx<'_>, rd: &mut dyn Reads, i: u32, e: &Expr) -> R<Plan> {
    let span = span_of(e);
    // The read of an element of a memory is a `read_port`: only the index is lowered first.
    if let Expr::Index { base, .. } = e
        && super::memory::of_ref(cx, *base).is_some()
    {
        let Some(s) = sel_of(cx, e)? else {
            return Err(range_err(cx, span));
        };
        return Ok(Plan::Kids(match s.start {
            Start::Dyn(x) => vec![x],
            Start::Const(_) => Vec::new(),
        }));
    }
    if !reads_memory(cx, i)
        && let Some(w) = window(cx, i)?
    {
        let t = flat_info(cx, expr_ty(e), span)?;
        let lo = u32::try_from(w.lo).map_err(|_| range_err(cx, span))?;
        let var_w = cx
            .md
            .vars
            .get(w.var as usize)
            .and_then(|v| flat_info(cx, v.ty, span).ok())
            .map_or(0, |t| t.width);
        if u64::from(lo) + u64::from(t.width) > u64::from(var_w) {
            return Err(range_err(cx, span));
        }
        return Ok(Plan::Read(rd.read(cx, w.var, lo, t.width, span)?));
    }
    // The base is lowered first, so the next read is the one at the root of this chain.
    if rd.wants_picks()
        && let Some(p) = picks(cx, i)?
    {
        rd.picks(p);
    }
    if let Expr::Member { base, .. } | Expr::Field { base, .. } = e {
        return Ok(Plan::Kids(vec![*base]));
    }
    let Some(s) = sel_of(cx, e)? else {
        return Err(range_err(cx, span));
    };
    Ok(Plan::Kids(match s.start {
        Start::Dyn(x) => vec![s.base, x],
        Start::Const(_) => vec![s.base],
    }))
}

fn bin_plan(cx: &Cx<'_>, op: BinOp, a: u32, b: u32, span: &Span) -> R<Plan> {
    Ok(match op {
        BinOp::Ceq | BinOp::Cne => {
            let name = if op == BinOp::Ceq { "===" } else { "!==" };
            return Err(needed_error(
                cx.ex,
                "expression",
                name,
                location(cx.ex, span),
            ));
        }
        BinOp::Eq | BinOp::Ne => match xz_operand(cx, a, b)? {
            // Only the bits that the constant knows are compared.
            Some((value, _)) => Plan::Kids(vec![value]),
            None => Plan::Kids(vec![a, b]),
        },
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if has_xz(cx, a)? || has_xz(cx, b)? {
                // The result is x. It needs no value, so it is made when the node is built.
                Plan::Kids(Vec::new())
            } else {
                Plan::Kids(vec![a, b])
            }
        }
        BinOp::Weq | BinOp::Wne => {
            if cval(cx, b)?.is_none() {
                let tok = if op == BinOp::Weq { "==?" } else { "!=?" };
                return Err(err(
                    cx,
                    RTL0213,
                    span,
                    format!("the right operand of `{tok}` must be a constant"),
                ));
            }
            Plan::Kids(vec![a])
        }
        BinOp::Pow => match cval(cx, b)? {
            Some(c) if c.has_xz() => Plan::Kids(Vec::new()),
            Some(_) => Plan::Kids(vec![a]),
            None => {
                // Base 2 with an unsigned exponent is a shift of any width; every other
                // computed exponent needs both operands.
                if !ty_of(cx, b)?.signed && is_const_two(cx, a)? {
                    Plan::Kids(vec![b])
                } else {
                    Plan::Kids(vec![a, b])
                }
            }
        },
        _ => Plan::Kids(vec![a, b]),
    })
}

/// An assignment pattern of type `ty`: the items in declaration order are the leaves from the
/// lowest bits up.
///
/// # Errors
/// `RTL0106` when the number of items or the width of one is not that of the element or
/// field.
fn build_pattern(cx: &mut Cx<'_>, ty: u32, args: &[ValueId], span: &Span) -> R<ValueId> {
    let widths: Vec<u64> = match usize::try_from(ty).ok().and_then(|i| cx.ex.types.get(i)) {
        Some(Type::Array { elem, left, right }) => {
            let n = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
            if n != args.len() as u64 {
                return Err(err(
                    cx,
                    WIDTH_RULE,
                    span,
                    format!(
                        "an assignment pattern has {} items for an array of {n} elements",
                        args.len()
                    ),
                ));
            }
            vec![cx.layouts.storage(*elem).unwrap_or(0); args.len()]
        }
        Some(Type::Struct { fields }) => {
            if fields.len() != args.len() {
                return Err(err(
                    cx,
                    WIDTH_RULE,
                    span,
                    format!(
                        "an assignment pattern has {} items for a struct of {} fields",
                        args.len(),
                        fields.len()
                    ),
                ));
            }
            fields
                .iter()
                .map(|f| cx.layouts.storage(f.ty).unwrap_or(0))
                .collect()
        }
        _ => {
            return Err(err(
                cx,
                RTL0223,
                span,
                "an assignment pattern is not of an unpacked array or struct type",
            ));
        }
    };
    for (k, (a, w)) in args.iter().zip(&widths).enumerate() {
        if u64::from(width(cx, *a)) != *w {
            return Err(err(
                cx,
                WIDTH_RULE,
                span,
                format!(
                    "item {k} of an assignment pattern has {} bits and its element has {w}",
                    width(cx, *a)
                ),
            ));
        }
    }
    let rev: Vec<ValueId> = args.iter().rev().copied().collect();
    concat(cx, &rev, span)
}

#[allow(clippy::too_many_lines, reason = "one arm per kind of expression")]
fn build(
    cx: &mut Cx<'_>,
    i: u32,
    args: &[ValueId],
    arg_x: bool,
    zero_div: &mut bool,
) -> R<ValueId> {
    let e = node(cx, i)?;
    let span = span_of(e);
    match e {
        Expr::Unary { op, .. } => {
            let x = args[0];
            match op {
                UnaryOp::Plus => Ok(x),
                UnaryOp::Neg => nary(cx, OpKind::Neg, &[x], span),
                UnaryOp::Not => nary(cx, OpKind::Not, &[x], span),
                UnaryOp::AndR => nary(cx, OpKind::AndR, &[x], span),
                UnaryOp::OrR => nary(cx, OpKind::OrR, &[x], span),
                UnaryOp::XorR => nary(cx, OpKind::XorR, &[x], span),
                UnaryOp::NandR | UnaryOp::NorR | UnaryOp::XnorR => {
                    let kind = match op {
                        UnaryOp::NandR => OpKind::AndR,
                        UnaryOp::NorR => OpKind::OrR,
                        _ => OpKind::XorR,
                    };
                    let r = nary(cx, kind, &[x], span)?;
                    nary(cx, OpKind::Not, &[r], span)
                }
                UnaryOp::Lnot => {
                    let t = truth_at(cx, x, span)?;
                    nary(cx, OpKind::Not, &[t], span)
                }
            }
        }
        Expr::Binary { op, a, b, ty, .. } => {
            build_binary(cx, *op, (*a, *b), *ty, span, args, zero_div)
        }
        // A constant condition left the taken operand alone.
        Expr::Cond { .. } if args.len() == 1 => Ok(args[0]),
        Expr::Cond { .. } => {
            let sel = truth_at(cx, args[0], span)?;
            mux(cx, sel, args[1], args[2], span)
        }
        Expr::Inside { a, items, ty, .. } => build_inside(cx, *a, items, *ty, span, args),
        Expr::Concat { .. } => concat(cx, args, span),
        Expr::Repl { count, .. } => {
            if *count == 1 {
                Ok(args[0])
            } else {
                emit(
                    cx,
                    OpSpec::Replicate {
                        a: args[0],
                        count: *count,
                    },
                    span,
                )
            }
        }
        Expr::Reorder { block, .. } => reorder(cx, args[0], *block, span),
        Expr::Conv { kind, a, ty, .. } => {
            let from = ty_of(cx, *a)?;
            let to = ty_info(cx, *ty, span)?;
            if from.four && !to.four && arg_x {
                // The value stays a don't care; IEEE 1800-2023 6.11.2 says 0.
                let loc = location(cx.ex, span);
                cx.fold.use_unknown_two_state(loc);
            }
            match kind {
                ConvKind::Keep if width(cx, args[0]) == to.width => Ok(args[0]),
                _ => resize_at(cx, args[0], to.width, from.signed, span),
            }
        }
        Expr::Member { lo, width: w, .. } => extract(cx, args[0], *lo, *w, span),
        Expr::Index { .. } | Expr::Range { .. } | Expr::Part { .. } => {
            let Some(s) = sel_of(cx, e)? else {
                return Err(range_err(cx, span));
            };
            if let (Expr::Index { base, .. }, Some(g)) = (e, s.arr)
                && let Some((_, mem)) = super::memory::of_ref(cx, *base)
            {
                let handle = mem.handle;
                let idx = match s.start {
                    Start::Const(k) => Index::Const(k),
                    Start::Dyn(x) => Index::Dyn(args[0], ty_of(cx, x)?.signed),
                };
                return array::read_memory(cx, &g, handle, idx, span);
            }
            match s.arr {
                Some(g) if matches!(e, Expr::Range { .. }) => {
                    let Start::Const(Some(first)) = s.start else {
                        return Err(range_err(cx, span));
                    };
                    array::read_slice(cx, &g, (args[0], s.ty), (first, s.n), span)
                }
                Some(g) => {
                    let idx = match s.start {
                        Start::Const(k) => Index::Const(k),
                        Start::Dyn(x) => Index::Dyn(args[1], ty_of(cx, x)?.signed),
                    };
                    if matches!(idx, Index::Dyn(..))
                        && let Some((ty, at)) = table_root(cx, s.base)
                    {
                        array::warn_table(cx, ty, &at);
                    }
                    array::read_element(cx, &g, args[0], idx, span)
                }
                None => build_select(cx, &s, args),
            }
        }
        Expr::Field {
            base, index, ty, ..
        } => {
            let t = flat_info(cx, *ty, span)?;
            let off = field_offset(cx, *base, *index, span)?;
            let lo = u32::try_from(off).map_err(|_| range_err(cx, span))?;
            extract(cx, args[0], lo, t.width, span)
        }
        Expr::Pattern { ty, .. } => build_pattern(cx, *ty, args, span),
        Expr::Sys {
            name,
            ty,
            args: operands,
            ..
        } => {
            let t = ty_info(cx, *ty, span)?;
            let x = args[0];
            match name.as_str() {
                "$signed" | "$unsigned" => {
                    let from = ty_of(cx, operands.first().copied().unwrap_or(0))?;
                    resize_at(cx, x, t.width, from.signed, span)
                }
                "$countones" => {
                    let (sum, _) = count_ones(cx, x, span)?;
                    resize_at(cx, sum, t.width, false, span)
                }
                _ => {
                    let (sum, cw) = count_ones(cx, x, span)?;
                    let one = int_const(cx, cw, 1, span)?;
                    let pred = if name == "$onehot" {
                        Pred::Eq
                    } else {
                        Pred::Ule
                    };
                    let r = icmp(cx, pred, sum, one, span)?;
                    resize_at(cx, r, t.width, false, span)
                }
            }
        }
        _ => unreachable!("plan refuses every form that has no packed value"),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per operator")]
fn build_binary(
    cx: &mut Cx<'_>,
    op: BinOp,
    (a, b): (u32, u32),
    ty: u32,
    span: &Span,
    args: &[ValueId],
    zero_div: &mut bool,
) -> R<ValueId> {
    let rt = ty_info(cx, ty, span)?;
    match op {
        BinOp::Eq | BinOp::Ne => {
            if let Some((value, konst)) = xz_operand(cx, a, b)? {
                // IEEE 1800-2023 11.4.5: the result is 0 (or 1 for `!=`) when a bit that the
                // constant knows differs, and x otherwise.
                let Some(c) = cval(cx, konst)? else {
                    return Err(range_err(cx, span));
                };
                let sv = ty_of(cx, value)?.signed;
                let known = wild_compare(cx, args[0], sv, &c, false, span)?;
                let x = unknown(cx, rt, rt.width, span)?;
                let other = int_const(cx, rt.width, i128::from(op == BinOp::Ne), span)?;
                return mux(cx, known, x, other, span);
            }
            let pred = if op == BinOp::Eq { Pred::Eq } else { Pred::Ne };
            icmp(cx, pred, args[0], args[1], span)
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if args.is_empty() {
                // An operand with x bits.
                return unknown(cx, rt, rt.width, span);
            }
            let both = ty_of(cx, a)?.signed && ty_of(cx, b)?.signed;
            let pred = match (op, both) {
                (BinOp::Lt, true) => Pred::Slt,
                (BinOp::Le, true) => Pred::Sle,
                (BinOp::Gt, true) => Pred::Sgt,
                (BinOp::Ge, true) => Pred::Sge,
                (BinOp::Lt, false) => Pred::Ult,
                (BinOp::Le, false) => Pred::Ule,
                (BinOp::Gt, false) => Pred::Ugt,
                _ => Pred::Uge,
            };
            icmp(cx, pred, args[0], args[1], span)
        }
        BinOp::Weq | BinOp::Wne => {
            let Some(c) = cval(cx, b)? else {
                return Err(err(
                    cx,
                    RTL0213,
                    span,
                    "the right operand must be a constant",
                ));
            };
            let sa = ty_of(cx, a)?.signed;
            wild_compare(cx, args[0], sa, &c, op == BinOp::Wne, span)
        }
        BinOp::Add => nary(cx, OpKind::Add, args, span),
        BinOp::Sub => nary(cx, OpKind::Sub, args, span),
        BinOp::Mul => nary(cx, OpKind::Mul, args, span),
        BinOp::And => nary(cx, OpKind::And, args, span),
        BinOp::Or => nary(cx, OpKind::Or, args, span),
        BinOp::Xor => nary(cx, OpKind::Xor, args, span),
        BinOp::Xnor => {
            let x = nary(cx, OpKind::Xor, args, span)?;
            nary(cx, OpKind::Not, &[x], span)
        }
        BinOp::Div | BinOp::Mod => {
            let both = ty_of(cx, a)?.signed && ty_of(cx, b)?.signed;
            let kind = match (op, both) {
                (BinOp::Div, true) => OpKind::DivS,
                (BinOp::Div, false) => OpKind::DivU,
                (_, true) => OpKind::ModS,
                (_, false) => OpKind::ModU,
            };
            // A four-state division by the constant 0 is x: `undef`, which `refine_undef` fills.
            if rt.four && cval(cx, b)?.is_some_and(|c| !c.has_xz() && c.v.iter().all(|w| *w == 0)) {
                return unknown(cx, rt, rt.width, span);
            }
            let q = nary(cx, kind, args, span)?;
            if rt.four {
                // The op is x for a zero divisor.
                *zero_div = true;
                return Ok(q);
            }
            let w = width(cx, args[1]);
            let zero = int_const(cx, w, 0, span)?;
            let is0 = icmp(cx, Pred::Eq, args[1], zero, span)?;
            let zq = int_const(cx, width(cx, q), 0, span)?;
            mux(cx, is0, zq, q, span)
        }
        BinOp::Pow => match cval(cx, b)? {
            Some(c) if c.has_xz() => unknown(cx, rt, rt.width, span),
            Some(c) => {
                let t = Ty {
                    signed: ty_of(cx, a)?.signed,
                    ..rt
                };
                pow_const(cx, args[0], &c, t, span)
            }
            None if args.len() == 1 => {
                let one = int_const(cx, rt.width, 1, span)?;
                shift(cx, OpKind::Shl, one, args[0], span)
            }
            None => {
                let t = Ty {
                    signed: ty_of(cx, a)?.signed,
                    ..rt
                };
                let te = ty_of(cx, b)?;
                let two = is_const_two(cx, a)?;
                pow_computed(cx, args[0], args[1], (te.signed, two), t, span)
            }
        },
        BinOp::Land | BinOp::Lor | BinOp::Limp | BinOp::Leqv => {
            let ta = truth_at(cx, args[0], span)?;
            let tb = truth_at(cx, args[1], span)?;
            match op {
                BinOp::Land => nary(cx, OpKind::And, &[ta, tb], span),
                BinOp::Lor => nary(cx, OpKind::Or, &[ta, tb], span),
                BinOp::Limp => {
                    let na = nary(cx, OpKind::Not, &[ta], span)?;
                    nary(cx, OpKind::Or, &[na, tb], span)
                }
                _ => {
                    let x = nary(cx, OpKind::Xor, &[ta, tb], span)?;
                    nary(cx, OpKind::Not, &[x], span)
                }
            }
        }
        BinOp::Shl | BinOp::Ashl => shift(cx, OpKind::Shl, args[0], args[1], span),
        BinOp::Shr => shift(cx, OpKind::ShrU, args[0], args[1], span),
        BinOp::Ashr => {
            let kind = if ty_of(cx, a)?.signed {
                OpKind::ShrS
            } else {
                OpKind::ShrU
            };
            shift(cx, kind, args[0], args[1], span)
        }
        BinOp::Ceq | BinOp::Cne => unreachable!("plan refuses case equality"),
    }
}

/// `lo <= a <= hi` for the value `a`, which is `w` bits wide and signed when `sgn`; the bounds
/// are extended to `w` bits. A bound written `$` is `None` and always holds (IEEE 1800-2023
/// 11.4.13, page 289: it is the lowest or highest value of the type of `a`); with both
/// `None` the result is 1. The signedness is the caller's, by 11.8.1 and 11.8.2. A range with
/// `lo > hi` is empty and gives 0.
pub(super) fn range_hit(
    cx: &mut Cx<'_>,
    a: ValueId,
    (w, sgn): (u32, bool),
    (lo, hi): (Option<ValueId>, Option<ValueId>),
    span: &Span,
) -> R<ValueId> {
    let (ge, le) = if sgn {
        (Pred::Sge, Pred::Sle)
    } else {
        (Pred::Uge, Pred::Ule)
    };
    let mut conds = Vec::with_capacity(2);
    if let Some(l) = lo {
        let l = resize_at(cx, l, w, sgn, span)?;
        conds.push(icmp(cx, ge, a, l, span)?);
    }
    if let Some(h) = hi {
        let h = resize_at(cx, h, w, sgn, span)?;
        conds.push(icmp(cx, le, a, h, span)?);
    }
    match conds.as_slice() {
        [] => int_const(cx, 1, 1, span),
        [one] => Ok(*one),
        _ => nary(cx, OpKind::And, &conds, span),
    }
}

fn build_inside(
    cx: &mut Cx<'_>,
    a: u32,
    items: &[InsideItem],
    ty: u32,
    span: &Span,
    args: &[ValueId],
) -> R<ValueId> {
    let rt = ty_info(cx, ty, span)?;
    // The value and every bound take the width of the widest and are signed only when all of
    // them are: the operands of the compares are context determined together (IEEE 1800-2023
    // 11.8.1, page 302: any unsigned operand makes the type unsigned; 11.8.2 propagates it).
    let ta = ty_of(cx, a)?;
    let (mut w, mut sgn) = (ta.width, ta.signed);
    for it in items {
        for e in [it.lo, it.hi].into_iter().flatten() {
            let t = ty_of(cx, e)?;
            w = w.max(t.width);
            sgn &= t.signed;
        }
    }
    let av = resize_at(cx, args[0], w, sgn, span)?;
    let mut vals = args[1..].iter().copied();
    let mut terms = Vec::new();
    for item in inside_items(cx, items)? {
        let term = match item {
            Item::Wild(c) => {
                let c = c.resized(w, sgn, sgn);
                wild_compare(cx, av, sgn, &c, false, span)?
            }
            Item::Unknown => unknown(cx, rt, 1, span)?,
            Item::Half { low, .. } => {
                let v = vals.next().ok_or_else(|| range_err(cx, span))?;
                let hit = if low {
                    range_hit(cx, av, (w, sgn), (Some(v), None), span)?
                } else {
                    range_hit(cx, av, (w, sgn), (None, Some(v)), span)?
                };
                // x where the known bound holds, 0 where it excludes the value.
                let x = unknown(cx, rt, 1, span)?;
                let zero = int_const(cx, 1, 0, span)?;
                mux(cx, hit, x, zero, span)?
            }
            Item::Single(_) => {
                let v = vals.next().ok_or_else(|| range_err(cx, span))?;
                let y = resize_at(cx, v, w, sgn, span)?;
                icmp(cx, Pred::Eq, av, y, span)?
            }
            Item::Range(lo, hi) => {
                let lo = if lo.is_some() {
                    Some(vals.next().ok_or_else(|| range_err(cx, span))?)
                } else {
                    None
                };
                let hi = if hi.is_some() {
                    Some(vals.next().ok_or_else(|| range_err(cx, span))?)
                } else {
                    None
                };
                range_hit(cx, av, (w, sgn), (lo, hi), span)?
            }
        };
        terms.push(term);
    }
    let r = match terms.as_slice() {
        [] => int_const(cx, 1, 0, span)?,
        [one] => *one,
        _ => nary(cx, OpKind::Or, &terms, span)?,
    };
    resize_at(cx, r, rt.width, false, span)
}

// ----- the left side of an assignment -----

/// Bits of a variable that the selects of the left side of an assignment narrow to a constant
/// range.
pub(super) struct Fixed {
    pub var: u32,
    pub lo: u32,
    pub width: u32,
}

/// The constant bits that expression `i` selects, for the left side of an assignment; `None`
/// when a select is not constant, does not fit, or the base is not a packed variable.
///
/// # Errors
/// `RTL0223` when the type of `i` is not packed, and `RTL0116` when the bits are outside the
/// variable.
pub(super) fn fixed_target(cx: &Cx<'_>, i: u32) -> R<Option<Fixed>> {
    let Some(w) = window(cx, i)? else {
        return Ok(None);
    };
    let e = node(cx, i)?;
    let span = span_of(e);
    let t = flat_info(cx, expr_ty(e), span)?;
    let var_w = cx
        .md
        .vars
        .get(w.var as usize)
        .and_then(|v| flat_info(cx, v.ty, span).ok())
        .map_or(0, |t| t.width);
    let lo = u32::try_from(w.lo).map_err(|_| range_err(cx, span))?;
    if u64::from(lo) + u64::from(t.width) > u64::from(var_w) {
        return Err(range_err(cx, span));
    }
    Ok(Some(Fixed {
        var: w.var,
        lo,
        width: t.width,
    }))
}

/// The part of a constant select that is inside its variable, when the select sticks out of it.
pub(super) struct Clipped {
    pub var: u32,
    /// The lowest bit of the variable that is written.
    pub lo: u32,
    /// The number of bits of the variable that are written; 0 when the select is outside.
    pub width: u32,
    /// The bit of the selected value that goes to bit `lo`.
    pub skip: u32,
    /// The indices of the select that are inside, as written: the left and the right bound in
    /// the direction of the dimension, both included.
    pub indices: (i64, i64),
    /// Whether the select is a slice of an unpacked array (`RTL0259`, `RTL0260`) and not a
    /// part of a packed vector (`RTL0254`, `RTL0244`).
    pub unpacked: bool,
}

/// A constant select of a window of a packed variable that is partly or wholly outside the
/// variable: the bits that are inside (IEEE 1800-2023 11.5.1: a write affects only those). `None`
/// for any other form, and for a select that is inside.
///
/// # Errors
/// The errors of the types.
pub(super) fn clipped_target(cx: &Cx<'_>, i: u32) -> R<Option<Clipped>> {
    let e = node(cx, i)?;
    let Some(s) = sel_of(cx, e)? else {
        return Ok(None);
    };
    let Start::Const(Some(first)) = s.start else {
        return Ok(None);
    };
    let Some(base) = window(cx, s.base)? else {
        return Ok(None);
    };
    let full = u64::from(s.n) * u64::from(s.elem);
    let to_u32 = |v: u64| u32::try_from(v).map_err(|_| range_err(cx, span_of(e)));
    Ok(match const_seg(first, s.n, s.elem, s.left, s.right) {
        None => Some(Clipped {
            var: base.var,
            lo: 0,
            width: 0,
            skip: 0,
            indices: (0, 0),
            unpacked: s.arr.is_some(),
        }),
        Some((0, _, len)) if len == full => None,
        Some((pos, low, len)) => {
            // The indices of the dimension that the select keeps, in its direction.
            let (lo_b, hi_b) = (
                i128::from(s.left.min(s.right)),
                i128::from(s.left.max(s.right)),
            );
            let (a, b) = (first.max(lo_b), (first + i128::from(s.n) - 1).min(hi_b));
            // `sel_of` swaps the bounds of an unpacked dimension, so its direction is the
            // other way round.
            let descending = (s.left >= s.right) != s.arr.is_some();
            let (l, r) = if descending { (b, a) } else { (a, b) };
            let idx = |v: i128| i64::try_from(v).map_err(|_| range_err(cx, span_of(e)));
            Some(Clipped {
                var: base.var,
                lo: to_u32(base.lo + low)?,
                width: to_u32(len)?,
                skip: to_u32(pos)?,
                indices: (idx(l)?, idx(r)?),
                unpacked: s.arr.is_some(),
            })
        }
    })
}

/// A target whose start is computed.
pub(super) struct Dynamic {
    pub var: u32,
    /// The bits `[lo, hi)` of the variable that the select is taken from: a window that
    /// sticks out of them is clipped (IEEE 1800-2023 11.5.1).
    pub lo: u32,
    pub hi: u32,
    /// The bit offset of the lowest selected bit from bit 0 of the variable, a signed value
    /// wide enough that a start before the variable is negative.
    pub offset: ValueId,
    pub width: u32,
    /// The values between the variable and the window that the selects above the first
    /// computed one pick: the window is clipped at each of them.
    pub extents: Vec<Extent>,
}

/// A value that a select above a computed select picks, in which the window is clipped: an
/// out-of-range read gives x, so an out-of-range write is ignored bit by bit (IEEE 1800-2023
/// 11.5.1, page 296). Bit `j` of the window is bit `d + j` of this value, and is written only
/// when that bit is inside the value, `0 <= d + j < len`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Extent {
    /// The offset of the lowest bit of the window from the lowest bit of the value, signed.
    pub d: ValueId,
    /// The bits of the value.
    pub len: u32,
}

/// The largest bit offset of a constant select that is kept as it is, `2^40`. A value of the
/// Word IR has at most `2^24` bits (`craft_word::MAX_WIDTH`), so a window at an offset of this
/// size or beyond is wholly outside every value it is taken from; the offset is clamped to
/// this size, which keeps it wholly outside and the arithmetic below small.
const FAR: i128 = 1 << 40;

/// How a select moves the window inside the value below it.
#[derive(Clone, Copy)]
enum Off {
    /// A constant bit offset, at most [`FAR`] in size.
    Const(i128),
    /// A computed bit offset, signed, of the width of the value.
    Val(ValueId),
}

/// One select of a packed value, member or field: the bit offset of its lowest bit from the
/// lowest bit of the value it selects from, and the bits of the result.
#[derive(Clone, Copy)]
struct Step {
    off: Off,
    len: u32,
}

/// The step of the select, member or field `c`; the offset of a computed start is lowered here.
///
/// # Errors
/// The errors of lowering a start, `RTL0116` for a select that is not a packed one.
fn step_of(cx: &mut Cx<'_>, rd: &mut dyn Reads, c: u32) -> R<Step> {
    let e = node(cx, c)?;
    let span = span_of(e);
    let len = flat_info(cx, expr_ty(e), span)?.width;
    let off = match e {
        Expr::Field { base, index, .. } => {
            Off::Const(i128::from(field_offset(cx, *base, *index, span)?))
        }
        Expr::Member { lo, .. } => Off::Const(i128::from(*lo)),
        _ => {
            let Some(s) = sel_of(cx, e)? else {
                return Err(range_err(cx, span));
            };
            match s.start {
                // A packed select only: an unpacked array is `elem_target`.
                _ if s.arr.is_some() => return Err(range_err(cx, span)),
                // A start with x bits is an invalid index, which `invalid_select` finds first.
                Start::Const(None) => return Err(range_err(cx, span)),
                Start::Const(Some(first)) => Off::Const(const_offset(&s, first)),
                Start::Dyn(_) => Off::Val(relative_offset(cx, rd, &s)?),
            }
        }
    };
    Ok(Step { off, len })
}

/// The bit offset of the lowest selected bit of the select `s` with the constant first element
/// `first` (start plus `delta`), from the lowest bit of its base: `(first - right) * elem` for a
/// descending dimension and `((right - (n - 1)) - first) * elem` for an ascending one, with
/// `first` and the result clamped to [`FAR`]. Both stay below `2^65`, so the arithmetic does not
/// overflow, and a clamped offset is still wholly outside the base: the sign of the offset does
/// not change, because `|right|` is below `2^31` and `n` below `2^24`.
fn const_offset(s: &Sel<'_>, first: i128) -> i128 {
    let first = first.clamp(-FAR, FAR);
    let d = if s.left >= s.right {
        first - i128::from(s.right)
    } else {
        i128::from(s.right) - (i128::from(s.n) - 1) - first
    };
    (d * i128::from(s.elem)).clamp(-FAR, FAR)
}

/// The sum of two offsets, in `w` bits.
fn off_add(cx: &mut Cx<'_>, a: Off, b: Off, w: u32, span: &Span) -> R<Off> {
    Ok(match (a, b) {
        (Off::Const(x), Off::Const(y)) => Off::Const(x + y),
        (Off::Const(0), Off::Val(v)) | (Off::Val(v), Off::Const(0)) => Off::Val(v),
        (Off::Const(c), Off::Val(v)) | (Off::Val(v), Off::Const(c)) => {
            let k = int_const(cx, w, c, span)?;
            Off::Val(nary(cx, OpKind::Add, &[v, k], span)?)
        }
        (Off::Val(x), Off::Val(y)) => Off::Val(nary(cx, OpKind::Add, &[x, y], span)?),
    })
}

/// A window picked by selects from a value: the offset of its lowest bit from the lowest bit of
/// the value (plus the bias), and the values between that it must stay inside.
pub(crate) struct Composed {
    pub offset: ValueId,
    pub extents: Vec<Extent>,
}

/// The window that the `steps` (the lowest select first) pick from a value, with `bias` added to
/// its offset. The last step is the window, of `window` bits.
///
/// The offset is the sum of the offsets of the steps. The offset of a computed start is a signed
/// value of `w_k >= 58` bits with a magnitude below `2^(w_k - 1)` (see [`relative_offset`]), a
/// constant one has a magnitude of at most `2^40`, and the bias is at most `2^32`. The sum has at
/// most `steps + 1` terms, each of magnitude below `2^(wmax - 1)` with `wmax` the largest `w_k`
/// (or 58), so it is below `2^(wmax - 1 + ceil(log2(steps + 1)))` and fits a signed value of
/// `wmax + ceil(log2(steps + 1)) + 1` bits. Every term is sign extended to that width, and every
/// partial sum, which has fewer terms, fits as well, so no sum wraps. One computed step alone is
/// its offset as it is (plus the bias, which the width of [`relative_offset`] holds).
///
/// A value between the variable and the window is an [`Extent`], unless the window is inside it
/// whatever the computed starts are, which is only known when the offset is constant.
///
/// # Errors
/// The errors of the ops.
fn compose(
    cx: &mut Cx<'_>,
    steps: &[Step],
    (window, bias): (u32, u32),
    span: &Span,
) -> R<Composed> {
    if let [
        Step {
            off: Off::Val(v), ..
        },
    ] = steps
    {
        let offset = if bias == 0 {
            *v
        } else {
            let w = width(cx, *v);
            let c = int_const(cx, w, i128::from(bias), span)?;
            nary(cx, OpKind::Add, &[*v, c], span)?
        };
        return Ok(Composed {
            offset,
            extents: Vec::new(),
        });
    }
    let wmax = steps
        .iter()
        .filter_map(|s| match s.off {
            Off::Val(v) => Some(width(cx, v)),
            Off::Const(_) => None,
        })
        .max()
        .unwrap_or(0)
        .max(58);
    // At most `2^16` terms of at most `2^40` keep the constant sums below `2^57`.
    let terms = u32::try_from(steps.len() + 1)
        .ok()
        .filter(|t| *t <= 1 << 16)
        .ok_or_else(|| range_err(cx, span))?;
    let w = wmax + (32 - (terms - 1).leading_zeros()) + 1;
    let mut acc = Off::Const(0);
    let mut extents = Vec::new();
    for (k, st) in steps.iter().enumerate().rev() {
        if k + 1 < steps.len() {
            // The value after step `k`: the window sits at the sum of the steps above it.
            let inside = matches!(acc, Off::Const(d)
                if d >= 0 && d + i128::from(window) <= i128::from(st.len));
            if !inside {
                let d = match acc {
                    Off::Const(c) => int_const(cx, w, c, span)?,
                    Off::Val(v) => v,
                };
                extents.push(Extent { d, len: st.len });
            }
        }
        let t = match st.off {
            Off::Const(c) => Off::Const(c),
            Off::Val(v) => Off::Val(resize_at(cx, v, w, true, span)?),
        };
        acc = off_add(cx, acc, t, w, span)?;
    }
    acc = off_add(cx, acc, Off::Const(i128::from(bias)), w, span)?;
    let offset = match acc {
        Off::Const(c) => int_const(cx, w, c, span)?,
        Off::Val(v) => v,
    };
    // The lowest value first, as the steps are.
    extents.reverse();
    Ok(Composed { offset, extents })
}

/// The target of a chain of selects, at least one of them with a computed start, on a constant
/// window of a packed variable; `None` for any other form. The chain is the selects, members and
/// fields from the first one above the constant window up to the left side.
///
/// The offset of a select is `((start + delta) - right) * elem` for a descending dimension and
/// `((right - (n - 1)) - (start + delta)) * elem` for an ascending one, in
/// `max(width of start, 32) + 26` bits ([`relative_offset`]); the offset of the window is the
/// sum of the offsets of the chain plus the offset of the base ([`compose`]), and the window is
/// clipped at every value of the chain below it (IEEE 1800-2023 11.5.1).
///
/// # Errors
/// The errors of lowering the start expressions and of the ops.
pub(super) fn dynamic_target(cx: &mut Cx<'_>, rd: &mut dyn Reads, i: u32) -> R<Option<Dynamic>> {
    let mut chain: Vec<u32> = Vec::new();
    let mut cur = i;
    let base = loop {
        if let Some(w) = window(cx, cur)? {
            break w;
        }
        match node(cx, cur)? {
            Expr::Index { base, .. }
            | Expr::Range { base, .. }
            | Expr::Part { base, .. }
            | Expr::Member { base, .. }
            | Expr::Field { base, .. } => {
                chain.push(cur);
                cur = *base;
            }
            _ => return Ok(None),
        }
    };
    let mut computed = false;
    for c in &chain {
        if let Some(s) = sel_of(cx, node(cx, *c)?)? {
            if s.arr.is_some() {
                // An element select of an unpacked array is `elem_target`.
                return Ok(None);
            }
            computed |= match s.start {
                Start::Dyn(_) => true,
                // A constant range that sticks out of its value is clipped like a computed one.
                Start::Const(Some(first)) => {
                    let full = u64::from(s.n) * u64::from(s.elem);
                    !matches!(
                        const_seg(first, s.n, s.elem, s.left, s.right),
                        Some((0, _, len)) if len == full
                    )
                }
                Start::Const(None) => false,
            };
        }
    }
    if !computed {
        return Ok(None);
    }
    let top = node(cx, i)?;
    let span = span_of(top);
    let width = flat_info(cx, expr_ty(top), span)?.width;
    let base_w = flat_info(cx, expr_ty(node(cx, cur)?), span)?.width;
    let mut steps = Vec::with_capacity(chain.len());
    for c in chain.iter().rev() {
        steps.push(step_of(cx, rd, *c)?);
    }
    let lo = u32::try_from(base.lo).map_err(|_| range_err(cx, span))?;
    let hi = lo.checked_add(base_w).ok_or_else(|| range_err(cx, span))?;
    let c = compose(cx, &steps, (width, lo), span)?;
    Ok(Some(Dynamic {
        var: base.var,
        lo,
        hi,
        offset: c.offset,
        width,
        extents: c.extents,
    }))
}

/// The bit offset of the lowest selected bit from bit 0 of the base of the select `s`, which
/// has a computed start, as a signed value wide enough that a start before the base is
/// negative: `((start + delta) - right) * elem` for a descending dimension and
/// `((right - (n - 1)) - (start + delta)) * elem` for an ascending one, in
/// `max(width of start, 32) + 26` bits.
fn relative_offset(cx: &mut Cx<'_>, rd: &mut dyn Reads, s: &Sel<'_>) -> R<ValueId> {
    let Start::Dyn(start) = s.start else {
        return Err(range_err(cx, s.span));
    };
    let span = s.span;
    let ti = ty_of(cx, start)?;
    let idx = expr(cx, rd, start)?;
    let w = width(cx, idx).max(32) + 26;
    let k = resize_at(cx, idx, w, ti.signed, span)?;
    let n1 = i128::from(s.n) - 1;
    let d = if s.left >= s.right {
        // The element with index `right` is at bit 0.
        let c = int_const(cx, w, s.delta - i128::from(s.right), span)?;
        nary(cx, OpKind::Add, &[k, c], span)?
    } else {
        // The element with index `right` is the most significant.
        let c = int_const(cx, w, i128::from(s.right) - n1 - s.delta, span)?;
        nary(cx, OpKind::Sub, &[c, k], span)?
    };
    if s.elem == 1 {
        return Ok(d);
    }
    let c = int_const(cx, w, i128::from(s.elem), span)?;
    nary(cx, OpKind::Mul, &[d, c], span)
}

/// The longest static prefix of a left side (IEEE 1800-2023 11.5.3): the bits `[lo, hi)` of a
/// variable that the selects of `i` narrow to before the first select that is computed or does
/// not fit. A write drives only these bits.
///
/// # Errors
/// `RTL0116` for a prefix that does not fit its variable.
pub(super) fn static_prefix(cx: &Cx<'_>, i: u32) -> R<Option<(u32, u32, u32)>> {
    let mut cur = i;
    loop {
        if let Some(w) = window(cx, cur)? {
            let e = node(cx, cur)?;
            let span = span_of(e);
            let t = flat_info(cx, expr_ty(e), span)?;
            let var_w = cx
                .md
                .vars
                .get(w.var as usize)
                .and_then(|v| flat_info(cx, v.ty, span).ok())
                .map_or(0, |t| t.width);
            let lo = u32::try_from(w.lo).map_err(|_| range_err(cx, span))?;
            let hi = lo.checked_add(t.width).filter(|h| *h <= var_w);
            return Ok(Some((w.var, lo, hi.ok_or_else(|| range_err(cx, span))?)));
        }
        match node(cx, cur)? {
            Expr::Index { base, .. }
            | Expr::Range { base, .. }
            | Expr::Part { base, .. }
            | Expr::Member { base, .. }
            | Expr::Field { base, .. } => cur = *base,
            _ => return Ok(None),
        }
    }
}

/// The variable at the bottom of the selects of `i`, whatever the selects are.
pub(super) fn target_var(cx: &Cx<'_>, i: u32) -> R<Option<u32>> {
    let mut cur = i;
    loop {
        match node(cx, cur)? {
            Expr::Ref { var, .. } => return Ok(Some(*var)),
            Expr::Index { base, .. }
            | Expr::Range { base, .. }
            | Expr::Part { base, .. }
            | Expr::Member { base, .. }
            | Expr::Field { base, .. } => cur = *base,
            _ => return Ok(None),
        }
    }
}

/// The width of the type of `i`: the bits of a packed type, the storage of an unpacked one.
pub(super) fn packed_width(cx: &Cx<'_>, i: u32) -> R<u32> {
    let e = node(cx, i)?;
    Ok(flat_info(cx, expr_ty(e), span_of(e))?.width)
}

/// A write to an element of an unpacked array with a computed index: the bits `width` at
/// `lo + sum(position_k * stride_k)` over the levels, where `position_k` is the element position
/// that the index `k` selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Elem {
    pub var: u32,
    /// The constant part of the bit offset.
    pub lo: u32,
    /// The bits written.
    pub width: u32,
    /// The bit of the value that goes to the lowest bit written: not 0 for a slice that sticks
    /// out of the dimension, of which only the elements inside are written.
    pub skip: u32,
    /// The computed indices, outermost array first.
    pub levels: Vec<Level>,
    /// A bit or part select with a computed start inside the element.
    pub bit: Option<BitSel>,
}

/// A select with a computed start inside the element that the levels pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BitSel {
    /// The offset of the lowest selected bit from the start of the element, signed.
    pub offset: ValueId,
    /// The bits of the element.
    pub region: u32,
    /// The values between the element and the window that the selects above the first
    /// computed one pick: the window is clipped at each of them.
    pub extents: Vec<Extent>,
}

/// One computed index of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Level {
    /// The exact element position, a signed value.
    pub pos: ValueId,
    /// The number of elements.
    pub count: u32,
    /// The bits of one element.
    pub stride: u32,
    /// The constant bit offset of the array from the start of the container of this level: the
    /// variable for the first level, else the element of the level before it, whose own
    /// constant selects are all in `at` of the later levels.
    pub at: u64,
    /// The index, whether it is signed, the left bound and whether the dimension ascends, from
    /// which the low bits of the position are built as a read builds them
    /// (`array::low_position`).
    pub index: (ValueId, bool, i32, bool),
}

/// Whether the computed element select `chain[k]` (`e`) is a row of a packed array that is
/// written for each value of its index ([`Level`]) and not part of the window of [`compose`]: a
/// select of one element, with something above it that narrows the row or, as the top of the
/// left side, an element wider than a bit, and with no constant select anywhere else in the
/// chain that sticks out of its value, because the window clips that bit by bit (IEEE 1800-2023
/// 11.5.1). A row costs its elements times the bits written, not the bits of the whole variable
/// times them; a single bit at the top costs the same either way and stays a computed offset.
fn packed_row(cx: &Cx<'_>, chain: &[u32], k: usize, e: &Expr) -> R<bool> {
    let Expr::Index { .. } = e else {
        return Ok(false);
    };
    let Some(s) = sel_of(cx, e)? else {
        return Ok(false);
    };
    if s.arr.is_some() || s.n != 1 || (k == 0 && s.elem < 2) {
        return Ok(false);
    }
    for (j, a) in chain.iter().enumerate() {
        if j == k {
            continue;
        }
        let a = node(cx, *a)?;
        let Some(t) = sel_of(cx, a)? else {
            continue;
        };
        if let Start::Const(Some(first)) = t.start {
            let full = u64::from(t.n) * u64::from(t.elem);
            if !matches!(const_seg(first, t.n, t.elem, t.left, t.right), Some((0, _, len)) if len == full)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// What an element write with a computed index resolves to.
pub(super) enum ElemTarget {
    Elem(Elem),
    /// A constant index is outside its dimension: the write does nothing (IEEE 1800-2023 7.4.5).
    Outside(u32),
}

/// The target of a select chain that has an element select of an unpacked array with a
/// computed index; `None` when it has none. Constant selects below the first computed select
/// inside an element add to the offset and must fit the element; the selects from that one up
/// are one window of the element ([`compose`]).
///
/// # Errors
/// The errors of lowering an index, `RTL0116` for a select that does not fit, and `RTL0257` for
/// a constant select that sticks out of the element.
#[allow(clippy::too_many_lines, reason = "one arm per kind of select")]
pub(super) fn elem_target(cx: &mut Cx<'_>, rd: &mut dyn Reads, i: u32) -> R<Option<ElemTarget>> {
    // The chain from the top select down to the variable.
    let mut chain: Vec<u32> = Vec::new();
    let mut cur = i;
    let var = loop {
        match node(cx, cur)? {
            Expr::Ref { var, .. } => break *var,
            Expr::Index { base, .. }
            | Expr::Range { base, .. }
            | Expr::Part { base, .. }
            | Expr::Member { base, .. }
            | Expr::Field { base, .. } => {
                chain.push(cur);
                cur = *base;
            }
            _ => return Ok(None),
        }
    };
    let mut row = vec![false; chain.len()];
    for (k, c) in chain.iter().enumerate() {
        let e = node(cx, *c)?;
        if let Some(s) = sel_of(cx, e)?
            && matches!(s.start, Start::Dyn(_))
        {
            row[k] = s.arr.is_some() || packed_row(cx, &chain, k, e)?;
        }
    }
    if !row.contains(&true) {
        return Ok(None);
    }
    let top = node(cx, i)?;
    let mut width = flat_info(cx, expr_ty(top), span_of(top))?.width;
    let mut skip = 0u32;
    let mut lo: u64 = 0;
    let mut levels: Vec<Level> = Vec::new();
    let mut pushed_at = 0u64;
    let mut outside = false;
    // The selects from the first computed one inside the element up to the left side, and the
    // bits of the value that the first one selects from.
    let mut inner: Vec<u32> = Vec::new();
    let mut region = 0u32;
    for (k, c) in chain.iter().enumerate().rev() {
        let e = node(cx, *c)?;
        let span = span_of(e);
        if !inner.is_empty() {
            inner.push(*c);
            continue;
        }
        match e {
            Expr::Field { base, index, .. } => lo += field_offset(cx, *base, *index, span)?,
            Expr::Member { lo: l, .. } => lo += u64::from(*l),
            _ => {
                let Some(s) = sel_of(cx, e)? else {
                    return Err(range_err(cx, span));
                };
                // The element select of a packed row is a level like that of an unpacked array,
                // with the geometry of a first leaf at the lowest bits.
                let packed = Geom {
                    elem_ty: s.ty,
                    ew: s.elem,
                    left: s.right,
                    right: s.left,
                };
                let level = match (s.arr, row[k]) {
                    (Some(g), _) => Some(g),
                    (None, true) => Some(packed),
                    (None, false) => None,
                };
                match (s.start, level) {
                    (Start::Dyn(x), Some(g)) => {
                        let t = ty_of(cx, x)?;
                        let idx = expr(cx, rd, x)?;
                        let pos = array::position(cx, &g, (idx, t.signed), span)?;
                        levels.push(Level {
                            pos,
                            count: u32::try_from(g.count()).map_err(|_| range_err(cx, span))?,
                            stride: g.ew,
                            at: lo - pushed_at,
                            index: (idx, t.signed, g.left, g.left <= g.right),
                        });
                        pushed_at = lo;
                    }
                    (Start::Dyn(_), None) => {
                        region = flat_info(cx, expr_ty(node(cx, s.base)?), span)?.width;
                        inner.push(*c);
                    }
                    (Start::Const(None), _) => outside = true,
                    (Start::Const(Some(first)), _) => {
                        let arr = s.arr;
                        let full = u64::from(s.n) * u64::from(s.elem);
                        match const_seg(first, s.n, s.elem, s.left, s.right) {
                            None => outside = true,
                            Some((0, low, len)) if len == full => lo += low,
                            // A slice that sticks out of its dimension, as the top select:
                            // only the elements inside are written.
                            Some((pos, low, len)) if arr.is_some() && *c == i => {
                                lo += low;
                                skip = u32::try_from(pos).map_err(|_| range_err(cx, span))?;
                                width = u32::try_from(len).map_err(|_| range_err(cx, span))?;
                            }
                            Some(_) if arr.is_some() => outside = true,
                            Some(_) => {
                                return Err(err(
                                    cx,
                                    RTL0257,
                                    span,
                                    "a select of an element with a computed index must be inside the element",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    // The selects inside the element are one window of it, clipped at the element and at the
    // value of each select below the window.
    let bit = if inner.is_empty() {
        None
    } else {
        let mut steps = Vec::with_capacity(inner.len());
        for c in &inner {
            steps.push(step_of(cx, rd, *c)?);
        }
        let c = compose(cx, &steps, (width, 0), span_of(top))?;
        Some(BitSel {
            offset: c.offset,
            region,
            extents: c.extents,
        })
    };
    if outside {
        return Ok(Some(ElemTarget::Outside(var)));
    }
    Ok(Some(ElemTarget::Elem(Elem {
        var,
        lo: u32::try_from(lo).map_err(|_| range_err(cx, span_of(top)))?,
        width,
        skip,
        levels,
        bit,
    })))
}

/// Why expression `i` is not a target: `RTL0116` for a constant select that does not fit its
/// value (`lvalue` finds an invalid index before, with [`invalid_select`]), and `RTL0255` for
/// any other form.
pub(super) fn target_error(cx: &Cx<'_>, i: u32) -> Diagnostic {
    let e = match node(cx, i) {
        Err(d) => return d,
        Ok(e) => e,
    };
    let span = span_of(e);
    if matches!(
        sel_of(cx, e),
        Ok(Some(Sel {
            start: Start::Const(_),
            ..
        }))
    ) {
        range_err(cx, span)
    } else {
        err(
            cx,
            RTL0255,
            span,
            "this form is not a packed variable or a select of one, so it cannot be written here",
        )
    }
}

/// The base of a select, member or field `e`; `None` for any other node.
fn sel_base(e: &Expr) -> Option<u32> {
    match e {
        Expr::Index { base, .. }
        | Expr::Range { base, .. }
        | Expr::Part { base, .. }
        | Expr::Member { base, .. }
        | Expr::Field { base, .. } => Some(*base),
        _ => None,
    }
}

/// Whether a constant select of the select chain `i` is an invalid index: outside its
/// dimension or with x bits. A write through it does nothing (IEEE 1800-2023 7.4.5, 11.5.1). A
/// range that sticks out of a packed dimension is not invalid: it is clipped bit by bit, as the
/// top select by `clipped_target` and below it by `dynamic_target` (11.5.1, page 296).
///
/// # Errors
/// `RTL0263` for a slice of an unpacked dimension that sticks out and is selected again, which
/// 7.4.5 gives no meaning.
pub(super) fn invalid_select(cx: &Cx<'_>, i: u32) -> R<bool> {
    let mut next = Some(i);
    while let Some(cur) = next {
        let e = node(cx, cur)?;
        if let Some(s) = sel_of(cx, e)? {
            match s.start {
                Start::Const(None) => return Ok(true),
                Start::Const(Some(first)) => {
                    let full = u64::from(s.n) * u64::from(s.elem);
                    match const_seg(first, s.n, s.elem, s.left, s.right) {
                        None => return Ok(true),
                        Some((0, _, len)) if len == full => {}
                        // A slice that sticks out of the dimension as the top select is
                        // clipped, by `clipped_target` or `elem_target`; a packed one below
                        // it is clipped by `dynamic_target`.
                        Some(_) if cur != i && s.arr.is_some() => {
                            return Err(err(
                                cx,
                                RTL0263,
                                s.span,
                                "a slice of an unpacked array that sticks out of its dimension is selected again, which the standard does not define",
                            ));
                        }
                        Some(_) => {}
                    }
                }
                Start::Dyn(_) => {}
            }
        }
        next = sel_base(e);
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
