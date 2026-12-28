//! Streaming concatenation mapping.
//!
//! The rules follow IEEE 1800-2023 clause 11.4.14. A streaming concatenation moves bits and
//! computes nothing, so every form is wiring (slices and concatenations) and a bit keeps its x.
//!
//! - The stream (11.4.14.1): the operands are appended from left to right, the first one in the
//!   most significant bits. An operand of an integral type gives its bits; an unpacked array gives
//!   its elements in the order of `foreach` (12.7.3), the leftmost declared element first; an
//!   unpacked struct gives its members in the order of their declaration; a nested streaming
//!   concatenation gives its own result.
//! - The order (11.4.14.2): `>>` keeps the stream and ignores the slice size. `<<` cuts the
//!   stream into blocks of the slice size from its right end, the last (leftmost) block holding the
//!   bits that remain, and reverses the order of the blocks; the bits inside a block keep their
//!   order. slang writes the slice size as a number, 0 for `>>`.
//! - As a source (11.4.14): the result is converted to the type of the target. A wider target takes
//!   the stream at its left end and zeros on its right. A narrower one is an error of the language.
//!   A cast needs a type of the size of the stream (6.24.3). The bits have no sign: the sign of a
//!   cast is the sign of its type, and no extension reads the sign of an operand.
//! - As a target (11.4.14.3): the reverse operation, so a value that `{<<n{a}}` packed gives back
//!   `a` when it is assigned to `{<<n{a}}`. The bits come from the left end of a source that is
//!   wider than the target; a narrower one is an error of the language. A slice size of `<<` that
//!   is smaller than the target and does not divide its width is refused: the reverse operation
//!   puts the rest at the right end of the source, some tools cut the source from its right end
//!   instead, and the two values differ.
//!
//! Refused with `EQV0132`: a `with` range (11.4.14.4), an operand of a target that a run-time index
//! places, a target of `<<` with a rest, a z bit in an operand, a cast to a type of another size, a compound assignment to a
//! stream, and a streaming concatenation in a place that is no assignment, cast or stream. An
//! operand of a type the model cannot hold (a queue, a dynamic array, a string) is `EQV0111`.
//!
//! Costs, for a stream of `w` bits in blocks of `n` bits: `O(w / n)` slices and one
//! concatenation, plus one slice for each leaf of an operand that holds an unpacked struct. The
//! recursion depth is the nesting of the streams, capped at [`MAX_EXPR_DEPTH`] (`EQV0125`).

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, Op, SigId};

use crate::ast::{Node, Value};
use crate::codes::{EQV0104, EQV0125, EQV0132, EQV0135, EQV0139};
use crate::map::array::stream_order;
use crate::map::constant::MAX_WIDTH;
use crate::map::expr::{ExprCtx, LvPart, MAX_EXPR_DEPTH, list_of, map_expr};
use crate::map::tristate::carries_z;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("ExpressionKind", "a streaming concatenation as the source or the target of an assignment, the operand of a cast or an operand of another one, 11.4.14; a `with` range is EQV0132"; "Streaming");
    Supported("ConversionKind", "a streaming concatenation converted to the type of its target: left-aligned, zeros on the right, 11.4.14"; "StreamingConcat");
    Supported("ConversionKind", "a cast of a streaming concatenation to a type of its size, 6.24.3; a cast of any other value is EQV0101"; "BitstreamCast");
};

type R<T> = Result<T, Vec<Diagnostic>>;

/// A part of a value: its lowest bit and its number of bits. A list of parts is a rewired value,
/// the first part in the most significant bits.
type Part = (u32, u32);

pub(crate) fn refuse(n: &Node, why: &str) -> Vec<Diagnostic> {
    vec![
        Diagnostic::new(EQV0132, format!("a streaming concatenation: {why}"))
            .with_payload(crate::ast::at_payload(n)),
    ]
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    vec![
        Diagnostic::new(
            EQV0104,
            format!(
                "node `{}::{}` lacks the member `{key}` in the form the serializer writes",
                n.context, n.kind
            ),
        )
        .with_payload(crate::ast::at_payload(n)),
    ]
}

fn invariant(n: &Node, why: &str) -> Vec<Diagnostic> {
    vec![
        Diagnostic::new(EQV0139, format!("node `{}::{}`: {why}", n.context, n.kind))
            .with_payload(crate::ast::at_payload(n)),
    ]
}

/// Whether `e` is a streaming concatenation or the conversion of one.
pub(crate) fn is_stream(ctx: &ExprCtx<'_>, e: &Node) -> R<bool> {
    Ok(e.kind == "Streaming"
        || (e.kind == "Conversion"
            && ctx
                .ast
                .child(e, "operand")
                .map_err(|d| vec![d])?
                .is_some_and(|o| o.kind == "Streaming")))
}

