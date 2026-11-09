//! Initial values, ignored blocks and system tasks.
//!
//! The rules follow the documented behaviour of the frontend this check compares against
//! (named deviations from IEEE 1800-2023 6.8 and 10.5 where they differ from the standard):
//!
//! - The initialiser of a variable that becomes a register is ignored. A four-state register
//!   starts at a free value (rule "free start"), a two-state register at 0 (Table 6-7, p. 107); a
//!   two-state register starts at 0 with x rail 0. The register rules ([`crate::map::proc_ff`]) set `Reg::init` that way.
//! - A variable that nothing drives reads its initialiser (6.8); a bit of it that no driver
//!   covers reads the same bit of the initialiser. Without an initialiser a four-state variable
//!   reads x and a two-state variable 0 (Table 6-7). The join of the drivers in
//!   [`crate::map::hier`] reads the value stored by [`map_variable_init`].
//! - A variable with an initial value that is not a constant is dropped with the note `EQV0190`
//!   when nothing in the module reads it, else refused (`EQV0191`); the reader scan is one pass
//!   over the module after the body is mapped.
//! - A net that nothing drives reads x, as an `Op::Undriven` (not z).
//! - A static variable of a subroutine with an initialiser is `EQV0137`.
//! - `initial` and `final` blocks are ignored with the note `EQV0128`, assertions with `EQV0129`,
//!   delays (on continuous assignments, nets, in front of statements and inside assignments) with
//!   `EQV0130`; an event control inside an assignment is `EQV0174`. The body of an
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

use crate::codes::{
    EQV0101, EQV0104, EQV0128, EQV0129, EQV0130, EQV0136, EQV0137, EQV0139, EQV0170, EQV0171,
    EQV0173, EQV0174,
};
use crate::map::expr::{ExprCtx, map_expr};
use crate::map::hier::BodyMap;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Ignored("TimingControlKind", "a delay; ignored, 9.4.1"; "Delay");
    Ignored("StatementKind", "an immediate assertion, 16.3"; "ImmediateAssertion");
    Ignored("StatementKind", "a concurrent assertion, 16.5"; "ConcurrentAssertion");
    Ignored("AssertionExprKind", "a part of the property of a concurrent assertion, 16.5; it goes with its dropped assertion statement and no rule reads it. `SequenceWithMatch` stays refused: a match item can call a subroutine that writes a variable, 16.11. `Unary` and `Binary` also name the bins select expressions of a covergroup, which are refused elsewhere"; "Simple", "SequenceConcat", "Unary", "Binary", "FirstMatch", "Clocking", "StrongWeak", "Abort", "DisableIff");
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

/// The system tasks the frontend ignores (display, file output, simulation and simulator
/// control, severity output, assertion control, waveform dumping); a call of any other system
/// task as a statement is refused (`EQV0170`).
const IGNORED_TASKS: &[&str] = &[
    "$finish",
    "$stop",
    "$exit",
    "$display",
    "$displayb",
    "$displayh",
    "$displayo",
    "$write",
    "$writeb",
    "$writeh",
    "$writeo",
    "$strobe",
    "$strobeb",
    "$strobeh",
    "$strobeo",
    "$monitor",
    "$monitorb",
    "$monitorh",
    "$monitoro",
    "$monitoron",
    "$monitoroff",
    "$fdisplay",
    "$fdisplayb",
    "$fdisplayh",
    "$fdisplayo",
    "$fwrite",
    "$fwriteb",
    "$fwriteh",
    "$fwriteo",
    "$fstrobe",
    "$fstrobeb",
    "$fstrobeh",
    "$fstrobeo",
    "$fmonitor",
    "$fmonitorb",
    "$fmonitorh",
    "$fmonitoro",
    "$fclose",
    "$fflush",
    "$dumpfile",
    "$dumpvars",
    "$dumpoff",
    "$dumpon",
    "$dumpall",
    "$dumplimit",
    "$dumpflush",
    "$dumpports",
    "$dumpportsoff",
    "$dumpportson",
    "$dumpportsall",
    "$dumpportslimit",
    "$dumpportsflush",
    "$printtimescale",
    "$timeformat",
    "$info",
    "$warning",
    "$error",
    "$fatal",
    "$assertcontrol",
    "$asserton",
    "$assertoff",
    "$assertkill",
    "$assertpasson",
    "$assertpassoff",
    "$assertfailon",
    "$assertfailoff",
    "$assertnonvacuouson",
    "$assertvacuousoff",
    "$input",
    "$key",
    "$nokey",
    "$list",
    "$log",
    "$nolog",
    "$scope",
    "$showscopes",
    "$showvars",
    "$save",
    "$restart",
    "$incsave",
    "$reset",
    "$stacktrace",
    "$sdf_annotate",
];

