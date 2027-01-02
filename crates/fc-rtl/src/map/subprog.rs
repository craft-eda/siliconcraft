//! Functions and tasks, inlined at each call.
//!
//! The rules follow IEEE 1800-2023 \[@ieee1800-2023\], clause 13:
//!
//! - A call is the body of the subroutine lowered once more, at the call site, by the statement
//!   lowering of [`crate::map::proc_comb`] on state of its own. Its arguments are variables of
//!   the subroutine: an `input` argument starts with the value of its actual (13.5), an `output`
//!   argument starts unassigned, an `inout` argument starts with the value of its actual, and
//!   the `output` and `inout` arguments are copied to their actuals when the call returns
//!   (13.5). The value of a function is the value of its result variable at the end (13.4.1);
//!   `return` and an assignment to the name of the function both write it.
//! - `return` leaves the subroutine (13.4.1). It is a jump known at mapping time when the
//!   conditions on the way are constants. Under a condition that is not a constant, the
//!   statements after it run under the condition that no `return` has run on the path. A loop
//!   ends at a `return` that is known.
//! - An automatic variable (6.21) and its initial value belong to one call. A static variable
//!   (13.3.1) is one variable of the subroutine that keeps its value between calls (13.3.2).
//!   The mapping inlines a call with fresh variables when that is the same: on every path of the
//!   call each static variable is written before it is read, the result and the `output`
//!   arguments are assigned on every path, and no static variable has an initial value. Any
//!   other static variable is state, `EQV0124`.
//! - A call that is a statement may write variables of the module (13.3, 13.4.1): the statements of
//!   the body act on them in order, as if they were at the call. In an expression, where the
//!   order of the operands would decide, and in a block with nonblocking assignments such a write
//!   is `EQV0124`, and so are a `ref` argument, an `output` argument of a function inside an
//!   expression, and a task that waits for an event or time.
//! - A recursive subroutine is inlined as far as constants decide the condition that ends the
//!   recursion. At most [`MAX_CALL_DEPTH`] calls are open at a time; one more is `EQV0180` when
//!   the callee is one of the open calls and `EQV0181` otherwise.
//! - `$clog2` of an argument of a function is a constant at a call whose actual is a constant
//!   (the actuals are constants at the call site: literals, parameters and variables of an
//!   unrolled loop).
//!
//! Costs: a call costs its body, like any block, plus `O(variables of the subroutine)` for the
//! signals of its variables. A package function and a module function are the same. The nesting
//! of calls is capped at [`MAX_CALL_DEPTH`], so the recursion depth of the mapping does not grow
//! with the design: it is the call depth times the statement nesting, each capped.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::coverage::Construct;
use craft_api::diag::Diagnostic;
use craft_model::ir::{Bit4, Bits4, SigId};

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{EQV0124, EQV0180, EQV0181, EQV0183};
use crate::map::expr::{ExprCtx, map_expr};
use crate::map::hier::BodyMap;
use crate::map::proc_comb::{
    Lowered, SymState, child, invariant, lower_body, malformed, one, unsupported,
};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = craft_api::construct_table! {
    Supported("SymbolKind", "a function or task: inlined at each call, 13"; "Subroutine");
    Supported("SymbolKind", "an argument of a subroutine: a variable of each call, 13.5"; "FormalArgument");
    Supported("SubroutineKind", "a function, 13.4"; "Function");
    Supported("SubroutineKind", "a task without timing, 13.3"; "Task");
    Supported("ArgumentDirection", "an inout argument: read at the call, copied out at the return"; "InOut");
    Supported("StatementKind", "return, 13.4.1; a jump known at mapping time or guarded by the path condition"; "Return");
    Supported("ExpressionKind", "set membership with values, ranges and constant wildcard bits, 11.4.13"; "Inside");
    Supported("ExpressionKind", "a string literal: 8 bits per character, 5.9"; "StringLiteral");
};

/// The most calls open at a time (a call inside the body of a call counts). A deeper call is
/// `EQV0180` for a recursion and `EQV0181` for a chain of different subroutines.
pub const MAX_CALL_DEPTH: usize = 32;

type R<T> = Result<T, Vec<Diagnostic>>;

