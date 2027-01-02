//! What the lowering of statements needs from the expression lowering.
//!
//! - [`kval`] evaluates an expression tree to a constant of at most 128 bits, reading the
//!   variables that `Cx::known` holds. The statement lowering propagates the constants of
//!   loop variables through it, so a select such as `c[i + 1]` of an unrolled loop is a
//!   constant window and a loop condition is a constant. It gives `None` for anything that
//!   needs the ops: a variable that is not known, an operand with x or z bits, a division by
//!   zero, and the forms that the lowering handles with care (`**`, `===`, `==?`).
//! - [`static_hit`] and [`case_hit`] compare the selector of a `case` with one item: statically
//!   when both are known, else with ops. [`static_range_hit`] and [`case_range_hit`] do the same
//!   for a value range `[lo:hi]` of a `case inside` item (IEEE 1800-2023 12.5.4, page 324).
//! - [`compound`] is `a op= b` on values.
//! - The small wrappers give the statement lowering the ops that it makes.

#![allow(
    clippy::many_single_char_names,
    reason = "bits a and b, a value v and a select c, as in the IR rules"
)]

use craft_api::diag::Diagnostic;
use craft_word::{Bits, OpKind, OpSpec, Pred, ValueId};

use super::{
    BinOp, CVal, ConvKind, Expr, R, Ty, UnaryOp, any_set, cval, emit, err, expr, extract, icmp,
    int_const, nary, node, range_hit, resize_at, shift, truth_at, ty_of, wild_compare, word_get,
};
use crate::codes::RTL0252;
use crate::exchange::model::{CaseKind, InsideItem, Span};
use crate::lower::{Cx, Reads};

/// The widest constant that [`kval`] holds.
const WIDE: u32 = 128;

/// A two-state constant of at most 128 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KConst {
    /// The width in bits.
    pub width: u32,
    /// Whether the type is signed.
    pub signed: bool,
    /// The bits, with no bit set at or above `width`.
    pub bits: u128,
}

fn mask(w: u32) -> u128 {
    if w >= WIDE {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

/// `v` of `w` bits as a signed number.
pub(crate) fn sx(v: u128, w: u32) -> i128 {
    craft_word::affine::sx(v, w)
}

impl KConst {
    /// The value as an integer; one that does not fit saturates far outside every index
    /// range.
    pub(crate) fn as_int(&self) -> i128 {
        if self.signed {
            sx(self.bits, self.width)
        } else if self.bits > i128::MAX.cast_unsigned() {
            1i128 << 80
        } else {
            self.bits.cast_signed()
        }
    }

    fn truth(&self) -> bool {
        self.bits != 0
    }
}

fn from_cval(c: &CVal) -> Option<KConst> {
    if c.has_xz() || c.width > WIDE {
        return None;
    }
    let mut bits = 0u128;
    for (i, w) in c.v.iter().enumerate() {
        bits |= u128::from(*w) << (32 * i);
    }
    Some(KConst {
        width: c.width,
        signed: c.signed,
        bits: bits & mask(c.width),
    })
}

/// `k` resized to `w` bits: extended by its sign when `ext_signed`, else with zeros, or cut.
fn resized(k: &KConst, w: u32, ext_signed: bool, signed: bool) -> KConst {
    let v = if w <= k.width {
        k.bits & mask(w)
    } else if ext_signed {
        sx(k.bits, k.width).cast_unsigned() & mask(w)
    } else {
        k.bits
    };
    KConst {
        width: w,
        signed,
        bits: v,
    }
}

/// The operands of a node that [`kval`] can evaluate, or `None` for a node it cannot.
fn kids(e: &Expr) -> Option<Vec<u32>> {
    Some(match e {
        Expr::Unary { a, .. }
        | Expr::Repl { a, .. }
        | Expr::Conv { a, .. }
        | Expr::Reorder { a, .. }
        | Expr::Member { base: a, .. } => vec![*a],
        Expr::Binary { op, a, b, .. } => match op {
            BinOp::Pow | BinOp::Ceq | BinOp::Cne | BinOp::Weq | BinOp::Wne => return None,
            _ => vec![*a, *b],
        },
        Expr::Cond { c, a, b, .. } => vec![*c, *a, *b],
        Expr::Concat { items, .. } => items.clone(),
        Expr::Sys { name, args, .. } if name == "$signed" || name == "$unsigned" => args.clone(),
        _ => return None,
    })
}

/// The value of expression `e` when it is a constant of at most 128 bits, with the variables
/// of `Cx::known` as constants; `None` when it is not.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn kval(cx: &Cx<'_>, e: u32) -> R<Option<KConst>> {
    enum Step {
        Enter(u32),
        Exit(u32, usize),
    }
    let mut steps = vec![Step::Enter(e)];
    let mut vals: Vec<KConst> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Enter(i) => match node(cx, i)? {
                _ if cx.known_expr.contains_key(&i) => vals.push(cx.known_expr[&i]),
                Expr::Const { .. } => match cval(cx, i)?.as_ref().and_then(from_cval) {
                    Some(k) => vals.push(k),
                    None => return Ok(None),
                },
                Expr::Ref { var, .. } => {
                    // An unpacked array or struct is stored as bits, but it is no constant.
                    if !super::is_bits(cx, i) {
                        return Ok(None);
                    }
                    let t = ty_of(cx, i)?;
                    match cx.known.get(var) {
                        Some(k) if k.width == t.width => vals.push(KConst {
                            width: t.width,
                            signed: t.signed,
                            bits: k.bits,
                        }),
                        _ => return Ok(None),
                    }
                }
                other => {
                    let Some(ks) = kids(other) else {
                        return Ok(None);
                    };
                    steps.push(Step::Exit(i, ks.len()));
                    steps.extend(ks.into_iter().rev().map(Step::Enter));
                }
            },
            Step::Exit(i, n) => {
                let at = vals
                    .len()
                    .checked_sub(n)
                    .ok_or_else(|| Diagnostic::new(RTL0252, "the operand stack is short"))?;
                let args = vals.split_off(at);
                match fold(cx, i, &args)? {
                    Some(k) => vals.push(k),
                    None => return Ok(None),
                }
            }
        }
    }
    Ok(vals.pop())
}