/// Whether `block` is an `initial` or a `final` block.
#[must_use]
pub fn is_ignored_block(block: &Node) -> bool {
    matches!(block.get("procedureKind"), Some(Value::Str(k)) if k == "Initial" || k == "Final")
}

/// Records the note that the block is ignored (`EQV0128`); the body is not read.
pub fn map_block(bm: &mut BodyMap<'_>, block: &Node) {
    let which = match block.get("procedureKind") {
        Some(Value::Str(k)) if k == "Final" => "final",
        _ => "initial",
    };
    bm.ctx.notes.push(Diagnostic::new(
        EQV0128,
        format!("an {which} block{} is ignored", at(block)),
    ));
}

/// Whether the body of the procedural block `block` is an assertion (a concurrent assertion or
/// an immediate one at module level). A labeled assertion (`name: assert property ...`,
/// 16.5) is a sequential block around the assertion.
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
    Ok(assertion(ast, block)?.is_some())
}

/// The assertion that is the body of the procedural block `block`, directly or as the one
/// statement of a sequential block (the label of a labeled assertion).
fn assertion<'a>(ast: &'a Ast, block: &Node) -> R<Option<&'a Node>> {
    let is = |b: &Node| b.kind == "ConcurrentAssertion" || b.kind == "ImmediateAssertion";
    let Some(body) = ast.child(block, "body").map_err(one)? else {
        return Ok(None);
    };
    if is(body) {
        return Ok(Some(body));
    }
    if body.kind == "Block"
        && matches!(body.get("blockKind"), Some(Value::Str(k)) if k == "Sequential")
        && let Some(inner) = ast.child(body, "body").map_err(one)?
        && is(inner)
    {
        return Ok(Some(inner));
    }
    Ok(None)
}

/// Records the note that the assertion block is ignored (`EQV0129`).
///
/// # Errors
///
/// `EQV0173` for an action block with effects.
pub fn map_assertion_block(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let Some(body) = assertion(ast, block)? else {
        return Ok(());
    };
    note_assertion(&mut bm.ctx, body)
}

/// The note `EQV0129` for the assertion `n`, after a check of its action blocks: they may hold
/// only calls of ignored system tasks, since ignoring an assignment would leave its target
/// undriven and a gold x would pass for any value. The walk is iterative, `O(statements)`.
///
/// # Errors
///
/// `EQV0173` for any other statement in an action block, `EQV0170` or `EQV0171` for a task call
/// in it that is not ignorable.
pub fn note_assertion(ctx: &mut ExprCtx<'_>, n: &Node) -> R<()> {
    let ast = ctx.ast;
    for key in ["ifTrue", "ifFalse"] {
        let Some(root) = ast.child(n, key).map_err(one)? else {
            continue;
        };
        let mut stack = vec![root];
        while let Some(s) = stack.pop() {
            match s.kind.as_str() {
                "Empty" => {}
                "List" => {
                    if let Some(Value::List(items)) = s.get("list") {
                        for it in items {
                            if let Value::Node(id) = it {
                                stack.push(ast.node(*id).map_err(one)?);
                            }
                        }
                    }
                }
                "Block" => {
                    if let Some(b) = ast.child(s, "body").map_err(one)? {
                        stack.push(b);
                    }
                }
                "ExpressionStatement" => {
                    let Some(e) = ast.child(s, "expr").map_err(one)? else {
                        continue;
                    };
                    if !is_system_task_call(e) {
                        return Err(action_effect(s));
                    }
                    check_task(ast, e)?;
                }
                _ => return Err(action_effect(s)),
            }
        }
    }
    ctx.notes.push(Diagnostic::new(
        EQV0129,
        format!("an assertion{} is ignored", at(n)),
    ));
    Ok(())
}

