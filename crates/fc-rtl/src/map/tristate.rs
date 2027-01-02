//! Three-state drivers.
//!
//! A z on the right side of an assignment infers a three-state driver (IEEE 1800-2023 6.6.1,
//! p. 91; 10.3.2, p. 255; IEEE 1364.1-2002 5.5). The model has no z rail, so the value forms
//! that carry a z become [`Op::Tristate`] nodes (enable and value) and the net that they drive
//! carries a drive instead of a z (see `design/equivalence-check/tristates.md`).
//!
//! The forms read, by the clauses 11.4.11 (conditional operator, p. 285) and 11.4.12
//! (concatenation, p. 286):
//!
//! - a constant with z bits: each run of z bits is a driver that is never enabled, each run of
//!   other bits is the constant;
//! - `c ? a : z` and `c ? z : a`: a driver of `a` enabled by `c` (or `!c`); a nested conditional
//!   merges the enables and the values of the arms with the same operator, so `c ? (d ? a : z) :
//!   z` is enabled by `c & d`;
//! - a concatenation of such forms;
//! - a conversion that keeps width and four-state type, which is transparent.
//!
//! A z that reaches logic in another way (an operator on a z constant, a z in a replication) is
//! not a form here: the mapping leaves the signal as it is and the model refuses it with
//! `EQV0311`. A conditional whose arms are a driver net (a concatenation) and something else is
//! `EQV0134`: the enable of the merge would be per bit.
//!
//! The drivers of one net: [`crate::map::hier`] records a driver form on a net as a piece that
//! may overlap other pieces and joins the overlapping pieces with `Op::Resolve` (6.6.1, Table
//! 6-2); two plain pieces still overlap with `EQV0112`, and a plain piece that overlaps a driver
//! is resolved too, so the model raises `EQV0333` for it.
//!
//! A procedural assignment whose value carries a z is `EQV0138`: a variable has no z rail
//! ([`refuse_procedural_z`]). Net types other than `wire` and `tri` are `EQV0134`, see
//! [`refuse_net_type`].
//!
//! Costs, for `n` nodes of an assigned expression: the form walk visits each node of the
//! conditional/concatenation/conversion skeleton once (`O(n)`), each driver adds a constant
//! number of nodes, and a constant with `r` runs of z and non-z bits adds `r` nodes. The walk is
//! recursive on the skeleton and capped at [`MAX_FORM_DEPTH`], the depth of the expressions (`EQV0125` beyond). The check of a
//! procedural block is one iterative walk over its nodes.

use craft_api::coverage::Construct;
use craft_api::diag::Diagnostic;
use craft_model::ir::{Bit4, Bits4, Node as ModelNode, Op, SelectForm, SigId};

use crate::ast::{Node, Value};
use crate::codes::{EQV0125, EQV0134, EQV0138};
use crate::map::constant::truth;
use crate::map::expr::{ExprCtx, MAX_EXPR_DEPTH, child, condition_of, list_of, map_expr};

type R<T> = Result<T, Vec<Diagnostic>>;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// The forms it reads are kinds of the expression and hierarchy mapping (`ConditionalOp`,
/// `Concatenation`, `Conversion`, the literals and `Net`), which those modules list.
pub const SUPPORTED: &[Construct] = craft_api::construct_table! {
    Supported("DriveStrength", "the strength of the only driver of the bits of a net, which decides nothing, 28.12; with another driver of a bit it is EQV0134"; "Supply", "Strong", "Pull", "Weak");
};

/// The deepest nesting of conditionals, concatenations and conversions that a driver form
/// follows.
pub const MAX_FORM_DEPTH: u32 = MAX_EXPR_DEPTH;