/// What the static part of a loop condition says about its iterations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopBound {
    /// A conjunct is false whatever the other conjuncts are: the loop runs no further.
    Over,
    /// A conjunct is a constant or limits a loop variable by a value of known range, so the
    /// loop ends when that conjunct is false, as the unroll limit allows.
    Bounded,
    /// No conjunct bounds the loop.
    Unbounded,
}

/// The number of low bits of `e` that can be set: the bits above them are zero because `e`
/// is an unsigned value that was extended to its width.
fn live_bits(cx: &Cx<'_>, e: u32) -> R<u32> {
    let mut n = ty_of(cx, e)?.width;
    let mut cur = e;
    while let Expr::Conv { kind, a, .. } = node(cx, cur)? {
        let (to, from) = (ty_of(cx, cur)?, ty_of(cx, *a)?);
        match kind {
            ConvKind::Keep => {}
            ConvKind::Resize => {
                if from.signed || from.width > to.width {
                    break;
                }
                n = n.min(from.width);
            }
        }
        cur = *a;
    }
    Ok(n)
}

/// Whether the compare `e` of a constant and a value of limited range is false for every
/// value in that range (`Some(true)`), or is such a compare at all (`Some(false)`).
fn range_compare(cx: &Cx<'_>, e: u32) -> R<Option<bool>> {
    let Expr::Binary { op, a, b, .. } = node(cx, e)? else {
        return Ok(None);
    };
    if !matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return Ok(None);
    }
    let (ka, kb) = (kval(cx, *a)?, kval(cx, *b)?);
    // `x op c` with the dynamic operand `x`; a constant on the left swaps the compare.
    let (x, k, op) = match (ka, kb) {
        (None, Some(k)) => (*a, k, *op),
        (Some(k), None) => (
            *b,
            k,
            match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                _ => BinOp::Le,
            },
        ),
        _ => return Ok(None),
    };
    let width = ty_of(cx, x)?.width;
    let n = live_bits(cx, x)?;
    if n >= width || n > 120 || width >= WIDE {
        return Ok(None);
    }
    let both = ty_of(cx, *a)?.signed && ty_of(cx, *b)?.signed;
    let c = if both {
        sx(k.bits, k.width)
    } else {
        match i128::try_from(k.bits) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        }
    };
    let max = (1i128 << n) - 1;
    Ok(Some(match op {
        BinOp::Lt => c <= 0,
        BinOp::Le => c < 0,
        BinOp::Gt => max <= c,
        _ => max < c,
    }))
}

/// Whether expression `e` reads a variable of `Cx::known`.
fn reads_known(cx: &Cx<'_>, e: u32) -> R<bool> {
    let mut todo = vec![e];
    while let Some(i) = todo.pop() {
        let n = node(cx, i)?;
        if let Expr::Ref { var, .. } = n
            && cx.known.contains_key(var)
        {
            return Ok(true);
        }
        todo.extend(expr_kids(cx, n));
    }
    Ok(false)
}

/// What the conjuncts of loop condition `e` say about the end of the loop, with the variables
/// of `Cx::known` as constants. A conjunct that reads such a variable and is a constant, or that
/// compares a constant with a value narrower than the compare (a bound whose static maximum is
/// the largest value of those bits), limits the loop; one that is false for every such value
/// ends it.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn loop_bound(cx: &Cx<'_>, e: u32) -> R<LoopBound> {
    let mut bounded = false;
    let mut todo = vec![e];
    while let Some(i) = todo.pop() {
        match node(cx, i)? {
            Expr::Binary {
                op: BinOp::Land,
                a,
                b,
                ..
            } => {
                todo.push(*b);
                todo.push(*a);
                continue;
            }
            Expr::Conv { a, .. } if ty_of(cx, *a)?.width <= ty_of(cx, i)?.width => {
                todo.push(*a);
                continue;
            }
            _ => {}
        }
        // A conjunct bounds the loop only when it reads a variable that the loop itself
        // keeps constant: one that no iteration changes never ends the loop.
        if let Some(k) = kval(cx, i)? {
            if k.bits == 0 {
                return Ok(LoopBound::Over);
            }
            bounded |= reads_known(cx, i)?;
        } else {
            match range_compare(cx, i)? {
                Some(true) => return Ok(LoopBound::Over),
                Some(false) => bounded |= reads_known(cx, i)?,
                None => {}
            }
        }
    }
    Ok(if bounded {
        LoopBound::Bounded
    } else {
        LoopBound::Unbounded
    })
}