fn action_effect(s: &Node) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0173,
        format!(
            "the action block of an assertion holds `{}`, which is not an ignored system task",
            s.kind,
        ),
    )
    .with_payload(crate::ast::at_payload(s)))
}

/// The note `EQV0130` if `n` has a delay (`delay` member). The delay node is not read.
pub fn note_delay(ctx: &mut ExprCtx<'_>, n: &Node) {
    if matches!(n.get("delay"), Some(Value::Node(_))) {
        note_delay_at(ctx, n);
    }
}

/// The note `EQV0130` for the delay at `n`.
pub fn note_delay_at(ctx: &mut ExprCtx<'_>, n: &Node) {
    ctx.notes.push(Diagnostic::new(
        EQV0130,
        format!("a delay{} is ignored", at(n)),
    ));
}

/// The delay or event control inside the assignment `a` (`timingControl`): a delay is ignored
/// with the note `EQV0130`; an event control is `EQV0174` (IEEE 1364.1-2002 ignores delays, not
/// event controls).
///
/// # Errors
///
/// `EQV0174`, and `EQV0101` for a control of a kind the reader refuses.
pub fn intra_assignment_timing(ctx: &mut ExprCtx<'_>, a: &Node) -> R<()> {
    let Some(t) = ctx.ast.child(a, "timingControl").map_err(one)? else {
        return Ok(());
    };
    if t.kind == "Delay" {
        note_delay_at(ctx, t);
        Ok(())
    } else {
        Err(one(Diagnostic::new(
            EQV0174,
            "an event control inside an assignment".to_owned(),
        )
        .with_payload(crate::ast::at_payload(a))))
    }
}

/// Whether the expression `e`, the expression of an expression statement, is a call of a system
/// subroutine: the statement is then a system task call.
#[must_use]
pub fn is_system_task_call(e: &Node) -> bool {
    e.kind == "Call" && matches!(e.get("subroutine"), Some(Value::Str(s)) if s.starts_with('$'))
}

/// Checks the system task call `e`: the task is ignorable and its arguments have no effect.
fn check_task(ast: &Ast, e: &Node) -> R<()> {
    let Some(Value::Str(name)) = e.get("subroutine") else {
        return Err(one(Diagnostic::new(
            EQV0170,
            "a call that is no system task".to_owned(),
        )));
    };
    if !IGNORED_TASKS.contains(&name.as_str()) {
        return Err(one(Diagnostic::new(
            EQV0170,
            format!("the system task `{name}` is not ignored"),
        )
        .with_payload(crate::ast::at_payload(e))));
    }
    // The arguments are not mapped, so nothing in them may have an effect: an assignment, an
    // increment or decrement, or a call of a user subroutine (a system function is pure here).
    let effect = |n: &Node, why: &str| {
        one(
            Diagnostic::new(EQV0171, format!("an argument of `{name}` holds {why}"))
                .with_payload(crate::ast::at_payload(n)),
        )
    };
    let mut stack: Vec<&Node> = Vec::new();
    // The call node itself holds the arguments; its own `subroutine` is the task.
    push_children(ast, e, &mut stack)?;
    while let Some(n) = stack.pop() {
        match n.kind.as_str() {
            "Assignment" => return Err(effect(n, "an assignment")),
            "UnaryOp" if crate::map::proc_loop::is_incdec(n) => {
                return Err(effect(n, "an increment or decrement"));
            }
            "Call" if !is_system_task_call(n) => {
                return Err(effect(n, "a call of a user subroutine"));
            }
            _ => {}
        }
        push_children(ast, n, &mut stack)?;
    }
    Ok(())
}