/// The constant value of `e` if it is a literal, a node slang folded, or a parameter. Any other
/// node, among them a local or loop variable and a function argument, has none.
fn const_z(ctx: &mut ExprCtx<'_>, e: &Node) -> R<Option<Bits4>> {
    if matches!(e.kind.as_str(), "NamedValue" | "HierarchicalValue") {
        let ast = ctx.ast;
        let Some(Value::Link(l)) = e.get("symbol") else {
            return Ok(None);
        };
        // A symbol the reader refuses (a function argument) or that is not a parameter has no
        // constant value: it is no z.
        let is_parameter = ast
            .target(l)
            .ok()
            .filter(|t| !ctx.symbols.contains_key(t))
            .and_then(|t| ast.node(t).ok())
            .is_some_and(|n| n.kind == "Parameter");
        if !is_parameter {
            return Ok(None);
        }
    }
    ctx.const_of(e)
}

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

/// A value that is a driver, a plain expression or an all-z constant, before it is mapped.
#[derive(Clone, Copy)]
enum Form<'n> {
    /// No z reaches the value: map it with `map_expr`.
    Plain(&'n Node),
    /// All bits z.
    Z(u32),
    /// A driver with one enable for all bits.
    Tri { en: SigId, d: SigId },
    /// A net that is already built (a concatenation with drivers, a constant with z bits).
    Net(SigId),
}

/// Maps the value `e` of an assignment or of an input connection. The flag is true when the value
/// has a z in it, so the signal is a three-state driver (a net with a drive).
///
/// # Errors
///
/// The errors of `map_expr`, `EQV0134` for a conditional that merges a driver net with another
/// value, `EQV0125` beyond [`MAX_FORM_DEPTH`].
pub fn map_value<'a>(ctx: &mut ExprCtx<'a>, e: &'a Node) -> R<(SigId, bool)> {
    match form(ctx, e, 0)? {
        Form::Plain(n) => Ok((map_expr(ctx, n)?, false)),
        other => Ok((into_sig(ctx, other, e)?, true)),
    }
}

fn into_sig(ctx: &mut ExprCtx<'_>, f: Form<'_>, e: &Node) -> R<SigId> {
    let width = ctx.type_of(e)?.width;
    match f {
        Form::Plain(n) => map_expr(ctx, n),
        Form::Z(w) => floating(ctx, w),
        Form::Tri { en, d } => {
            let out = ctx.new_sig(width)?;
            ctx.module.nodes.push(ModelNode {
                op: Op::Tristate { en, d },
                args: Vec::new(),
                out,
            });
            Ok(out)
        }
        Form::Net(s) => Ok(s),
    }
}

/// A driver of `width` bits that is never enabled.
fn floating(ctx: &mut ExprCtx<'_>, width: u32) -> R<SigId> {
    let en = ctx.constant(Bits4::repeat(Bit4::Zero, 1))?;
    let d = ctx.constant(Bits4::repeat(Bit4::X, width))?;
    let out = ctx.new_sig(width)?;
    ctx.module.nodes.push(ModelNode {
        op: Op::Tristate { en, d },
        args: Vec::new(),
        out,
    });
    Ok(out)
}

