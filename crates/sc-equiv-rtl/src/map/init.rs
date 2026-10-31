//! Initial values, ignored blocks and system tasks.
//!
//! The rules follow the documented behaviour of the frontend this check compares against
//! (named deviations from IEEE 1800-2023 6.8 and 10.5 where they differ from the standard):
//!
//! - The initialiser of a variable that becomes a register is ignored. A four-state register
//!   starts at x, a two-state register at 0 (Table 6-7, p. 107); a two-state value never carries
//!   gold x. The register rules ([`crate::map::proc_ff`]) set `Reg::init` that way.
//! - A variable that nothing drives reads its initialiser (6.8); a bit of it that no driver
//!   covers reads the same bit of the initialiser. Without an initialiser a four-state variable
//!   reads x and a two-state variable 0 (Table 6-7). The join of the drivers in
//!   [`crate::map::hier`] reads the value stored by [`map_variable_init`].
//! - A net that nothing drives reads x, as an `Op::Undriven` (not z).
//! - A static variable of a subroutine with an initialiser is `EQV0137`.
//! - `initial` and `final` blocks are ignored with the note `EQV0128`, assertions with `EQV0129`,
//!   delays on continuous assignments with `EQV0130` (the delay node itself is never read; a delay
//!   in front of a statement stays `EQV0101`). The body of an
//!   ignored block is not mapped, so nothing in it is ever refused.
//! - A system task call in a statement position of mapped code is ignored with the note
//!   `EQV0136`; its arguments are not mapped. A system function whose value is used is no task:
//!   [`crate::map::expr`] maps it or refuses it.
//!
//! Cost: one pass over the members of the body and of each subroutine, `O(nodes)`; an initial
//! value costs its expression and one constant of the width of the variable.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::{Ast, Node, NodeId, Value};
use sc_equiv_model::ir::{Bit4, Bits4};

use crate::codes::{EQV0101, EQV0104, EQV0128, EQV0129, EQV0130, EQV0136, EQV0137, EQV0139};
use crate::map::expr::{ExprCtx, map_expr};
use crate::map::hier::BodyMap;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "a function or task: a static variable with an initialiser is refused, 13.3, 13.4"; "Subroutine");
    Ignored("StatementKind", "an immediate assertion, 16.3"; "ImmediateAssertion");
    Ignored("StatementKind", "a concurrent assertion, 16.5"; "ConcurrentAssertion");
};

type R<T> = Result<T, Vec<Diagnostic>>;

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

fn at(n: &Node) -> String {
    n.span.map_or_else(String::new, |s| {
        format!(" (line {} column {})", s.line, s.column)
    })
}

/// Whether `block` is an `initial` or a `final` block.
#[must_use]
pub fn is_ignored_block(block: &Node) -> bool {
    matches!(block.get("procedureKind"), Some(Value::Str(k)) if k == "Initial" || k == "Final")
}

/// Records the note that the block is ignored (`EQV0128`); the body is not read.
///
/// # Errors
///
/// None today; the result is for the caller's `?`.
pub fn map_block(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    let which = match block.get("procedureKind") {
        Some(Value::Str(k)) if k == "Final" => "final",
        _ => "initial",
    };
    bm.ctx.notes.push(Diagnostic::new(
        EQV0128,
        format!("an {which} block{} is ignored", at(block)),
    ));
    Ok(())
}

/// Whether the body of the procedural block `block` is an assertion (a concurrent assertion or
/// an immediate one at module level).
///
/// # Errors
///
/// `EQV0104` for a block without a body.
pub fn is_assertion_block(ast: &Ast, block: &Node) -> R<bool> {
    let Some(Value::Node(_)) = block.get("body") else {
        return Err(one(Diagnostic::new(
            EQV0104,
            format!(
                "node `{}::{}` lacks the member `body` in the form the serializer writes",
                block.context, block.kind
            ),
        )));
    };
    Ok(matches!(
        ast.child(block, "body").map_err(one)?,
        Some(b) if b.kind == "ConcurrentAssertion" || b.kind == "ImmediateAssertion"
    ))
}

/// Records the note that the assertion block is ignored (`EQV0129`).
///
/// # Errors
///
/// None today; the result is for the caller's `?`.
pub fn map_assertion_block(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    note_assertion(&mut bm.ctx, block);
    Ok(())
}