/// Pushes the nodes below `n`, leaving out types.
fn push_children<'a>(ast: &'a Ast, n: &'a Node, stack: &mut Vec<&'a Node>) -> R<()> {
    let mut values: Vec<&Value> = n
        .fields
        .iter()
        .filter(|(k, _)| k != "type")
        .map(|(_, v)| v)
        .collect();
    while let Some(v) = values.pop() {
        match v {
            Value::Node(id) => stack.push(ast.node(*id).map_err(one)?),
            Value::List(items) => values.extend(items.iter()),
            Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
            _ => {}
        }
    }
    Ok(())
}

/// Records the note that the system task call `e` is ignored (`EQV0136`); its arguments are not
/// mapped.
///
/// # Errors
///
/// `EQV0170` for a task that is not ignored, `EQV0171` for an argument with an effect.
pub fn note_system_task(ctx: &mut ExprCtx<'_>, e: &Node) -> R<()> {
    check_task(ctx.ast, e)?;
    let name = match e.get("subroutine") {
        Some(Value::Str(s)) => s.as_str(),
        _ => "a system task",
    };
    ctx.notes.push(Diagnostic::new(
        EQV0136,
        format!("the call of `{name}`{} is ignored", at(e)),
    ));
    Ok(())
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
                            "the static variable `{}` of the subroutine `{}` has an initialiser",
                            m.name, sub.name
                        ),
                    )
                    .with_payload(crate::ast::at_payload(m))));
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

/// The value a variable `var` of an unpacked struct type starts with: the initial values of the
/// members (7.2.2) and the defaults of their types. `None` for a variable of another type.
///
/// # Errors
///
/// The errors of the type reading, `EQV0101` for a member initial value that is not a constant.
pub fn member_defaults(ctx: &mut ExprCtx<'_>, var: &Node) -> R<Option<Bits4>> {
    if !has_member_defaults(ctx, var) {
        return Ok(None);
    }
    let ty = ctx.resolved_type(var, "type")?;
    type_default(ctx, ty).map(Some)
}

/// The default value of the type `ty` (a resolved type node), Table 7-1 (pp. 156 and 157):
/// for an unpacked struct the initial values of its members (7.2.2) and the defaults of their
/// types, for a fixed-size unpacked array the default of its element type in every element,
/// for any other type x when it is four-state and 0 when it is two-state.
///
/// # Errors
///
/// The errors of the type reading, `EQV0101` for a member initial value that is not a constant.
pub fn type_default(ctx: &mut ExprCtx<'_>, ty: NodeId) -> R<Bits4> {
    let width = ctx.type_node(ty, 0)?.width;
    let mut bits = vec![Bit4::Zero; width as usize];
    fill_type(ctx, ty, 0, &mut bits, 0)?;
    Ok(Bits4::new(bits))
}

/// Fills the bits `[lo, lo + width of ty)` of `bits` with the default of the resolved type `ty`
/// (see [`type_default`]).
fn fill_type(ctx: &mut ExprCtx<'_>, ty: NodeId, lo: u32, bits: &mut [Bit4], depth: u32) -> R<()> {
    let info = ctx.type_node(ty, 0)?;
    let (a, b) = (lo as usize, (lo + info.width) as usize);
    if b > bits.len() {
        return Err(one(Diagnostic::new(
            EQV0139,
            format!("a type of {} bits lies outside its value", info.width),
        )));
    }
    let t = ctx.ast.node(ty).map_err(one)?;
    match t.kind.as_str() {
        "UnpackedStructType" => fill_members(ctx, t, lo, bits, depth + 1),
        "FixedSizeUnpackedArrayType" => {
            if depth > MAX_STRUCT_DEPTH {
                return Err(one(Diagnostic::new(
                    EQV0101,
                    format!(
                        "slang construct `{}::{}` is not supported by the equivalence RTL \
                         mapping: types nested too deeply",
                        t.context, t.kind,
                    ),
                )
                .with_payload(crate::ast::at_payload(t))));
            }
            let elem = ctx.resolved_type(t, "elementType")?;
            let w = ctx.type_node(elem, 0)?.width;
            if w == 0 || !info.width.is_multiple_of(w) {
                return Err(one(Diagnostic::new(
                    EQV0139,
                    format!(
                        "an unpacked array of {} bits is not made of elements of {w} bits",
                        info.width
                    ),
                )));
            }
            for k in 0..info.width / w {
                fill_type(ctx, elem, lo + k * w, bits, depth + 1)?;
            }
            Ok(())
        }
        _ => {
            bits[a..b].fill(crate::map::expr::start_bit(
                ctx.rules,
                info.four_state,
                crate::map::expr::ZeroSite::Init,
            ));
            Ok(())
        }
    }
}