/// The operands of a concatenation or a streaming concatenation as an assignment target, and none
/// for any other node. Reads the structure only: the forms are checked where they are mapped.
pub(crate) fn target_operands(n: &Node) -> Vec<&Value> {
    let (key, stream) = match n.kind.as_str() {
        "Concatenation" => ("operands", false),
        "Streaming" => ("streams", true),
        _ => return Vec::new(),
    };
    let Some(Value::List(items)) = n.get(key) else {
        return Vec::new();
    };
    items
        .iter()
        .flat_map(|i| match i {
            Value::Obj(m) if stream => m.iter().map(|(_, v)| v).collect(),
            other => vec![other],
        })
        .collect()
}

/// The operands of the streaming concatenation `e`, and its slice size (0 for `>>`).
pub(crate) fn operands<'a>(ctx: &ExprCtx<'a>, e: &Node) -> R<(Vec<&'a Node>, u32)> {
    let size = match e.get("sliceSize") {
        Some(Value::Num(n)) => n.parse::<u64>().map_err(|_| malformed(e, "sliceSize"))?,
        _ => return Err(malformed(e, "sliceSize")),
    };
    // A block larger than every stream is one block, as the largest size here is.
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    let Some(Value::List(items)) = e.get("streams") else {
        return Err(malformed(e, "streams"));
    };
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let Value::Obj(members) = it else {
            return Err(malformed(e, "streams"));
        };
        let mut operand = None;
        for (k, v) in members {
            match (k.as_str(), v) {
                ("operand", Value::Node(id)) => {
                    operand = Some(ctx.ast.node(*id).map_err(|d| vec![d])?);
                }
                (_, Value::Null) => {}
                _ => return Err(refuse(e, "a `with` range is not mapped (11.4.14.4)")),
            }
        }
        out.push(operand.ok_or_else(|| malformed(e, "streams"))?);
    }
    if out.is_empty() {
        return Err(malformed(e, "streams"));
    }
    Ok((out, size))
}

/// The value `s` rewired: its parts `parts`, the first one in the most significant bits.
/// Neighbouring parts are joined first.
fn wire(ctx: &mut ExprCtx<'_>, s: SigId, parts: &[Part]) -> R<SigId> {
    let mut joined: Vec<Part> = Vec::with_capacity(parts.len());
    for &(lo, width) in parts {
        match joined.last_mut() {
            Some(last) if lo + width == last.0 => *last = (lo, last.1 + width),
            _ => joined.push((lo, width)),
        }
    }
    let mut sigs = Vec::with_capacity(joined.len());
    let mut total = 0;
    for (lo, width) in joined {
        sigs.push(if width == ctx.width(s) {
            s
        } else {
            ctx.emit(Op::Slice { lo, width }, &[s], width)?
        });
        total += width;
    }
    match sigs.as_slice() {
        [one] => Ok(*one),
        _ => ctx.emit(Op::Concat, &sigs, total),
    }
}

/// The value `s` of the type of `holder`, laid out as the stream of 11.4.14.1. Only a type with
/// an unpacked struct has another layout in the model.
fn to_stream(ctx: &mut ExprCtx<'_>, holder: &Node, s: SigId) -> R<SigId> {
    match stream_order(ctx, holder)? {
        Some(order) => wire(ctx, s, &order),
        None => Ok(s),
    }
}

/// The parts of a stream, in the layout of the model for a type whose stream is `order`.
fn layout(order: &[Part]) -> Vec<Part> {
    let total: u32 = order.iter().map(|p| p.1).sum();
    // Each leaf as (its lowest bit in the model, its lowest bit in the stream, its bits).
    let mut next = total;
    let mut leaves: Vec<(u32, u32, u32)> = order
        .iter()
        .map(|&(lo, width)| {
            next -= width;
            (lo, next, width)
        })
        .collect();
    leaves.sort_unstable_by_key(|l| std::cmp::Reverse(l.0));
    leaves
        .into_iter()
        .map(|(_, at, width)| (at, width))
        .collect()
}

/// The blocks of a stream of `width` bits cut into blocks of `size` bits from the right end, in
/// the order of `<<`: the rightmost block first, the leftmost one, with the bits that remain,
/// last.
fn blocks(ctx: &ExprCtx<'_>, width: u32, size: u32) -> Vec<Part> {
    let (_, cut_left) = faults(ctx);
    let rem = width % size;
    let mut out = Vec::new();
    let mut lo = 0;
    while lo < width {
        // The seeded fault cuts from the left end, so the first block holds what remains.
        let len = if cut_left && lo == 0 && rem != 0 {
            rem
        } else {
            size.min(width - lo)
        };
        out.push((lo, len));
        lo += len;
    }
    out
}