fn form<'n>(ctx: &mut ExprCtx<'n>, e: &'n Node, depth: u32) -> R<Form<'n>> {
    if depth > MAX_FORM_DEPTH {
        return Err(one(Diagnostic::new(
            EQV0125,
            "a three-state driver form nests too deeply for the mapping",
        )));
    }
    // A streaming concatenation is no driver form: a z in it is refused by its own rule.
    if crate::map::stream::is_stream(ctx, e)? {
        return Ok(Form::Plain(e));
    }
    if let Some(bits) = const_z(ctx, e)? {
        return constant_form(ctx, e, &bits);
    }
    let ast = ctx.ast;
    match e.kind.as_str() {
        "ConditionalOp" => {
            let cond = condition_of(ast, e)?;
            let (left, right) = (child(ast, e, "left")?, child(ast, e, "right")?);
            if let Some(bits) = const_z(ctx, cond)?
                && let Some(t) = truth(&bits)
            {
                return form(ctx, if t { left } else { right }, depth + 1);
            }
            let l = form(ctx, left, depth + 1)?;
            let r = form(ctx, right, depth + 1)?;
            if matches!((&l, &r), (Form::Plain(_), Form::Plain(_))) {
                return Ok(Form::Plain(e));
            }
            merge(ctx, e, cond, l, r)
        }
        "Concatenation" => {
            let mut parts = Vec::new();
            let mut any = false;
            for op in list_of(ast, e, "operands")? {
                let f = form(ctx, op, depth + 1)?;
                any |= !matches!(f, Form::Plain(_));
                parts.push((op, f));
            }
            if !any {
                return Ok(Form::Plain(e));
            }
            let mut sigs = Vec::with_capacity(parts.len());
            for (op, f) in parts {
                sigs.push(into_sig(ctx, f, op)?);
            }
            let width = ctx.type_of(e)?.width;
            Ok(Form::Net(ctx.emit(Op::Concat, &sigs, width)?))
        }
        "Conversion" => {
            let operand = child(ast, e, "operand")?;
            let f = form(ctx, operand, depth + 1)?;
            if matches!(f, Form::Plain(_)) {
                return Ok(Form::Plain(e));
            }
            let (to, from) = (ctx.type_of(e)?, ctx.type_of(operand)?);
            if to.width != from.width || !to.four_state {
                return Err(one(Diagnostic::new(
                    EQV0134,
                    "a z reaches a conversion that changes the width or the type".to_owned(),
                )
                .with_payload(crate::ast::at_payload(e))));
            }
            Ok(f)
        }
        _ => Ok(Form::Plain(e)),
    }
}

/// A constant: plain if it has no z bit, a floating driver if all bits are z, else a
/// concatenation of floating drivers and constants.
fn constant_form<'n>(ctx: &mut ExprCtx<'n>, e: &'n Node, bits: &Bits4) -> R<Form<'n>> {
    let all = bits.bits();
    if !all.contains(&Bit4::Z) {
        return Ok(Form::Plain(e));
    }
    if all.iter().all(|b| *b == Bit4::Z) {
        return Ok(Form::Z(bits.width()));
    }
    // Maximal runs of z and of other bits, least significant first.
    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < all.len() {
        let z = all[start] == Bit4::Z;
        let mut end = start;
        while end < all.len() && (all[end] == Bit4::Z) == z {
            end += 1;
        }
        let width = u32::try_from(end - start)
            .map_err(|_| one(Diagnostic::new(EQV0125, "a constant is too wide")))?;
        parts.push(if z {
            floating(ctx, width)?
        } else {
            ctx.constant(Bits4::new(all[start..end].to_vec()))?
        });
        start = end;
    }
    parts.reverse();
    Ok(Form::Net(ctx.emit(Op::Concat, &parts, bits.width())?))
}

/// The enable and the value of an arm of a conditional, `None` for a value that is not a plain
/// driver (an all-z arm has no value, a plain arm is always enabled).
struct Arm {
    en: Option<SigId>,
    d: Option<SigId>,
}

fn arm(ctx: &mut ExprCtx<'_>, f: Form<'_>, e: &Node) -> R<Arm> {
    match f {
        Form::Plain(n) => Ok(Arm {
            en: None,
            d: Some(map_expr(ctx, n)?),
        }),
        Form::Z(_) => Ok(Arm { en: None, d: None }),
        Form::Tri { en, d } => Ok(Arm {
            en: Some(en),
            d: Some(d),
        }),
        Form::Net(_) => Err(one(Diagnostic::new(
            EQV0134,
            "a conditional merges a concatenation of drivers with another value".to_owned(),
        )
        .with_payload(crate::ast::at_payload(e)))),
    }
}

fn one_bit(ctx: &mut ExprCtx<'_>, v: bool) -> R<SigId> {
    ctx.constant(Bits4::repeat(if v { Bit4::One } else { Bit4::Zero }, 1))
}