/// Maps a subroutine declared in the body into `bm`. A subroutine has no hardware of its own:
/// each call inlines it where it is called, so a declaration maps to nothing.
///
/// # Errors
///
/// None: a subroutine the mapping cannot inline is refused at its call.
pub fn map_subroutine(_bm: &mut BodyMap<'_>, _sub: &Node) -> Result<(), Vec<Diagnostic>> {
    Ok(())
}

/// A subroutine as a call sees it.
pub(crate) struct Callee<'a> {
    /// The node of the subroutine.
    pub id: NodeId,
    /// The subroutine.
    pub sub: &'a Node,
    /// The body.
    pub body: &'a Node,
    /// The arguments in order.
    pub formals: Vec<(NodeId, &'a Node)>,
    /// Every variable of the subroutine, the arguments and the result included, also those of
    /// nested blocks.
    pub locals: Vec<(NodeId, &'a Node)>,
    /// The result variable of a function with a value.
    pub ret_var: Option<NodeId>,
}

fn link_or_node(ast: &Ast, v: &Value) -> Option<NodeId> {
    match v {
        Value::Node(id) => Some(*id),
        Value::Link(l) => ast.target(l).ok(),
        _ => None,
    }
}

/// The subroutine a call names, or `None` for a call of a system subroutine.
///
/// # Errors
///
/// `EQV0101` for a subroutine without a body (an import or a prototype), `EQV0104` for a
/// damaged node.
pub(crate) fn callee<'a>(ast: &'a Ast, call: &Node) -> R<Option<Callee<'a>>> {
    let Some(Value::Link(l)) = call.get("subroutine") else {
        return Ok(None);
    };
    let id = ast.target(l).map_err(one)?;
    let sub = ast.node(id).map_err(one)?;
    if sub.kind != "Subroutine" {
        return Err(unsupported(
            sub,
            "a call of a symbol that is not a subroutine",
        ));
    }
    let Value::Str(kind) = sub
        .get("subroutineKind")
        .ok_or_else(|| malformed(sub, "subroutineKind"))?
    else {
        return Err(malformed(sub, "subroutineKind"));
    };
    crate::check("SubroutineKind", kind).map_err(one)?;
    let Some(body) = ast.child(sub, "body").map_err(one)? else {
        return Err(unsupported(sub, "a subroutine without a body"));
    };
    let mut formals = Vec::new();
    match sub.get("arguments") {
        Some(Value::List(items)) => {
            for v in items {
                let fid = link_or_node(ast, v).ok_or_else(|| malformed(sub, "arguments"))?;
                formals.push((fid, ast.node(fid).map_err(one)?));
            }
        }
        _ => return Err(malformed(sub, "arguments")),
    }
    let mut locals = Vec::new();
    let mut ret_var = None;
    let mut stack: Vec<&Node> = vec![sub];
    while let Some(scope) = stack.pop() {
        let Some(Value::List(items)) = scope.get("members") else {
            continue;
        };
        for v in items {
            let Value::Node(mid) = v else { continue };
            let m = ast.node(*mid).map_err(one)?;
            match m.kind.as_str() {
                "FormalArgument" => locals.push((*mid, m)),
                "Variable" => {
                    if scope.kind == "Subroutine"
                        && m.name == sub.name
                        && matches!(m.get("flags"), Some(Value::Str(f)) if f.contains("compiler_generated"))
                    {
                        ret_var = Some(*mid);
                    }
                    locals.push((*mid, m));
                }
                "StatementBlock" => stack.push(m),
                _ => {}
            }
        }
    }
    Ok(Some(Callee {
        id,
        sub,
        body,
        formals,
        locals,
        ret_var,
    }))
}

fn direction(f: &Node) -> R<&str> {
    match f.get("direction") {
        Some(Value::Str(d)) => Ok(d),
        _ => Err(malformed(f, "direction")),
    }
}

fn is_static(n: &Node) -> bool {
    matches!(n.get("lifetime"), Some(Value::Str(l)) if l == "Static")
}

/// Whether the subroutine is static by default (13.3.1). Its result variable is then static
/// although slang writes it as automatic.
fn static_default(sub: &Node) -> bool {
    matches!(sub.get("defaultLifetime"), Some(Value::Str(l)) if l == "Static")
}