/// The seeded faults: `<<` keeps the order, and the blocks are cut from the left end.
#[cfg(feature = "mutation-controls")]
fn faults(ctx: &ExprCtx<'_>) -> (bool, bool) {
    use sc_equiv_model::rules::Mutation as M;
    (
        ctx.rules.mutation() == Some(M::StreamKeepsOrder),
        ctx.rules.mutation() == Some(M::StreamCutsFromLeft),
    )
}

#[cfg(not(feature = "mutation-controls"))]
fn faults(_ctx: &ExprCtx<'_>) -> (bool, bool) {
    (false, false)
}

/// Whether `<<` with this slice size changes the order of a stream of `width` bits.
fn reorders(ctx: &ExprCtx<'_>, width: u32, size: u32) -> bool {
    size != 0 && size < width && !faults(ctx).0
}

/// Maps a streaming concatenation to its stream, as wide as its operands together. The caller
/// aligns it to its target (`map_conversion`, `Wiring::apply`).
///
/// # Errors
///
/// `EQV0132` for a `with` range or a z bit in an operand, `EQV0111` for an operand of a type the
/// model cannot hold, `EQV0135` for a stream above the size cap.
pub fn map_stream(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    if e.kind != "Streaming" {
        return Err(invariant(e, "the node is no streaming concatenation"));
    }
    let (ops, size) = operands(ctx, e)?;
    let mut sigs = Vec::with_capacity(ops.len());
    let mut width: u32 = 0;
    for op in ops {
        let s = if op.kind == "Streaming" {
            map_expr(ctx, op)?
        } else {
            if carries_z(ctx, op, 0)? {
                return Err(refuse(op, "an operand has a z bit"));
            }
            let s = map_expr(ctx, op)?;
            to_stream(ctx, op, s)?
        };
        width = add(e, width, ctx.width(s))?;
        sigs.push(s);
    }
    let s = match sigs.as_slice() {
        [one] => *one,
        _ => ctx.emit(Op::Concat, &sigs, width)?,
    };
    if !reorders(ctx, width, size) {
        return Ok(s);
    }
    let parts = blocks(ctx, width, size);
    wire(ctx, s, &parts)
}

fn add(n: &Node, a: u32, b: u32) -> R<u32> {
    a.checked_add(b).filter(|w| *w <= MAX_WIDTH).ok_or_else(|| {
        vec![
            Diagnostic::new(EQV0135, "a stream is above the size caps of the mapping")
                .with_payload(crate::ast::at_payload(n)),
        ]
    })
}

/// Maps the conversion `e` whose operand is the streaming concatenation `operand` to the type of
/// `e` (11.4.14; a cast 6.24.3).
///
/// # Errors
///
/// `EQV0132` for a cast to a type of another size and for a conversion of another kind, and the
/// errors of [`map_stream`].
pub(crate) fn map_conversion(ctx: &mut ExprCtx<'_>, e: &Node, operand: &Node) -> R<SigId> {
    let cast = match e.get("conversionKind") {
        Some(Value::Str(k)) if k == "StreamingConcat" => false,
        Some(Value::Str(k)) if k == "BitstreamCast" => true,
        _ => {
            return Err(refuse(
                e,
                "it is converted in a place that is no assignment and no cast",
            ));
        }
    };
    let to = ctx.type_of(e)?;
    let s = map_expr(ctx, operand)?;
    let have = ctx.width(s);
    let s = match to.width.cmp(&have) {
        std::cmp::Ordering::Equal => s,
        std::cmp::Ordering::Greater if !cast => {
            let zeros = ctx.constant(Bits4::repeat(Bit4::Zero, to.width - have))?;
            let args = if fills_left(ctx) {
                [zeros, s]
            } else {
                [s, zeros]
            };
            ctx.emit(Op::Concat, &args, to.width)?
        }
        _ => {
            return Err(refuse(
                e,
                &format!(
                    "a stream of {have} bits does not fit a type of {} bits",
                    to.width
                ),
            ));
        }
    };
    let s = two_state_constant(ctx, s, &[(to.width, to.four_state)], e)?;
    match stream_order(ctx, e)? {
        Some(order) => {
            let parts = layout(&order);
            wire(ctx, s, &parts)
        }
        None => Ok(s),
    }
}