fn merge<'n>(
    ctx: &mut ExprCtx<'n>,
    node: &Node,
    cond: &Node,
    lhs: Form<'n>,
    rhs: Form<'n>,
) -> R<Form<'n>> {
    let width = ctx.type_of(node)?.width;
    let (zl, zr) = (matches!(lhs, Form::Z(_)), matches!(rhs, Form::Z(_)));
    if zl && zr {
        return Ok(Form::Z(width));
    }
    let la = arm(ctx, lhs, node)?;
    let ra = arm(ctx, rhs, node)?;
    let c = map_expr(ctx, cond)?;
    let sel = if ctx.width(c) > 1 {
        ctx.emit(Op::RedOr, &[c], 1)?
    } else {
        c
    };
    // The arm that is z is never enabled; the other one decides the value.
    let (en, d) = if zr || zl {
        let (live, on_true) = if zr { (la, true) } else { (ra, false) };
        let gate = if on_true {
            sel
        } else {
            ctx.emit(Op::Not, &[sel], 1)?
        };
        let en = match live.en {
            Some(extra) => ctx.emit(Op::And, &[gate, extra], 1)?,
            None => gate,
        };
        (en, live.d)
    } else {
        let one = one_bit(ctx, true)?;
        let (el, er) = (la.en.unwrap_or(one), ra.en.unwrap_or(one));
        let en = ctx.emit(
            Op::Mux {
                form: SelectForm::Cond,
            },
            &[sel, el, er],
            1,
        )?;
        let (Some(dl), Some(dr)) = (la.d, ra.d) else {
            return Err(one_internal(node));
        };
        let d = ctx.emit(
            Op::Mux {
                form: SelectForm::Cond,
            },
            &[sel, dl, dr],
            width,
        )?;
        (en, Some(d))
    };
    let Some(d) = d else {
        return Err(one_internal(node));
    };
    Ok(Form::Tri { en, d })
}

fn one_internal(e: &Node) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        crate::codes::EQV0139,
        "a driver form lost its value".to_owned(),
    )
    .with_payload(crate::ast::at_payload(e)))
}

/// Refuses a net type that is not `wire` or `tri` (the same net, IEEE 1800-2023 6.6, Table 6-1,
/// p. 87) when it is one of the other resolution or pull forms.
///
/// # Errors
///
/// `EQV0134` for `tri0`, `tri1`, `triand`, `trior`, `trireg`, `wand` and `wor`.
pub fn refuse_net_type(net: &Node, name: &str) -> R<()> {
    if matches!(
        name,
        "tri0" | "tri1" | "triand" | "trior" | "trireg" | "wand" | "wor"
    ) {
        return Err(one(Diagnostic::new(
            EQV0134,
            format!(
                "net `{}` has the net type `{name}`; only `wire` and `tri` are mapped",
                net.name,
            ),
        )
        .with_payload(crate::ast::at_payload(net))));
    }
    Ok(())
}

/// Whether the continuous assignment or net `n` has a drive strength (10.3.4). A strength decides
/// only between the drivers of one net (28.12): the caller refuses one on a bit that another
/// driver can reach (`decides`).
///
/// # Errors
///
/// `EQV0134` for `highz0` and `highz1`, with which a 0 or a 1 of the value is a z of the net
/// (28.11), and for a charge strength.
pub fn has_strength(n: &Node) -> R<bool> {
    let refuse = |why: String| {
        Err(one(
            Diagnostic::new(EQV0134, why).with_payload(crate::ast::at_payload(n))
        ))
    };
    if matches!(n.get("chargeStrength"), Some(v) if !matches!(v, Value::Null)) {
        return refuse(format!(
            "`{}` has a charge strength, which is not mapped",
            n.kind
        ));
    }
    let mut any = false;
    for (key, level) in [("driveStrength0", 0), ("driveStrength1", 1)] {
        match n.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Str(s)) if s == "HighZ" => {
                return refuse(format!(
                    "`{}` has the strength `highz{level}`: a {level} of its value is a z of the \
                     net, which is not mapped",
                    n.kind
                ));
            }
            Some(Value::Str(s)) => {
                crate::check("DriveStrength", s).map_err(one)?;
                any = true;
            }
            Some(_) => return refuse(format!("`{}` has a strength of an unknown form", n.kind)),
        }
    }
    Ok(any)
}