/// The note `EQV0129` for the assertion `n`.
pub fn note_assertion(ctx: &mut ExprCtx<'_>, n: &Node) {
    ctx.notes.push(Diagnostic::new(
        EQV0129,
        format!("an assertion{} is ignored", at(n)),
    ));
}

/// The note `EQV0130` if `n` has a delay (`delay` member). The delay node is not read.
pub fn note_delay(ctx: &mut ExprCtx<'_>, n: &Node) {
    if matches!(n.get("delay"), Some(Value::Node(_))) {
        ctx.notes.push(Diagnostic::new(
            EQV0130,
            format!("a delay{} is ignored", at(n)),
        ));
    }
}

/// Whether the expression `e`, the expression of an expression statement, is a call of a system
/// subroutine: the statement is then a system task call.
#[must_use]
pub fn is_system_task_call(e: &Node) -> bool {
    e.kind == "Call" && matches!(e.get("subroutine"), Some(Value::Str(s)) if s.starts_with('$'))
}

/// Records the note that the system task call `e` is ignored (`EQV0136`); its arguments are not
/// read.
pub fn note_system_task(ctx: &mut ExprCtx<'_>, e: &Node) {
    let name = match e.get("subroutine") {
        Some(Value::Str(s)) => s.as_str(),
        _ => "a system task",
    };
    ctx.notes.push(Diagnostic::new(
        EQV0136,
        format!("the call of `{name}`{} is ignored", at(e)),
    ));
}