/// The value `s` with 0 for the x and z bits of the parts that have a two-state type, if it is a
/// constant (6.11.2, p. 110); a value that is computed keeps its x. slang writes no conversion for
/// a streaming target, so the constant is found by folding. `parts` are the parts of `s`, the
/// first one in the most significant bits, each with its bits and whether its type is
/// four-state.
fn two_state_constant(
    ctx: &mut ExprCtx<'_>,
    s: SigId,
    parts: &[(u32, bool)],
    at: &Node,
) -> R<SigId> {
    let Some(value) = ctx.fold(s) else {
        return computed(ctx, s, parts, at);
    };
    if value.is_two_valued() {
        return Ok(s);
    }
    let mut four = Vec::new();
    for (width, four_state) in parts.iter().rev() {
        four.extend((0..*width).map(|_| *four_state));
    }
    let bits = value
        .bits()
        .iter()
        .zip(four)
        .map(|(b, four)| {
            if four || *b == Bit4::One {
                *b
            } else {
                Bit4::Zero
            }
        })
        .collect();
    ctx.constant(Bits4::new(bits))
}

/// The value `s`, which is no constant, with the conversions for the parts `parts` as in
/// [`two_state_constant`]: a part of a two-state type is one ([`ExprCtx::end_drive`]).
fn computed(ctx: &mut ExprCtx<'_>, s: SigId, parts: &[(u32, bool)], at: &Node) -> R<SigId> {
    let total = ctx.width(s);
    let mut hi = total;
    let mut pieces = Vec::with_capacity(parts.len());
    let mut is_cut = false;
    for &(width, four_state) in parts {
        hi -= width;
        let mut piece = s;
        if width != total {
            piece = ctx.emit(Op::Slice { lo: hi, width }, &[s], width)?;
        }
        let mut value = piece;
        if !four_state {
            value = ctx.end_drive(piece, at)?;
        }
        is_cut |= value != piece;
        pieces.push(value);
    }
    match pieces[..] {
        _ if !is_cut => Ok(s),
        [one] => Ok(one),
        _ => ctx.emit(Op::Concat, &pieces, total),
    }
}

/// The seeded fault: the zeros of a wider target are on the left of the stream.
#[cfg(feature = "mutation-controls")]
fn fills_left(ctx: &ExprCtx<'_>) -> bool {
    ctx.rules.mutation() == Some(sc_equiv_model::rules::Mutation::StreamFillsLeft)
}

#[cfg(not(feature = "mutation-controls"))]
fn fills_left(_ctx: &ExprCtx<'_>) -> bool {
    false
}

/// How the value assigned to a streaming concatenation reaches its variables: the parts of the
/// value, in the order of the parts of the variables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wiring {
    /// The bits the target takes from the left end of the value.
    width: u32,
    parts: Vec<Part>,
    /// The operands of the target in the order of the variables: their bits, and whether their
    /// type is four-state.
    states: Vec<(u32, bool)>,
}

impl Wiring {
    /// The value for the variables from `value`, the value of the right side `right`.
    ///
    /// # Errors
    ///
    /// `EQV0132` for a value narrower than the target, which the language does not allow.
    pub(crate) fn apply(&self, ctx: &mut ExprCtx<'_>, right: &Node, value: SigId) -> R<SigId> {
        let s = if right.kind == "Streaming" {
            value
        } else {
            to_stream(ctx, right, value)?
        };
        let have = ctx.width(s);
        let Some(low) = have.checked_sub(self.width) else {
            return Err(refuse(
                right,
                &format!(
                    "a value of {have} bits is assigned to a stream of {} bits",
                    self.width
                ),
            ));
        };
        let parts: Vec<Part> = self.parts.iter().map(|&(lo, w)| (lo + low, w)).collect();
        let s = wire(ctx, s, &parts)?;
        two_state_constant(ctx, s, &self.states, right)
    }
}

/// The parts of the lvalue `left` of an assignment, most significant first, and for a streaming
/// concatenation the wiring that its value takes first. The caller applies the wiring to the
/// value.
///
/// # Errors
///
/// `EQV0132` for a `with` range or an operand that a run-time index places, and the errors of
/// [`ExprCtx::lvalue_parts`].
pub(crate) fn assigned_parts(
    ctx: &mut ExprCtx<'_>,
    left: &Node,
) -> R<(Vec<LvPart>, Option<Wiring>)> {
    if left.kind != "Streaming" {
        let parts = ctx.lvalue_parts(left)?;
        return Ok((parts, two_state_wiring(ctx, left)?));
    }
    let mut lv = Vec::new();
    let mut states = Vec::new();
    let (width, parts) = target(ctx, left, &mut lv, &mut states, 0)?;
    Ok((
        lv,
        Some(Wiring {
            width,
            parts,
            states,
        }),
    ))
}