#[allow(clippy::too_many_lines, reason = "one arm per kind of node")]
fn fold(cx: &Cx<'_>, i: u32, args: &[KConst]) -> R<Option<KConst>> {
    let e = node(cx, i)?;
    let t = ty_of(cx, i)?;
    if t.width > WIDE || args.iter().any(|a| a.width > WIDE) {
        return Ok(None);
    }
    let w = t.width;
    let k = |bits: u128| KConst {
        width: w,
        signed: t.signed,
        bits: bits & mask(w),
    };
    let flag = |b: bool| KConst {
        width: w,
        signed: t.signed,
        bits: u128::from(b),
    };
    Ok(Some(match e {
        Expr::Unary { op, .. } => {
            let x = args[0];
            match op {
                UnaryOp::Plus => k(x.bits),
                UnaryOp::Neg => k(x.bits.wrapping_neg()),
                UnaryOp::Not => k(!x.bits),
                UnaryOp::AndR => flag(x.bits == mask(x.width)),
                UnaryOp::OrR => flag(x.bits != 0),
                UnaryOp::XorR => flag(x.bits.count_ones() % 2 == 1),
                UnaryOp::NandR => flag(x.bits != mask(x.width)),
                UnaryOp::NorR | UnaryOp::Lnot => flag(x.bits == 0),
                UnaryOp::XnorR => flag(x.bits.count_ones().is_multiple_of(2)),
            }
        }
        Expr::Binary { op, a, b, .. } => {
            let (x, y) = (args[0], args[1]);
            let (sa, sb) = (ty_of(cx, *a)?.signed, ty_of(cx, *b)?.signed);
            let both = sa && sb;
            match op {
                BinOp::Add => k(x.bits.wrapping_add(y.bits)),
                BinOp::Sub => k(x.bits.wrapping_sub(y.bits)),
                BinOp::Mul => k(x.bits.wrapping_mul(y.bits)),
                BinOp::And => k(x.bits & y.bits),
                BinOp::Or => k(x.bits | y.bits),
                BinOp::Xor => k(x.bits ^ y.bits),
                BinOp::Xnor => k(!(x.bits ^ y.bits)),
                BinOp::Div | BinOp::Mod => {
                    if y.bits == 0 {
                        return Ok(None);
                    }
                    if both {
                        let (p, q) = (sx(x.bits, x.width), sx(y.bits, y.width));
                        k(if *op == BinOp::Div {
                            p.wrapping_div(q)
                        } else {
                            p.wrapping_rem(q)
                        }
                        .cast_unsigned())
                    } else {
                        k(if *op == BinOp::Div {
                            x.bits / y.bits
                        } else {
                            x.bits % y.bits
                        })
                    }
                }
                BinOp::Eq => flag(x.bits == y.bits),
                BinOp::Ne => flag(x.bits != y.bits),
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let ord = if both {
                        sx(x.bits, x.width).cmp(&sx(y.bits, y.width))
                    } else {
                        x.bits.cmp(&y.bits)
                    };
                    flag(match op {
                        BinOp::Lt => ord.is_lt(),
                        BinOp::Le => ord.is_le(),
                        BinOp::Gt => ord.is_gt(),
                        _ => ord.is_ge(),
                    })
                }
                BinOp::Land => flag(x.truth() && y.truth()),
                BinOp::Lor => flag(x.truth() || y.truth()),
                BinOp::Limp => flag(!x.truth() || y.truth()),
                BinOp::Leqv => flag(x.truth() == y.truth()),
                BinOp::Shl | BinOp::Ashl => k(if y.bits >= u128::from(w) {
                    0
                } else {
                    x.bits << y.bits
                }),
                BinOp::Shr => k(if y.bits >= u128::from(w) {
                    0
                } else {
                    x.bits >> y.bits
                }),
                BinOp::Ashr => {
                    if sa {
                        let sh = if y.bits >= u128::from(w) {
                            w.saturating_sub(1)
                        } else {
                            u32::try_from(y.bits).unwrap_or(0)
                        };
                        k((sx(x.bits, w) >> sh).cast_unsigned())
                    } else {
                        k(if y.bits >= u128::from(w) {
                            0
                        } else {
                            x.bits >> y.bits
                        })
                    }
                }
                BinOp::Pow | BinOp::Ceq | BinOp::Cne | BinOp::Weq | BinOp::Wne => return Ok(None),
            }
        }
        Expr::Cond { .. } => {
            let chosen = if args[0].truth() { args[1] } else { args[2] };
            k(chosen.bits)
        }
        Expr::Concat { .. } => {
            let mut v = 0u128;
            let mut total = 0u32;
            for a in args {
                total += a.width;
                if total > WIDE {
                    return Ok(None);
                }
                v = if a.width >= WIDE { 0 } else { v << a.width } | a.bits;
            }
            k(v)
        }
        Expr::Repl { count, .. } => {
            let a = args[0];
            let mut v = 0u128;
            for _ in 0..*count {
                v = if a.width >= WIDE { 0 } else { v << a.width } | a.bits;
            }
            if u64::from(*count) * u64::from(a.width) > u64::from(WIDE) {
                return Ok(None);
            }
            k(v)
        }
        Expr::Conv { kind, a, .. } => {
            let from = ty_of(cx, *a)?;
            let to = if *kind == ConvKind::Resize {
                w
            } else {
                from.width
            };
            resized(&args[0], to, from.signed, t.signed)
        }
        Expr::Reorder { block, .. } => {
            // Blocks of `block` bits from the right, written in reverse order (IEEE 1800-2023
            // 11.4.14.2): the right-most block becomes the most significant one.
            let a = args[0];
            let (n, block) = (a.width, *block);
            if block == 0 || block >= n {
                return Ok(Some(a));
            }
            let mut v = 0u128;
            let mut low = 0;
            while low < n {
                let w = block.min(n - low);
                let part = a.bits >> low
                    & if w >= WIDE {
                        u128::MAX
                    } else {
                        (1u128 << w) - 1
                    };
                v = if w >= WIDE { 0 } else { v << w } | part;
                low += w;
            }
            k(v)
        }
        Expr::Member { lo, .. } => {
            if *lo >= WIDE {
                return Ok(None);
            }
            k(args[0].bits >> lo)
        }
        Expr::Sys { args: ops, .. } => {
            let from = ty_of(cx, ops.first().copied().unwrap_or(i))?;
            resized(&args[0], w, from.signed, t.signed)
        }
        _ => return Ok(None),
    }))
}

// ----- case items -----

/// The words of a constant, as a `CVal` of the type of the kind that it came from.
fn cval_of(k: &KConst) -> CVal {
    let n = (k.width as usize).div_ceil(32);
    let mut v = vec![0u32; n];
    for (i, w) in v.iter_mut().enumerate() {
        *w = u32::try_from((k.bits >> (32 * i)) & u128::from(u32::MAX)).unwrap_or(0);
    }
    CVal {
        width: k.width,
        signed: k.signed,
        v,
        x: vec![0; n],
        z: vec![0; n],
    }
}