/// `EQV0137` if the subroutine `sub` has a static variable with an initialiser, in its own scope
/// or in a block nested in it. The scopes are walked with a stack, `O(members)`.
///
/// # Errors
///
/// `EQV0137` naming the variable, `EQV0104` for a malformed member list.
pub fn refuse_static_initialiser(ast: &Ast, sub: &Node) -> R<()> {
    let mut stack = vec![sub];
    while let Some(scope) = stack.pop() {
        let items = match scope.get("members") {
            None => continue,
            Some(Value::List(items)) => items,
            Some(_) => {
                return Err(one(Diagnostic::new(
                    EQV0104,
                    format!(
                        "node `{}::{}` lacks the member `members` in the form the serializer writes",
                        scope.context, scope.kind
                    ),
                )));
            }
        };
        for v in items {
            let Value::Node(id) = v else { continue };
            // A kind the mapping does not read (a formal argument) holds no initialiser that
            // matters here.
            let Ok(m) = ast.node(*id) else { continue };
            match m.kind.as_str() {
                "StatementBlock" => stack.push(m),
                "Variable"
                    if matches!(m.get("initializer"), Some(Value::Node(_)))
                        && !matches!(m.get("lifetime"), Some(Value::Str(l)) if l == "Automatic") =>
                {
                    return Err(one(Diagnostic::new(
                        EQV0137,
                        format!(
                            "the static variable `{}`{} of the subroutine `{}` has an initialiser",
                            m.name,
                            at(m),
                            sub.name
                        ),
                    )));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// The deepest nesting of structs inside structs whose member defaults are read.
const MAX_STRUCT_DEPTH: u32 = 64;

/// Whether the variable `var` is of an unpacked struct type: it reads the member defaults where
/// nothing drives it (7.2.2).
#[must_use]
pub fn has_member_defaults(ctx: &ExprCtx<'_>, var: &Node) -> bool {
    ctx.resolved_type(var, "type")
        .and_then(|t| ctx.ast.node(t).map_err(one))
        .is_ok_and(|t| t.kind == "UnpackedStructType")
}

/// The constant `init` maps to, `width` bits wide.
fn constant_of(ctx: &mut ExprCtx<'_>, init: &Node, width: u32, holder: &Node) -> R<Bits4> {
    let sig = map_expr(ctx, init)?;
    if ctx.width(sig) != width {
        return Err(one(Diagnostic::new(
            EQV0139,
            format!(
                "the initial value of `{}`{} has {} bits, its type has {width}",
                holder.name,
                at(holder),
                ctx.width(sig)
            ),
        )));
    }
    ctx.fold(sig).ok_or_else(|| {
        one(Diagnostic::new(
            EQV0101,
            format!(
                "slang construct `{}::{}`{} is not supported by the equivalence RTL mapping: \
                 an initial value that is not a constant",
                holder.context,
                holder.kind,
                at(holder)
            ),
        ))
    })
}

/// Fills `bits` with the defaults of the members of the unpacked struct `st`, which starts at bit
/// `base`: the initial value of a member (7.2.2), else the default of its type (Table 6-7: x for a
/// four-state member, 0 for a two-state one). A member that is a struct is read the same way.
fn fill_members(
    ctx: &mut ExprCtx<'_>,
    st: &Node,
    base: u32,
    bits: &mut [Bit4],
    depth: u32,
) -> R<()> {
    let ast = ctx.ast;
    if depth > MAX_STRUCT_DEPTH {
        return Err(one(Diagnostic::new(
            EQV0101,
            format!(
                "slang construct `{}::{}`{} is not supported by the equivalence RTL mapping: \
                 structs nested too deeply",
                st.context,
                st.kind,
                at(st)
            ),
        )));
    }
    let Some(Value::List(items)) = st.get("members") else {
        return Err(one(Diagnostic::new(
            EQV0104,
            format!(
                "node `{}::{}` lacks the member `members` in the form the serializer writes",
                st.context, st.kind
            ),
        )));
    };
    for it in items {
        let Value::Node(fid) = it else { continue };
        let f = ast.node(*fid).map_err(one)?;
        if f.kind != "Field" {
            continue;
        }
        let ft = ctx.type_of(f)?;
        let Some(Value::Num(off)) = f.get("bitOffset") else {
            return Err(one(Diagnostic::new(
                EQV0104,
                format!(
                    "node `{}::{}` lacks the member `bitOffset` in the form the serializer writes",
                    f.context, f.kind
                ),
            )));
        };
        let lo = base
            + off.parse::<u32>().map_err(|_| {
                one(Diagnostic::new(
                    EQV0104,
                    format!("the `bitOffset` of `{}` is not a number", f.name),
                ))
            })?;
        let (a, b) = (lo as usize, (lo + ft.width) as usize);
        if b > bits.len() {
            return Err(one(Diagnostic::new(
                EQV0139,
                format!("the member `{}`{} lies outside its struct", f.name, at(f)),
            )));
        }
        if let Some(init) = ast.child(f, "initializer").map_err(one)? {
            let v = constant_of(ctx, init, ft.width, f)?;
            bits[a..b].copy_from_slice(v.bits());
            continue;
        }
        let ty = ctx.resolved_type(f, "type")?;
        let tn = ast.node(ty).map_err(one)?;
        if tn.kind == "UnpackedStructType" {
            fill_members(ctx, tn, lo, bits, depth + 1)?;
        } else {
            let fill = if ft.four_state { Bit4::X } else { Bit4::Zero };
            bits[a..b].fill(fill);
        }
    }
    Ok(())
}

/// Maps the initial value of the variable `id` (the node `var`): the value is what the variable
/// reads where no driver covers it (see the module comment). The value is the initialiser of the
/// declaration, else, for a variable of an unpacked struct type, the defaults of the members.
/// Nothing is driven here, so a variable that becomes a register keeps the register rules.
///
/// # Errors
///
/// `EQV0101` for an initial value that is not a constant, `EQV0139` for a value of another width
/// than the variable, and the errors of the expression rules.
pub fn map_variable_init(bm: &mut BodyMap<'_>, id: NodeId, var: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let Some(width) = bm.variable_width(id) else {
        return Ok(());
    };
    let value = if let Some(init) = ast.child(var, "initializer").map_err(one)? {
        constant_of(&mut bm.ctx, init, width, var)?
    } else if has_member_defaults(&bm.ctx, var) {
        let ty = bm.ctx.resolved_type(var, "type")?;
        let st = ast.node(ty).map_err(one)?;
        let mut bits = vec![Bit4::Zero; width as usize];
        fill_members(&mut bm.ctx, st, 0, &mut bits, 0)?;
        Bits4::new(bits)
    } else {
        return Ok(());
    };
    bm.set_initial(id, value);
    Ok(())
}