/// The refusal of a strength that decides a value, `why` it does.
pub(crate) fn decides(name: &str, at: &str, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0134,
        format!("the drive strength of the driver of `{name}` at {at} can decide a value: {why}"),
    ))
}

/// Whether the value `e` of a procedural assignment has a z bit that reaches the variable:
/// through the constant, the arms of conditionals, and the operands of concatenations, streaming
/// concatenations and conversions. Reads nothing else, so an operator on a z constant is the model's `EQV0311`.
pub(crate) fn carries_z(ctx: &mut ExprCtx<'_>, e: &Node, depth: u32) -> R<bool> {
    if depth > MAX_FORM_DEPTH {
        return Err(one(Diagnostic::new(
            EQV0125,
            "a procedural value nests too deeply for the mapping",
        )));
    }
    if let Some(bits) = const_z(ctx, e)? {
        return Ok(bits.bits().contains(&Bit4::Z));
    }
    let ast = ctx.ast;
    match e.kind.as_str() {
        "ConditionalOp" => {
            let cond = condition_of(ast, e)?;
            let (left, right) = (child(ast, e, "left")?, child(ast, e, "right")?);
            if let Some(bits) = const_z(ctx, cond)?
                && let Some(t) = truth(&bits)
            {
                return carries_z(ctx, if t { left } else { right }, depth + 1);
            }
            Ok(carries_z(ctx, left, depth + 1)? || carries_z(ctx, right, depth + 1)?)
        }
        "Concatenation" => {
            for op in list_of(ast, e, "operands")? {
                if carries_z(ctx, op, depth + 1)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        "Streaming" => {
            for op in crate::map::stream::operands(ctx, e)?.0 {
                if carries_z(ctx, op, depth + 1)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        "Conversion" => carries_z(ctx, child(ast, e, "operand")?, depth + 1),
        _ => Ok(false),
    }
}

/// Checks one assignment of a procedural block or a subroutine: a value with a z bit assigned
/// to a variable is refused, because a variable has no z rail.
///
/// # Errors
///
/// `EQV0138` if the value of the assignment carries a z.
pub fn refuse_assignment_z(ctx: &mut ExprCtx<'_>, assignment: &Node) -> R<()> {
    let ast = ctx.ast;
    if let Some(right) = ast.child(assignment, "right").map_err(one)?
        && carries_z(ctx, right, 0)?
    {
        return Err(one(Diagnostic::new(
            EQV0138,
            "a procedural assignment assigns a value with z bits to a variable".to_owned(),
        )
        .with_payload(crate::ast::at_payload(assignment))));
    }
    Ok(())
}

/// Checks the assignments inside a procedural block or a subroutine with
/// [`refuse_assignment_z`]. The walk follows the children that the reader gives; a subtree of a
/// refused kind is skipped, the mapping of the block reports it.
///
/// # Errors
///
/// `EQV0138` for the first assignment of a value with a z.
pub fn refuse_procedural_z(ctx: &mut ExprCtx<'_>, root: &Node) -> R<()> {
    let ast = ctx.ast;
    let mut nodes = vec![root];
    while let Some(n) = nodes.pop() {
        if n.kind == "Assignment" {
            refuse_assignment_z(ctx, n)?;
        }
        let mut values: Vec<&Value> = n
            .fields
            .iter()
            .filter(|(k, _)| k != "type")
            .map(|(_, v)| v)
            .collect();
        while let Some(v) = values.pop() {
            match v {
                Value::Node(id) => {
                    // A subtree of a refused kind is reported by the mapping of the block.
                    if let Ok(c) = ast.node(*id) {
                        nodes.push(c);
                    }
                }
                Value::List(items) => values.extend(items.iter()),
                Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                _ => {}
            }
        }
    }
    Ok(())
}