/// The match of a constant item `c` against the selector `s` (IEEE 1800-2023 12.5 and 12.5.1),
/// both without x or z in the selector.
///
/// A plain `case` item with an x or z bit never matches a two-state selector. A `casez` item
/// has z bits as wildcards, and an x bit never matches. `casex` and `case inside` have both
/// as wildcards.
fn match_const(kind: CaseKind, s: &CVal, c: &CVal) -> bool {
    let w = s.width.max(c.width);
    let sgn = s.signed && c.signed;
    let (s, c) = (s.resized(w, sgn, sgn), c.resized(w, sgn, sgn));
    let (xs, zs) = (any_set(&c.x), any_set(&c.z));
    match kind {
        CaseKind::Case if xs || zs => return false,
        CaseKind::Casez if xs => return false,
        _ => {}
    }
    (0..w).all(|i| {
        let wild = match kind {
            CaseKind::Case => false,
            CaseKind::Casez => word_get(&c.z, i),
            CaseKind::Casex | CaseKind::Inside => word_get(&c.x, i) || word_get(&c.z, i),
        };
        wild || word_get(&s.v, i) == word_get(&c.v, i)
    })
}

/// Whether item `item` matches selector `sel` when both are constants, `None` when either is
/// not.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn static_hit(cx: &Cx<'_>, kind: CaseKind, sel: u32, item: u32) -> R<Option<bool>> {
    let Some(s) = kval(cx, sel)? else {
        return case_equal(cx, kind, sel, item);
    };
    let c = match cval(cx, item)? {
        Some(c) => c,
        None => match kval(cx, item)? {
            Some(k) => cval_of(&k),
            None => return Ok(None),
        },
    };
    Ok(Some(match_const(kind, &cval_of(&s), &c)))
}

/// A plain `case` with a constant selector that has an x or z bit compares by case equality
/// (IEEE 1800-2023 12.5): an item matches only with the same value, x and z bits, so with no
/// such item the default is taken; an item that is not a constant never matches. `None` for
/// any other selector or kind of `case`.
fn case_equal(cx: &Cx<'_>, kind: CaseKind, sel: u32, item: u32) -> R<Option<bool>> {
    if kind != CaseKind::Case {
        return Ok(None);
    }
    let Some(s) = cval(cx, sel)?.filter(CVal::has_xz) else {
        return Ok(None);
    };
    let c = match cval(cx, item)? {
        Some(c) => c,
        None => match kval(cx, item)? {
            Some(k) => cval_of(&k),
            // A signal is two-valued, so case equality with the unknown selector never holds.
            None => return Ok(Some(false)),
        },
    };
    let w = s.width.max(c.width);
    let sgn = s.signed && c.signed;
    let (s, c) = (s.resized(w, sgn, sgn), c.resized(w, sgn, sgn));
    Ok(Some(s.v == c.v && s.x == c.x && s.z == c.z))
}

/// The one selector value that a constant item of a plain `case` matches, as the words of a
/// value of the selector's width; `None` for an item that matches no selector value.
pub(crate) type CaseKey = Option<Vec<u32>>;

/// The [`CaseKey`] of item `item` against selector `sel` of a plain `case`, or `None` when the
/// item is not a constant or has an x or z bit (IEEE 1800-2023 12.5).
///
/// The item and the selector are compared in the width of the wider one, sign-extended only
/// when both are signed, as [`case_hit`] compares them. An item matches the selector value
/// that is its low bits when that value, extended back, gives the item again; else no value.
/// Two items with different keys can never match the same selector value.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn case_key(cx: &Cx<'_>, sel: u32, item: u32) -> R<Option<CaseKey>> {
    let c = match cval(cx, item)? {
        Some(c) if c.has_xz() => return Ok(None),
        Some(c) => c,
        None => match kval(cx, item)? {
            Some(k) => cval_of(&k),
            None => return Ok(None),
        },
    };
    let t = ty_of(cx, sel)?;
    let w = t.width.max(c.width);
    let sgn = t.signed && c.signed;
    let full = c.resized(w, sgn, sgn);
    let low = full.resized(t.width, false, sgn);
    let back = low.resized(w, sgn, sgn);
    Ok(Some((back.v == full.v).then_some(low.v)))
}

/// The widest selector whose values [`covers_all`] enumerates, in bits.
const COVER_WIDTH: u32 = 16;
/// The most selector values times item constants that [`covers_all`] compares.
const COVER_WORK: u64 = 1 << 22;

/// Whether `s` is inside the range `lo` to `hi` (IEEE 1800-2023 11.4.13, page 289): the value and
/// the bounds take the width of the widest and are signed only when all are (11.8.1, page 302,
/// and 11.8.2: one unsigned operand makes the compares unsigned); a bound `None` is
/// `$` and holds. A range with `lo > hi` is empty.
fn range_match(s: &KConst, lo: Option<&KConst>, hi: Option<&KConst>) -> bool {
    let mut w = s.width;
    let mut sgn = s.signed;
    for k in [lo, hi].into_iter().flatten() {
        w = w.max(k.width);
        sgn &= k.signed;
    }
    let s = resized(s, w, sgn, sgn);
    let le = |a: &KConst, b: &KConst| {
        let (a, b) = (resized(a, w, sgn, sgn), resized(b, w, sgn, sgn));
        if sgn {
            sx(a.bits, w) <= sx(b.bits, w)
        } else {
            a.bits <= b.bits
        }
    };
    lo.is_none_or(|l| le(l, &s)) && hi.is_none_or(|h| le(&s, h))
}

/// Whether bound `e` of a range has x or z bits, so that no value is inside the range: the
/// comparison is x, and an item matches only on 1'b1 (IEEE 1800-2023 12.5.4, page 324).
fn bound_xz(cx: &Cx<'_>, e: Option<u32>) -> R<bool> {
    Ok(match e {
        Some(e) => cval(cx, e)?.is_some_and(|c| c.has_xz()),
        None => false,
    })
}