/// The static variables of a call: those declared static, and the result of a static function.
fn statics_of(c: &Callee<'_>) -> BTreeSet<NodeId> {
    c.locals
        .iter()
        .filter(|(id, n)| is_static(n) || (static_default(c.sub) && Some(*id) == c.ret_var))
        .map(|(id, _)| *id)
        .collect()
}

/// The most subroutine bodies one outermost call inlines, the calls in the bodies included.
pub const MAX_INLINED: u32 = 65_536;

/// The expression nodes of a call that the caller reads: the actual of an `input` and `inout`
/// argument, and the index expressions of the actual of an `output` argument. Used to bind the
/// current values of the variables the caller's block has written.
pub(crate) fn read_roots<'a>(ast: &'a Ast, call: &Node, c: &Callee<'a>) -> Vec<&'a Node> {
    let Ok(actuals) = crate::map::expr::call_args(ast, call) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ((_, f), a) in c.formals.iter().zip(actuals) {
        match direction(f) {
            Ok("Out") if a.kind == "Assignment" => {
                if let Ok(Some(left)) = ast.child(a, "left") {
                    out.extend(crate::map::proc_comb::index_nodes(ast, left));
                }
            }
            Ok("InOut") if a.kind == "Assignment" => {
                if let Ok(Some(left)) = ast.child(a, "left") {
                    out.push(left);
                }
            }
            _ => out.push(a),
        }
    }
    out
}

/// The variables that the body of `c`, or a subroutine it calls, may write and that are not its own.
pub(crate) fn outer_writes(ast: &Ast, c: &Callee<'_>) -> BTreeSet<NodeId> {
    let mut all = BTreeSet::new();
    crate::map::hier::writes_of(ast, c.body, &mut all);
    // A variable of another subroutine is written on a state of that call.
    all.retain(|s| !c.locals.iter().any(|(id, _)| id == s));
    all
}

/// What a call produced.
pub(crate) struct Inlined {
    /// The value of a function.
    pub value: Option<SigId>,
    /// The values to copy out, as `(index of the argument, value in the type of the actual)`.
    pub outs: Vec<(usize, SigId)>,
    /// The state after the call of the variables of the caller that the body may write.
    pub outer: BTreeMap<NodeId, SymState>,
    /// The reads of these variables in the body in front of an assignment, as in
    /// [`Lowered::early`].
    pub early: Vec<(NodeId, u32, u32)>,
    /// As [`Lowered::violation`].
    pub violation: BTreeMap<SigId, Vec<bool>>,
}

fn call_refused(why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(EQV0124, why.to_owned()))
}