/// The constant `init` maps to, `width` bits wide.
fn constant_of(ctx: &mut ExprCtx<'_>, init: &Node, width: u32, holder: &Node) -> R<Bits4> {
    let sig = map_expr(ctx, init)?;
    if ctx.width(sig) != width {
        return Err(one(Diagnostic::new(
            EQV0139,
            format!(
                "the initial value of `{}` has {} bits, its type has {width}",
                holder.name,
                ctx.width(sig)
            ),
        )
        .with_payload(crate::ast::at_payload(holder))));
    }
    ctx.fold(sig).ok_or_else(|| {
        one(Diagnostic::new(
            EQV0101,
            format!(
                "slang construct `{}::{}` is not supported by the equivalence RTL mapping: an \
                 initial value that is not a constant",
                holder.context, holder.kind,
            ),
        )
        .with_payload(crate::ast::at_payload(holder)))
    })
}

/// Fills `bits` with the defaults of the members of the unpacked struct `st`, which starts at bit
/// `base`: the initial value of a member (7.2.2), else the default of its type ([`fill_type`]).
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
                "slang construct `{}::{}` is not supported by the equivalence RTL mapping: \
                 structs nested too deeply",
                st.context, st.kind,
            ),
        )
        .with_payload(crate::ast::at_payload(st))));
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
                format!("the member `{}` lies outside its struct", f.name),
            )
            .with_payload(crate::ast::at_payload(f))));
        }
        if let Some(init) = ast.child(f, "initializer").map_err(one)? {
            let v = constant_of(ctx, init, ft.width, f)?;
            bits[a..b].copy_from_slice(v.bits());
            continue;
        }
        let ty = ctx.resolved_type(f, "type")?;
        fill_type(ctx, ty, lo, bits, depth)?;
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
/// `EQV0139` for a value of another width
/// than the variable, and the errors of the expression rules. An initial value that is not a
/// constant is decided after the body is mapped (`EQV0190`, `EQV0191`).
pub fn map_variable_init(bm: &mut BodyMap<'_>, id: NodeId, var: &Node) -> R<()> {
    map_variable_init_from(bm, id, var)
}

/// As [`map_variable_init`], for the symbol `id` that takes the initial value of the variable
/// `var` (a modport port reads the value of the variable it names).
///
/// # Errors
///
/// As [`map_variable_init`].
pub fn map_variable_init_from(bm: &mut BodyMap<'_>, id: NodeId, var: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let Some(width) = bm.variable_width(id) else {
        return Ok(());
    };
    let value = if let Some(init) = ast.child(var, "initializer").map_err(one)? {
        let sig = map_expr(&mut bm.ctx, init)?;
        if bm.ctx.width(sig) != width {
            return Err(one(Diagnostic::new(
                EQV0139,
                format!(
                    "the initial value of `{}` has {} bits, its type has {width}",
                    var.name,
                    bm.ctx.width(sig)
                ),
            )
            .with_payload(crate::ast::at_payload(var))));
        }
        let Some(v) = bm.ctx.fold(sig) else {
            bm.defer_init(id, format!("`{}`{}", var.name, at(var)));
            return Ok(());
        };
        v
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