/// Whether the range `lo` to `hi` of a `case inside` item matches selector `sel` when all are
/// constants, `None` when one is not. A bound with x or z bits gives no match. A bound `None`
/// is `$`.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn static_range_hit(
    cx: &Cx<'_>,
    sel: u32,
    (lo, hi): (Option<u32>, Option<u32>),
) -> R<Option<bool>> {
    if bound_xz(cx, lo)? || bound_xz(cx, hi)? {
        return Ok(Some(false));
    }
    let Some(s) = kval(cx, sel)? else {
        return Ok(None);
    };
    let mut bounds = [None, None];
    for (slot, e) in bounds.iter_mut().zip([lo, hi]) {
        if let Some(e) = e {
            match kval(cx, e)? {
                Some(k) => *slot = Some(k),
                None => return Ok(None),
            }
        }
    }
    Ok(Some(range_match(
        &s,
        bounds[0].as_ref(),
        bounds[1].as_ref(),
    )))
}

/// The operand of selector `sel` below its extensions, and the extensions from the operand
/// outwards, each as the type of its operand and the type of its result. An item that is wider
/// than the selector extends it (IEEE 1800-2023 12.5, 11.6.1), so the selector has no more
/// values than that operand. A conversion that narrows ends the walk.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
fn extended_from(cx: &Cx<'_>, sel: u32) -> R<(u32, Vec<(Ty, Ty)>)> {
    let mut cur = sel;
    let mut steps = Vec::new();
    while let Expr::Conv { a, .. } = node(cx, cur)? {
        let (from, to) = (ty_of(cx, *a)?, ty_of(cx, cur)?);
        if from.width > to.width {
            break;
        }
        steps.push((from, to));
        cur = *a;
    }
    steps.reverse();
    Ok((cur, steps))
}