/// Inlines the call `call` of a user subroutine: the value of a function and the values of its
/// `output` and `inout` arguments. The actuals of `input` arguments are read through
/// [`map_expr`] in the caller's scope. `outer` are the variables of the caller that the body may
/// write, with their state at the call: empty in an expression.
///
/// # Errors
///
/// `EQV0124`, `EQV0180`, `EQV0181`, and the errors of the statement and expression rules.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: actuals, variables, body, results"
)]
pub(crate) fn inline_call(
    ctx: &mut ExprCtx<'_>,
    call: &Node,
    outer: &BTreeMap<NodeId, SymState>,
) -> R<Inlined> {
    let ast = ctx.ast;
    let Some(c) = callee(ast, call)? else {
        return Err(unsupported(call, "a call of a system subroutine"));
    };
    if ctx.calls.contains(&c.id) && (static_default(c.sub) || !statics_of(&c).is_empty()) {
        return Err(one(Diagnostic::new(
            EQV0124,
            format!(
                "`{}` is called recursively and has static variables, which the calls would \
                 share",
                c.sub.name
            ),
        )));
    }
    if ctx.calls.is_empty() && ctx.arg_depth == 0 {
        ctx.inlined = 0;
    }
    ctx.inlined += 1;
    if ctx.inlined > MAX_INLINED {
        return Err(one(Diagnostic::new(
            EQV0183,
            format!(
                "the call of `{}` inlines more than {MAX_INLINED} subroutine bodies",
                c.sub.name,
            ),
        )
        .with_payload(crate::ast::at_payload(call))));
    }
    if ctx.calls.len() >= MAX_CALL_DEPTH {
        let recursive = ctx.calls.contains(&c.id);
        return Err(one(Diagnostic::new(
            if recursive { EQV0180 } else { EQV0181 },
            format!(
                "the call of `{}` is {} calls deep{}",
                c.sub.name,
                ctx.calls.len() + 1,
                if recursive {
                    ": the recursion is not ended by constants"
                } else {
                    ""
                }
            ),
        )
        .with_payload(crate::ast::at_payload(call))));
    }
    let actuals = crate::map::expr::call_args(ast, call)?;
    if actuals.len() != c.formals.len() {
        return Err(malformed(call, "arguments"));
    }
    // The actuals first, in the scope of the caller.
    ctx.arg_depth += 1;
    let actuals_done = map_actuals(ctx, &c, &actuals);
    ctx.arg_depth -= 1;
    let (inputs, copy_out) = actuals_done?;

    // The variables of the call: a fresh signal each, x (0 for a two-state variable) until
    // written. What was bound before (a recursive call) is restored afterwards.
    let mut saved = Vec::with_capacity(c.locals.len());
    let mut failure = None;
    for (id, n) in &c.locals {
        let made = ctx.type_of(n).and_then(|ty| {
            let bit = if ty.four_state { Bit4::X } else { Bit4::Zero };
            ctx.constant(Bits4::repeat(bit, ty.width))
        });
        match made {
            Ok(sig) => saved.push((*id, ctx.symbols.insert(*id, sig), ctx.consts.remove(id))),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    #[allow(clippy::single_match_else, reason = "two arms, one of them long")]
    let run = match failure {
        Some(e) => Err(e),
        None => {
            ctx.calls.push(c.id);
            let statics = statics_of(&c);
            let r = lower_body(ctx, c.body, c.id, c.ret_var, &inputs, &statics, outer)
                .and_then(|lowered| Ok((finish_call(ctx, &c, &lowered, outer)?, lowered)));
            ctx.calls.pop();
            r
        }
    };
    for (id, sym, konst) in saved.into_iter().rev() {
        match sym {
            Some(s) => ctx.symbols.insert(id, s),
            None => ctx.symbols.remove(&id),
        };
        match konst {
            Some(k) => ctx.consts.insert(id, k),
            None => ctx.consts.remove(&id),
        };
    }
    let ((value, formal_values), mut lowered) = run?;
    // Each copied-out value in the type of its actual (the conversion slang wrote around the
    // empty argument).
    let mut outs = Vec::with_capacity(copy_out.len());
    for i in copy_out {
        let a = actuals[i];
        let Some((_, v)) = formal_values.iter().find(|(f, _)| *f == c.formals[i].0) else {
            return Err(malformed(a, "right"));
        };
        let right = child(ast, a, "right")?;
        let saved_empty = ctx.empty.replace(*v);
        let mapped = map_expr(ctx, right);
        ctx.empty = saved_empty;
        outs.push((i, mapped?));
    }
    lowered.early.retain(|(s, _, _)| outer.contains_key(s));
    lowered.syms.retain(|s, _| outer.contains_key(s));
    Ok(Inlined {
        value,
        outs,
        outer: lowered.syms,
        early: lowered.early,
        violation: lowered.violation,
    })
}

/// The checks after a call has been lowered, and its results: the value of the function and
/// the final value of each argument.
#[allow(
    clippy::type_complexity,
    clippy::single_match_else,
    reason = "one result of one function"
)]
fn finish_call(
    ctx: &mut ExprCtx<'_>,
    c: &Callee<'_>,
    lowered: &Lowered,
    outer: &BTreeMap<NodeId, SymState>,
) -> R<(Option<SigId>, Vec<(NodeId, SigId)>)> {
    let own: BTreeSet<NodeId> = c.locals.iter().map(|(id, _)| *id).collect();
    for sym in lowered.syms.keys() {
        if *sym != c.id && !own.contains(sym) && !outer.contains_key(sym) {
            let name = ctx.ast.node(*sym).map_err(one)?.name.clone();
            return Err(call_refused(&format!(
                "`{}` writes the variable `{name}`, which is not one of its own: a side effect of a \
                 call in an expression, in a block with nonblocking assignments or on another scope",
                c.sub.name
            )));
        }
    }
    let statics = statics_of(c);
    for (sym, _, _) in &lowered.early {
        if statics.contains(sym) {
            let name = ctx.ast.node(*sym).map_err(one)?.name.clone();
            return Err(call_refused(&format!(
                "`{}` reads its static variable `{name}` before it writes it on some path, so \
                 the variable keeps its value between calls",
                c.sub.name
            )));
        }
    }
    // The result and the output arguments of a static subroutine must be assigned on every
    // path: else they keep their previous value.
    let results: Vec<NodeId> = c
        .ret_var
        .into_iter()
        .chain(
            c.formals
                .iter()
                .filter(|(_, f)| matches!(direction(f), Ok("Out" | "InOut")))
                .map(|(id, _)| *id),
        )
        .collect();
    let mut finals = Vec::new();
    for id in results {
        let node = ctx.ast.node(id).map_err(one)?;
        let sig = match lowered.syms.get(&id) {
            Some(st) => {
                if statics.contains(&id) && st.assigned.iter().any(|a| !*a) {
                    return Err(call_refused(&format!(
                        "`{}` does not assign `{}` on every path, so it keeps its previous \
                         value",
                        c.sub.name, node.name
                    )));
                }
                st.cur
            }
            None => {
                if statics.contains(&id) {
                    return Err(call_refused(&format!(
                        "`{}` does not assign `{}`, so it keeps its previous value",
                        c.sub.name, node.name
                    )));
                }
                match ctx.symbols.get(&id) {
                    Some(s) => *s,
                    None => return Err(invariant(node, "a variable of the call has no signal")),
                }
            }
        };
        finals.push((id, sig));
    }
    let value = c
        .ret_var
        .and_then(|rv| finals.iter().find(|(id, _)| *id == rv).map(|(_, s)| *s));
    Ok((value, finals))
}