/// The wiring of the lvalue `left` if it is a concatenation of which an operand has a two-state
/// type and another a four-state one. The type of such a concatenation is four-state, so slang
/// converts a constant to that type and keeps its x bits; each operand then takes its bits by its
/// own type, 0 for an x or z bit in a two-state one (6.11.2, p. 110). With operands of one kind
/// only the conversion that slang writes is the whole rule. No bit moves.
pub(crate) fn two_state_wiring(ctx: &mut ExprCtx<'_>, left: &Node) -> R<Option<Wiring>> {
    if left.kind != "Concatenation" {
        return Ok(None);
    }
    let mut states = Vec::new();
    operand_states(ctx, left, &mut states)?;
    if states.iter().all(|s| s.1 == states[0].1) {
        return Ok(None);
    }
    let width = states.iter().try_fold(0, |w, s| add(left, w, s.0))?;
    Ok(Some(Wiring {
        width,
        parts: vec![(0, width)],
        states,
    }))
}

/// Appends the bits and the state of the type of each variable or part that the target `op` names,
/// from left to right through concatenations.
fn operand_states(ctx: &mut ExprCtx<'_>, op: &Node, out: &mut Vec<(u32, bool)>) -> R<()> {
    // The nesting is that of the lvalue, which `lvalue_parts` has bounded.
    if op.kind == "Concatenation" {
        for o in list_of(ctx.ast, op, "operands")? {
            operand_states(ctx, o, out)?;
        }
        return Ok(());
    }
    let ty = ctx.type_of(op)?;
    out.push((ty.width, ty.four_state));
    Ok(())
}

/// The bits of the value that the streaming concatenation `e` takes and the parts of the value
/// that go to the variables, which are appended to `lv` in the same order, and to `states` with
/// the state of the type of each operand.
fn target(
    ctx: &mut ExprCtx<'_>,
    e: &Node,
    lv: &mut Vec<LvPart>,
    states: &mut Vec<(u32, bool)>,
    depth: u32,
) -> R<(u32, Vec<Part>)> {
    if depth >= MAX_EXPR_DEPTH {
        return Err(vec![Diagnostic::new(
            EQV0125,
            "the streaming concatenation nests too deeply for the mapping",
        )]);
    }
    let (ops, size) = operands(ctx, e)?;
    // The operands with the parts of their own stream.
    let mut own: Vec<(u32, Vec<Part>)> = Vec::with_capacity(ops.len());
    let mut width: u32 = 0;
    for op in ops {
        let (w, parts) = if op.kind == "Streaming" {
            target(ctx, op, lv, states, depth + 1)?
        } else {
            if ctx.dynamic_lvalue(op)?.is_some() {
                return Err(refuse(
                    op,
                    "an operand of a target is placed by an index that is not a constant",
                ));
            }
            let found = ctx.lvalue_parts(op)?;
            let w = found.iter().try_fold(0, |w, p| add(op, w, p.width))?;
            lv.extend(found);
            operand_states(ctx, op, states)?;
            let parts = match stream_order(ctx, op)? {
                Some(order) => layout(&order),
                None => vec![(0, w)],
            };
            (w, parts)
        };
        width = add(e, width, w)?;
        own.push((w, parts));
    }
    // The same parts in the stream of all operands, the first operand at the left end.
    let mut at = width;
    let mut out = Vec::new();
    let reorder = reorders(ctx, width, size);
    if reorder && !width.is_multiple_of(size) {
        return Err(refuse(
            e,
            &format!(
                "a target of {width} bits in blocks of {size} bits leaves a rest, whose place \
                 tools read in two ways"
            ),
        ));
    }
    for (w, parts) in own {
        at -= w;
        for (lo, len) in parts {
            if reorder {
                place((at + lo, len), width, size, &mut out);
            } else {
                out.push((at + lo, len));
            }
        }
    }
    Ok((width, out))
}

/// Appends where the part `part` of a stream of `width` bits comes from in the value assigned to
/// it, for a slice size that divides `width`. `<<` packs block `k` from the right to place `k` from the left, so the value holds the block
/// at `[lo, hi)` of the stream in its bits `[width - hi, width - lo)`.
fn place((lo, len): Part, width: u32, size: u32, out: &mut Vec<Part>) {
    let mut hi = lo + len;
    while hi > lo {
        // The block of the top bit of what is left.
        let block = (hi - 1) / size * size;
        let from = block.max(lo);
        out.push((width - (block + size) + (from - block), hi - from));
        hi = from;
    }
}