/// Whether the items `matches` and the ranges `ranges` match every two-state value of the
/// selector `sel`, so that the selector, which the lowering keeps two-state, always matches an
/// item (IEEE 1800-2023 12.5). The values are those of the operand that `sel` extends
/// ([`extended_from`]), each extended as `sel` does.
///
/// `false` when an item is not a constant, when that operand is wider than 16 bits or is
/// extended to more than 128 bits, or when the values times the items are above 2^22, which
/// bounds the work. A range with a bound that has x or z bits matches nothing.
///
/// # Errors
/// A diagnostic when the exchange is malformed.
pub(crate) fn covers_all(
    cx: &Cx<'_>,
    kind: CaseKind,
    sel: u32,
    (matches, ranges): (&[u32], &[InsideItem]),
) -> R<bool> {
    let (base, steps) = extended_from(cx, sel)?;
    let t = ty_of(cx, base)?;
    let count = matches.len() + ranges.len();
    if t.width > COVER_WIDTH || steps.iter().any(|(_, to)| to.width > WIDE) || count == 0 {
        return Ok(false);
    }
    let values = 1u64 << t.width;
    if values.saturating_mul(count as u64) > COVER_WORK {
        return Ok(false);
    }
    let mut items = Vec::with_capacity(matches.len());
    for m in matches {
        match cval(cx, *m)? {
            Some(c) => items.push(c),
            None => return Ok(false),
        }
    }
    let mut spans: Vec<(Option<KConst>, Option<KConst>)> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if bound_xz(cx, r.lo)? || bound_xz(cx, r.hi)? {
            continue;
        }
        let mut b = [None, None];
        for (slot, e) in b.iter_mut().zip([r.lo, r.hi]) {
            if let Some(e) = e {
                match cval(cx, e)?.as_ref().and_then(from_cval) {
                    Some(k) => *slot = Some(k),
                    None => return Ok(false),
                }
            }
        }
        spans.push((b[0], b[1]));
    }
    for v in 0..values {
        let base = KConst {
            width: t.width,
            signed: t.signed,
            bits: u128::from(v),
        };
        let k = steps.iter().fold(base, |k, (from, to)| {
            resized(&k, to.width, from.signed, to.signed)
        });
        let s = cval_of(&k);
        let hit = items.iter().any(|c| match_const(kind, &s, c))
            || spans
                .iter()
                .any(|(lo, hi)| range_match(&k, lo.as_ref(), hi.as_ref()));
        if !hit {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The one-bit match of item `item` against the lowered selector `sel`, which is the value of
/// expression `sel_e`. A constant item is compared by its bits as `match_const` says; any
/// other item is compared for equality, because two-state data has no x or z to match.
///
/// # Errors
/// The errors of lowering the item and of the ops.
pub(crate) fn case_hit(
    cx: &mut Cx<'_>,
    rd: &mut dyn Reads,
    kind: CaseKind,
    (sel, sel_e): (ValueId, u32),
    item: u32,
    span: &Span,
) -> R<ValueId> {
    let sel_signed = ty_of(cx, sel_e)?.signed;
    if let Some(c) = cval(cx, item)? {
        let (xs, zs) = (any_set(&c.x), any_set(&c.z));
        let never = match kind {
            CaseKind::Case => xs || zs,
            CaseKind::Casez => xs,
            CaseKind::Casex | CaseKind::Inside => false,
        };
        if never {
            return int_const(cx, 1, 0, span);
        }
        // A plain `case` item has no wildcard bits here, so the compare is plain equality.
        let c = if kind == CaseKind::Casez {
            // Only the z bits are wildcards.
            CVal {
                x: vec![0; c.x.len()],
                ..c
            }
        } else {
            c
        };
        return wild_compare(cx, sel, sel_signed, &c, false, span);
    }
    let it = expr(cx, rd, item)?;
    let ti = ty_of(cx, item)?;
    let w = super::width(cx, sel).max(super::width(cx, it));
    let sgn = sel_signed && ti.signed;
    let a = resize_at(cx, sel, w, sgn, span)?;
    let b = resize_at(cx, it, w, sgn, span)?;
    icmp(cx, Pred::Eq, a, b, span)
}

/// The one-bit match of the range `lo` to `hi` of a `case inside` item against the lowered
/// selector `sel`, which is the value of expression `sel_e` (IEEE 1800-2023 12.5.4, page 324,
/// with the range rules of 11.4.13, page 289). A bound with x or z bits gives no match, because
/// an item matches only on 1'b1 and the term is 0 or x then (11.4.4, 11.4.7), which
/// `static_range_hit` decides first, so no bound here has such a bit; a bound `None` is `$`
/// and holds.
///
/// 12.5 (page 321) gives the case expression and every item expression one length and makes
/// them unsigned if any is. The worker gets that from slang (`bindMembershipExpressions`),
/// which gives every operand of the statement the statement-wide type, so the operands of an
/// exchange from the worker already agree. Here width and sign are re-derived from the
/// selector and the bounds of this one range (11.8.1, page 302, and 11.8.2), as `build_inside`
/// does for a list of one range: a guard for an exchange that does not, which can differ from
/// the statement-wide rule only for an item that mixes widths or signs.
///
/// # Errors
/// The errors of lowering the bounds and of the ops.
pub(crate) fn case_range_hit(
    cx: &mut Cx<'_>,
    rd: &mut dyn Reads,
    (sel, sel_e): (ValueId, u32),
    (lo, hi): (Option<u32>, Option<u32>),
    span: &Span,
) -> R<ValueId> {
    // A bound with x or z bits is decided before, by `static_range_hit`.
    let ts = ty_of(cx, sel_e)?;
    let (mut w, mut sgn) = (super::width(cx, sel), ts.signed);
    for e in [lo, hi].into_iter().flatten() {
        let t = ty_of(cx, e)?;
        w = w.max(t.width);
        sgn &= t.signed;
    }
    let lo_v = lo.map(|e| expr(cx, rd, e)).transpose()?;
    let hi_v = hi.map(|e| expr(cx, rd, e)).transpose()?;
    let a = resize_at(cx, sel, w, sgn, span)?;
    range_hit(cx, a, (w, sgn), (lo_v, hi_v), span)
}

// ----- compound assignment -----

/// The constant that op `v` makes, when it is a `const` of at most 128 bits.
pub(crate) fn const_of(cx: &Cx<'_>, v: ValueId) -> Option<(u32, u128)> {
    craft_word::affine::const_of(cx.ir, v)
}

/// The value of `v` when the ops above it are constants: `const`, extensions, extracts and sums,
/// differences and products of those, of at most 128 bits. The ops of a computed index that
/// fold to a constant give the offset of a write.
pub(crate) fn const_cone(cx: &Cx<'_>, v: ValueId) -> Option<(u32, u128)> {
    enum Step {
        Enter(ValueId),
        Exit(ValueId),
    }
    let ir = &*cx.ir;
    let mut steps = vec![Step::Enter(v)];
    let mut vals: std::collections::BTreeMap<ValueId, (u32, u128)> =
        std::collections::BTreeMap::new();
    while let Some(s) = steps.pop() {
        match s {
            Step::Enter(x) => {
                if vals.contains_key(&x) {
                    continue;
                }
                let op = ir.value_op(x);
                match ir.op_kind(op) {
                    OpKind::Const => {
                        vals.insert(x, const_of(cx, x)?);
                    }
                    OpKind::Zext
                    | OpKind::Sext
                    | OpKind::Extract
                    | OpKind::Add
                    | OpKind::Sub
                    | OpKind::Mul => {
                        steps.push(Step::Exit(x));
                        steps.extend(ir.op_args(op).into_iter().map(Step::Enter));
                    }
                    _ => return None,
                }
            }
            Step::Exit(x) => {
                let op = ir.value_op(x);
                let w = ir.value_width(x);
                if w > WIDE {
                    return None;
                }
                let args: Vec<(u32, u128)> = ir
                    .op_args(op)
                    .iter()
                    .map(|a| vals.get(a).copied())
                    .collect::<Option<_>>()?;
                let first = *args.first()?;
                let r = match ir.op_kind(op) {
                    OpKind::Zext => first.1,
                    OpKind::Sext => sx(first.1, first.0).cast_unsigned(),
                    OpKind::Extract => first.1 >> ir.op_attr(op)[0],
                    OpKind::Add => args.iter().fold(0u128, |a, b| a.wrapping_add(b.1)),
                    OpKind::Sub => first.1.wrapping_sub(args.get(1)?.1),
                    _ => first.1.wrapping_mul(args.get(1)?.1),
                };
                vals.insert(x, (w, r & mask(w)));
            }
        }
    }
    vals.get(&v).copied()
}

/// Bits `lo` to `lo + width` (at most 128) of value `v` when they come from one constant of any
/// width: the value is looked through extracts, extensions and the parts of a concatenation. The
/// constant struct that a subroutine takes as an argument is such a value.
pub(crate) fn const_extract(cx: &Cx<'_>, v: ValueId, lo: u32, width: u32) -> Option<u128> {
    if width > WIDE {
        return None;
    }
    let ir = &*cx.ir;
    let (mut cur, mut lo) = (v, lo);
    loop {
        // The bits must be inside the value: neighbouring bits are never read.
        if u64::from(lo) + u64::from(width) > u64::from(ir.value_width(cur)) {
            return None;
        }
        let op = ir.value_op(cur);
        let args = ir.op_args(op);
        match ir.op_kind(op) {
            OpKind::Const => {
                let bits = ir.const_bits(op);
                let mut out = 0u128;
                for j in 0..width {
                    if bits.bit(lo + j) {
                        out |= 1u128 << j;
                    }
                }
                return Some(out);
            }
            OpKind::Extract => {
                lo += ir.op_attr(op)[0];
                cur = *args.first()?;
            }
            OpKind::Zext => {
                let a = *args.first()?;
                if u64::from(lo) + u64::from(width) > u64::from(ir.value_width(a)) {
                    return None;
                }
                cur = a;
            }
            OpKind::Concat => {
                // The first operand is the most significant.
                let mut at = 0u32;
                let mut found = None;
                for a in args.iter().rev() {
                    let w = ir.value_width(*a);
                    if lo >= at && u64::from(lo) + u64::from(width) <= u64::from(at) + u64::from(w)
                    {
                        found = Some((*a, lo - at));
                        break;
                    }
                    at += w;
                }
                let (a, l) = found?;
                cur = a;
                lo = l;
            }
            _ => return None,
        }
    }
}

/// A constant of `width` bits, wrapped.
///
/// # Errors
/// The errors of the op.
pub(crate) fn const_value(cx: &mut Cx<'_>, width: u32, v: u128, span: &Span) -> R<ValueId> {
    if width <= WIDE {
        let words: Vec<u32> = (0..(width as usize).div_ceil(32))
            .map(|i| u32::try_from((v >> (32 * i)) & u128::from(u32::MAX)).unwrap_or(0))
            .collect();
        let mut words = words;
        if !width.is_multiple_of(32)
            && let Some(last) = words.last_mut()
        {
            *last &= (1u32 << (width % 32)) - 1;
        }
        let bits = Bits::from_words(width, &words)?;
        return emit(cx, OpSpec::Const(&bits), span);
    }
    int_const(cx, width, v.cast_signed(), span)
}

/// `a op b` for a compound assignment `a op= b`, in the width of `a`. The operands extend to
/// the wider of the two, by their sign only when both are signed (IEEE 1800-2023 11.8.2), and
/// the result is cut to the width of `a`. A shift amount is not extended. A division by zero is
/// 0 for a two-state `a` and a don't care for a four-state one. Two constants fold.
///
/// # Errors
/// `RTL0252` for an operator that has no compound form, and the errors of the ops.
pub(crate) fn compound(
    cx: &mut Cx<'_>,
    op: BinOp,
    (a, a_ty): (ValueId, Ty),
    (b, b_signed): (ValueId, bool),
    span: &Span,
) -> R<ValueId> {
    let wa = super::width(cx, a);
    let ext_signed = a_ty.signed && b_signed;
    let wb = super::width(cx, b);
    if let (Some((_, x)), Some((_, y))) = (const_of(cx, a), const_of(cx, b))
        && wa <= WIDE
        && wb <= WIDE
        && let Some(r) = fold_compound(op, (wa, x, a_ty.signed), (wb, y, b_signed))
    {
        return const_value(cx, wa, r, span);
    }
    let shifts = matches!(op, BinOp::Shl | BinOp::Ashl | BinOp::Shr | BinOp::Ashr);
    let w = wa.max(wb);
    let (av, bv) = if shifts {
        (a, b)
    } else {
        (
            resize_at(cx, a, w, ext_signed, span)?,
            resize_at(cx, b, w, ext_signed, span)?,
        )
    };
    let r = match op {
        BinOp::Add => nary(cx, OpKind::Add, &[av, bv], span)?,
        BinOp::Sub => nary(cx, OpKind::Sub, &[av, bv], span)?,
        BinOp::Mul => nary(cx, OpKind::Mul, &[av, bv], span)?,
        BinOp::And => nary(cx, OpKind::And, &[av, bv], span)?,
        BinOp::Or => nary(cx, OpKind::Or, &[av, bv], span)?,
        BinOp::Xor => nary(cx, OpKind::Xor, &[av, bv], span)?,
        BinOp::Div | BinOp::Mod => {
            let kind = match (op, ext_signed) {
                (BinOp::Div, true) => OpKind::DivS,
                (BinOp::Div, false) => OpKind::DivU,
                (_, true) => OpKind::ModS,
                (_, false) => OpKind::ModU,
            };
            let q = nary(cx, kind, &[av, bv], span)?;
            if a_ty.four {
                q
            } else {
                let zero = int_const(cx, w, 0, span)?;
                let is0 = icmp(cx, Pred::Eq, bv, zero, span)?;
                super::mux(cx, is0, zero, q, span)?
            }
        }
        BinOp::Shl | BinOp::Ashl => shift(cx, OpKind::Shl, av, bv, span)?,
        BinOp::Shr => shift(cx, OpKind::ShrU, av, bv, span)?,
        BinOp::Ashr => {
            let kind = if a_ty.signed {
                OpKind::ShrS
            } else {
                OpKind::ShrU
            };
            shift(cx, kind, av, bv, span)?
        }
        _ => {
            return Err(err(
                cx,
                RTL0252,
                span,
                "this operator has no compound assignment form",
            ));
        }
    };
    resize_at(cx, r, wa, false, span)
}

/// The compound operation on constants, `None` for a division by zero.
fn fold_compound(
    op: BinOp,
    (wa, x, sa): (u32, u128, bool),
    (wb, y, sb): (u32, u128, bool),
) -> Option<u128> {
    let ext = sa && sb;
    let w = wa.max(wb);
    let ex = |v: u128, wv: u32| {
        if ext {
            sx(v, wv).cast_unsigned() & mask(w)
        } else {
            v
        }
    };
    let (p, q) = (ex(x, wa), ex(y, wb));
    let r = match op {
        BinOp::Add => p.wrapping_add(q),
        BinOp::Sub => p.wrapping_sub(q),
        BinOp::Mul => p.wrapping_mul(q),
        BinOp::And => p & q,
        BinOp::Or => p | q,
        BinOp::Xor => p ^ q,
        BinOp::Div | BinOp::Mod => {
            if q & mask(w) == 0 {
                return None;
            }
            if ext {
                let (s, t) = (sx(p, w), sx(q, w));
                (if op == BinOp::Div {
                    s.wrapping_div(t)
                } else {
                    s.wrapping_rem(t)
                })
                .cast_unsigned()
            } else if op == BinOp::Div {
                p / q
            } else {
                p % q
            }
        }
        BinOp::Shl | BinOp::Ashl => {
            if y >= u128::from(wa) {
                0
            } else {
                x << y
            }
        }
        BinOp::Shr => {
            if y >= u128::from(wa) {
                0
            } else {
                x >> y
            }
        }
        BinOp::Ashr => {
            if sa {
                let sh = if y >= u128::from(wa) {
                    wa.saturating_sub(1)
                } else {
                    u32::try_from(y).unwrap_or(0)
                };
                (sx(x, wa) >> sh).cast_unsigned()
            } else if y >= u128::from(wa) {
                0
            } else {
                x >> y
            }
        }
        _ => return None,
    };
    Some(r & mask(wa))
}

// ----- wrappers -----

/// An op of the module of `cx` that carries `span`; returns its first value.
///
/// # Errors
/// The errors of the op.
pub(crate) fn emit_op(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> R<ValueId> {
    emit(cx, spec, span)
}

/// `w` bits that are all 0 or all 1.
///
/// # Errors
/// The errors of the op.
pub(crate) fn fill(cx: &mut Cx<'_>, w: u32, one: bool, span: &Span) -> R<ValueId> {
    if w <= 128 {
        let v = if one { u128::MAX >> (128 - w) } else { 0 };
        return const_value(cx, w, v, span);
    }
    let bit = const_value(cx, 1, u128::from(one), span)?;
    emit_op(cx, OpSpec::Replicate { a: bit, count: w }, span)
}

/// The truth value of `v` as one bit.
///
/// # Errors
/// The errors of the op.
pub(crate) fn truth_value(cx: &mut Cx<'_>, v: ValueId, span: &Span) -> R<ValueId> {
    truth_at(cx, v, span)
}

/// Bits `[low, low + w)` of `a`; `a` itself when that is all of it.
///
/// # Errors
/// The errors of the op.
pub(crate) fn extract_value(
    cx: &mut Cx<'_>,
    a: ValueId,
    low: u32,
    w: u32,
    span: &Span,
) -> R<ValueId> {
    extract(cx, a, low, w, span)
}

/// The packed type of an expression.
///
/// # Errors
/// `RTL0223` when the type is not packed.
pub(crate) fn packed_type(cx: &Cx<'_>, e: u32) -> R<Ty> {
    ty_of(cx, e)
}

/// The width of a value of the module of `cx`.
pub(crate) fn value_width(cx: &Cx<'_>, v: ValueId) -> u32 {
    super::width(cx, v)
}

/// The expression node `i` of the module of `cx`.
///
/// # Errors
/// `RTL0104` when `i` is not an expression of the module.
pub(crate) fn expr_node<'a>(cx: &Cx<'a>, i: u32) -> R<&'a Expr> {
    node(cx, i)
}

/// The span of an expression node.
pub(crate) fn expr_span(e: &Expr) -> Span {
    *super::span_of(e)
}

/// Every operand of an expression node, in evaluation order.
///
/// A conditional with a constant condition without x or z bits has only the operand it takes
/// (see [`taken_arm`]); the dead operand is no read.
pub(crate) fn expr_kids(cx: &Cx<'_>, e: &Expr) -> Vec<u32> {
    operands(cx, e, true)
}

/// Every operand of an expression node, also the operand of a conditional that is not taken when
/// `taken_only` is false: the scans that must see every name the module has.
pub(crate) fn operands(cx: &Cx<'_>, e: &Expr, taken_only: bool) -> Vec<u32> {
    match e {
        Expr::Const { .. } | Expr::Ref { .. } | Expr::Unsupported { .. } => Vec::new(),
        Expr::Unary { a, .. }
        | Expr::Repl { a, .. }
        | Expr::Conv { a, .. }
        | Expr::Reorder { a, .. }
        | Expr::Range { base: a, .. }
        | Expr::Member { base: a, .. }
        | Expr::Field { base: a, .. } => vec![*a],
        Expr::Binary { a, b, .. }
        | Expr::Index {
            base: a, index: b, ..
        }
        | Expr::Part {
            base: a, start: b, ..
        }
        | Expr::Assign { lhs: a, rhs: b, .. } => vec![*a, *b],
        Expr::Cond { c, a, b, .. } => match taken_arm(cx, *c, *a, *b).filter(|_| taken_only) {
            Some(arm) => vec![arm],
            None => vec![*c, *a, *b],
        },
        Expr::Inside { a, items, .. } => {
            let mut v = vec![*a];
            for it in items {
                v.extend(it.lo);
                v.extend(it.hi);
            }
            v
        }
        Expr::Concat { items, .. } | Expr::Pattern { items, .. } => items.clone(),
        Expr::Call { args, .. } | Expr::Sys { args, .. } => args.clone(),
    }
}

/// The operand that a conditional with the condition `c` takes when `c` is a constant without x
/// or z bits (IEEE 1800-2023 11.4.11), else `None`.
pub(crate) fn taken_arm(cx: &Cx<'_>, c: u32, a: u32, b: u32) -> Option<u32> {
    match super::cval(cx, c) {
        Ok(Some(k)) if !k.has_xz() => Some(if super::any_set(&k.v) { a } else { b }),
        _ => None,
    }
}

/// A constant with an x or z bit, as the three-valued evaluation of a condition needs it.
pub(crate) struct XzConst {
    /// Whether a known bit is 1: the constant is true as a condition.
    pub known_one: bool,
    /// The width in bits.
    pub width: u32,
    /// The value bits; the x and z bits are 0.
    pub value: Vec<u32>,
    /// The mask of the bits that are neither x nor z.
    pub known: Vec<u32>,
}

/// The constant that expression `e` is when it has an x or z bit; `None` for anything else.
///
/// # Errors
/// The errors of reading a constant.
pub(crate) fn xz_const(cx: &Cx<'_>, e: u32) -> R<Option<XzConst>> {
    let Some(c) = cval(cx, e)? else {
        return Ok(None);
    };
    if !c.has_xz() {
        return Ok(None);
    }
    let mut known: Vec<u32> = c.x.iter().zip(&c.z).map(|(x, z)| !(x | z)).collect();
    if !c.width.is_multiple_of(32)
        && let Some(last) = known.last_mut()
    {
        *last &= (1u32 << (c.width % 32)) - 1;
    }
    let value: Vec<u32> = c.v.iter().zip(&known).map(|(v, k)| v & k).collect();
    Ok(Some(XzConst {
        known_one: value.iter().any(|v| *v != 0),
        width: c.width,
        value,
        known,
    }))
}