type Actuals = (Vec<(NodeId, SigId, Option<Bits4>)>, Vec<usize>);

/// Maps the actuals of a call in the scope of the caller: the values of the `input` and `inout`
/// arguments and the indices of the arguments that are copied out.
fn map_actuals(ctx: &mut ExprCtx<'_>, c: &Callee<'_>, actuals: &[&Node]) -> R<Actuals> {
    let ast = ctx.ast;
    let mut inputs: Vec<(NodeId, SigId, Option<Bits4>)> = Vec::new();
    let mut copy_out: Vec<usize> = Vec::new();
    for (i, ((fid, f), a)) in c.formals.iter().zip(actuals).enumerate() {
        let dir = direction(f)?;
        crate::check("ArgumentDirection", dir)
            .or_else(|d| if dir == "Ref" { Ok(()) } else { Err(one(d)) })?;
        let (value_node, outward) = match dir {
            "In" => (Some(*a), false),
            "InOut" | "Out" => {
                let Some(left) = (if a.kind == "Assignment" {
                    ast.child(a, "left").map_err(one)?
                } else {
                    None
                }) else {
                    return Err(malformed(a, "left"));
                };
                (if dir == "InOut" { Some(left) } else { None }, true)
            }
            _ => {
                return Err(one(Diagnostic::new(
                    EQV0124,
                    format!(
                        "the argument `{}` of `{}` is a `ref` argument, an alias of a variable \
                         of the caller",
                        f.name, c.sub.name
                    ),
                )));
            }
        };
        if outward {
            copy_out.push(i);
        }
        if let Some(n) = value_node {
            let konst = ctx.const_of(n)?;
            let v = map_expr(ctx, n)?;
            let want = ctx.type_of(f)?.width;
            if ctx.width(v) != want {
                return Err(invariant(
                    n,
                    &format!(
                        "the actual has {} bits, the argument `{}` has {want}",
                        ctx.width(v),
                        f.name
                    ),
                ));
            }
            inputs.push((*fid, v, konst));
        }
    }
    Ok((inputs, copy_out))
}
