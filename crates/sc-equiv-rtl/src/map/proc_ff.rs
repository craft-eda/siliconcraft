//! Clocked procedural blocks and the clock gate latch.
//!
//! The rules follow IEEE 1800-2023 \[@ieee1800-2023\]; the asynchronous reset rule is our own
//! reading of the flip-flop idiom that synthesis accepts (1364.1-2002 5.2.2 gives the idiom, the
//! rule below is the exact test the mapping applies).
//!
//! - An `always_ff` block, or an `always` block whose event control is an edge list (9.4.2,
//!   9.2.2.4), is a set of flip-flops on one clock edge. Its statements are lowered with
//!   [`crate::map::proc_comb::lower_stmts_held`]: nonblocking assignments take their effect at
//!   the end of the step and every read sees the values before the block (10.4.2); blocking
//!   assignments run in order (10.4.1). A block may use both kinds: a variable written by a
//!   blocking assignment (a temporary) is read at its current value, every other read sees the
//!   value before the block. A bit that no path assigns holds its value (10.4.2), so the next
//!   value of a register is the value the lowering leaves in it, starting from its own output.
//! - Event list shapes. One edge (`posedge` or `negedge`) is a clock without reset: the whole
//!   body is the logic in front of the register, a synchronous reset included. Two edges are a
//!   clock and an asynchronous reset, with the reset rule below. Any other list (both
//!   edges of a signal, an edge mixed with a signal without one, an `iff` guard, more than two
//!   events) is `EQV0121`; a two-edge block whose body is
//!   not that `if` is `EQV0154`.
//! - Asynchronous reset rule. The body is one `if (<reset active>) A else B`, possibly inside
//!   `begin end`. The condition is the reset of the event list (a variable or net, or a constant
//!   member or bit of one, 9.4.2), or its `!` or `~`, or its
//!   comparison with the constant 0 or 1 of any width; it must be active at the level the edge
//!   names (`negedge` is active low) or the block is `EQV0154`. `A` is lowered with constant
//!   folding. A register bit that `A` assigns a constant on every path gets that constant as its
//!   asynchronous reset value; two arms that assign equal constants are one constant, and the
//!   path of a `unique` or `priority` construct that matches no item is a don't-care. A bit `A`
//!   assigns on some paths only is `EQV0126`. A value that is not a constant here stays a signal, and
//!   `map::reset` refuses it unless it is a constant in the whole design (`EQV0126`). A bit `A`
//!   does not assign has no reset and holds while the reset is active: its register enable is the
//!   inactive reset. `B` gives the next value. Declarations may stand in front of the `if`: they
//!   are part of each pass, so an initial value is assigned in front of `A` and in front of `B`
//!   (6.21). An automatic variable is no register.
//! - A synchronous reset is the same `if` without the reset in the event list; nothing is
//!   special about it, it is logic in front of the register.
//! - Two blocks on one variable. A variable may have the nonblocking assignments of two plain
//!   `always` blocks in the bits it is written (`settle_shared`), when both have the same clock edge as
//!   their whole event list. `always_ff` forbids it (9.2.2.4). Both assignments are updates of
//!   one time slot, and their order is not defined: processes run in any order and their statements
//!   may interleave (4.7), and "the final value of that variable is indeterminate" (10.4.2,
//!   example 5). Only the statements of one block keep their order (4.6). So
//!   a bit that both blocks write ends with the value of the one or of the other, and every
//!   simulator gives one of the two. The next value of the bit is their
//!   common value where they agree and x where they differ. That has more values than the two orders:
//!   each bit is free on its own, so a word may mix the bits of both, and an x that is stored is not
//!   tied to one choice. It never has fewer, so a bit that is defined is the value of every
//!   simulator, and `equivalent` means that the netlist has the defined bits.
//!   A blocking write, another clock edge, a reset in the event list and a third block on the same
//!   bit stay `EQV0112`.
//! - The model state: a register is created for each run of consecutive written bits of a
//!   variable that share the reset class (with a reset value, or held during reset). The output
//!   of a register is never marked defined: a register without a reset starts at a free value
//!   (rule "free start" of the semantics page), and so does a register with a reset until the
//!   first reset acts. A two-state variable starts at 0 (6.8, Table 6-7), recorded as the
//!   initial value of its register.
//! - Latches. `always_latch`, and `always @*` of the same shape, are accepted only in the
//!   standard clock gate form: `if (!c) q = d;` (blocking or nonblocking) where the assignment
//!   covers every bit it writes, the latch being transparent while `c` is low. The model latch is
//!   transparent while its enable is low; whether `c` is the clock of the run is decided by the
//!   model (it refuses a latch that is not a clock gate in one-clock mode). Every other latch is
//!   `EQV0155`.
//!
//! Costs: for a block with `n` statements writing registers of `w` bits in all, lowering costs
//! what [`crate::map::proc_comb`] states, the reset constant fold visits each node of the reset
//! branch once and each of its signal bits once (`O(nodes * width)` with an explicit stack, no
//! recursion), and the registers cost `O(w)` (one slice per run). Nothing is quadratic.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Trace, eval};
use sc_equiv_model::blast::{self, Encoding};
use sc_equiv_model::ir::{
    Bit4, Bits4, Edge, Latch, Level, Module, Node as ModelNode, Op, Reg, RegName, SelectForm, Sig,
    SigId,
};
use sc_equiv_model::rules::Rules;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{
    EQV0101, EQV0104, EQV0112, EQV0121, EQV0126, EQV0139, EQV0154, EQV0155, EQV0199,
};
use crate::map::expr::{ExprCtx, LvPart};
use crate::map::hier::BodyMap;
use crate::map::proc_comb::{Assign, Lowered, lower_stmts, lower_stmts_after, lower_stmts_held};
use crate::map::reset::Loaded;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("TimingControlKind", "an edge event of a signal, or of a constant member or bit of one: the clock, or the asynchronous reset, 9.4.2; without an edge it is a combinational block"; "SignalEvent");
    Supported("TimingControlKind", "an event list of edges joined by `or` or a comma, 9.4.2; a list of signals without an edge is a combinational block"; "EventList");
    Supported("EdgeKind", "the rising edge of the clock, or the active-high reset"; "PosEdge");
    Supported("EdgeKind", "the falling edge of the clock, or the active-low reset"; "NegEdge");
};

type R<T> = Result<T, Vec<Diagnostic>>;

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0104,
        format!(
            "node `{}::{}` lacks the member `{key}` in the form the serializer writes",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn unsupported(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: {why}",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn event_shape(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0121,
        format!("the event control of the block is not a supported form: {why}"),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn reset_shape(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0154,
        format!(
            "the asynchronous reset block at line {} is not in the supported form: {why}",
            n.span.map_or(0, |s| s.line)
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn child<'a>(ast: &'a Ast, n: &Node, key: &str) -> R<&'a Node> {
    ast.child(n, key)
        .map_err(one)?
        .ok_or_else(|| malformed(n, key))
}

fn text<'n>(n: &'n Node, key: &str) -> R<&'n str> {
    match n.get(key) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(malformed(n, key)),
    }
}

fn as_u32(x: usize) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

// ---- statement shapes -----------------------------------------------------------------------

/// The statements of `n` without the `begin end` wrappers and without the empty statements: a
/// `List` is flattened one level at a time, a `Block` is its body.
fn flatten<'a>(ast: &'a Ast, n: &'a Node, out: &mut Vec<&'a Node>) -> R<()> {
    match n.kind.as_str() {
        "Empty" => Ok(()),
        "Block" => match ast.child(n, "body").map_err(one)? {
            Some(b) => flatten(ast, b, out),
            None => Ok(()),
        },
        "List" => {
            let Some(Value::List(items)) = n.get("list") else {
                return Err(malformed(n, "list"));
            };
            for it in items {
                let Value::Node(id) = it else {
                    return Err(malformed(n, "list"));
                };
                flatten(ast, ast.node(*id).map_err(one)?, out)?;
            }
            Ok(())
        }
        _ => {
            out.push(n);
            Ok(())
        }
    }
}

/// The only statement of `n` (see [`flatten`]) besides the declarations in front of it (9.3.1 puts
/// them there), and those declarations.
fn sole<'a>(ast: &'a Ast, n: &'a Node) -> R<Option<(Vec<&'a Node>, &'a Node)>> {
    let mut v = Vec::new();
    flatten(ast, n, &mut v)?;
    let last = v.pop();
    Ok(last
        .filter(|l| {
            l.kind != "VariableDeclaration" && v.iter().all(|d| d.kind == "VariableDeclaration")
        })
        .map(|l| (v, l)))
}

/// Whether the variable `sym` is automatic: a local of the block that lives for one pass of it
/// (6.21), so it is no register, and no name outside its scope reaches it.
fn is_automatic(ast: &Ast, sym: NodeId) -> R<bool> {
    let var = ast.node(sym).map_err(one)?;
    Ok(
        matches!(var.get("lifetime"), Some(Value::Str(k)) if k == "Automatic")
            && var.kind == "Variable",
    )
}

/// Takes the automatic variables out of the result of a clocked block (see [`is_automatic`]).
fn drop_automatic(ast: &Ast, lowered: &mut Lowered) -> R<()> {
    let syms: Vec<NodeId> = lowered.syms.keys().copied().collect();
    for sym in syms {
        if is_automatic(ast, sym)? {
            lowered.syms.remove(&sym);
        }
    }
    Ok(())
}

/// The `if` condition of `n`, a `Conditional` with one plain condition.
fn if_condition<'a>(ast: &'a Ast, n: &Node) -> R<&'a Node> {
    match n.get("conditions") {
        Some(Value::List(items)) if items.len() == 1 => match items.first() {
            Some(Value::Obj(members)) => {
                if members.iter().any(|(k, _)| k == "pattern") {
                    return Err(unsupported(n, "a condition with a pattern"));
                }
                match members.iter().find(|(k, _)| k == "expr") {
                    Some((_, Value::Node(id))) => ast.node(*id).map_err(one),
                    _ => Err(malformed(n, "conditions")),
                }
            }
            _ => Err(malformed(n, "conditions")),
        },
        Some(Value::List(_)) => Err(unsupported(n, "a condition with `&&&`")),
        _ => Err(malformed(n, "conditions")),
    }
}

/// The node under the conversions around `n`.
fn peel<'a>(ast: &'a Ast, mut n: &'a Node) -> R<&'a Node> {
    while n.kind == "Conversion" {
        n = child(ast, n, "operand")?;
    }
    Ok(n)
}

/// The bits that a condition tests and the level at which it is true.
struct Active {
    place: LvPart,
    level: Level,
}

/// The bits of a variable or net that `n` is: the whole of it, or a constant member, bit or part
/// of it. The same bits are the same place, whatever members name them (a packed union). `None`
/// for any other expression, a select at a run-time index among them.
fn place_of(ctx: &mut ExprCtx<'_>, n: &Node) -> R<Option<LvPart>> {
    let n = peel(ctx.ast, n)?;
    if !matches!(
        n.kind.as_str(),
        "NamedValue" | "HierarchicalValue" | "ElementSelect" | "RangeSelect" | "MemberAccess"
    ) {
        return Ok(None);
    }
    match ctx.lvalue_parts(n) {
        Ok(parts) => Ok(match parts.as_slice() {
            [one_part] => Some(*one_part),
            _ => None,
        }),
        // No constant place. The expression is mapped where its value is read.
        Err(d) if d.iter().all(|d| d.code() == EQV0101) => Ok(None),
        Err(d) => Err(d),
    }
}

/// Whether two places are the same bits.
#[cfg_attr(
    not(feature = "mutation-controls"),
    allow(unused_variables, reason = "the seeded fault reads the rules")
)]
fn same_place(rules: Rules, a: &LvPart, b: &LvPart) -> bool {
    #[cfg(feature = "mutation-controls")]
    if rules.mutation() == Some(sc_equiv_model::rules::Mutation::EdgeIgnoresMember) {
        return a.symbol == b.symbol;
    }
    a == b
}

/// The bits that the reset test `cond` reads and the level at which it is true: `x` is high,
/// `!x` and `~x` are low, and a compare with the constant 0 or 1 of any width is read by
/// [`zero_test`] (`x == 0` widens `x` to the 32 bits of the literal, 11.6.1, which keeps its
/// value). `None` for any other condition.
fn active_of<'a>(ctx: &mut ExprCtx<'a>, cond: &'a Node) -> R<Option<Active>> {
    let ast = ctx.ast;
    let Some((sig, level)) = gate_enable(ctx, peel(ast, cond)?)? else {
        return Ok(None);
    };
    Ok(place_of(ctx, sig)?.map(|place| Active { place, level }))
}

// ---- the event control ----------------------------------------------------------------------

struct Event<'a> {
    expr: &'a Node,
    edge: Edge,
}

fn events<'a>(ast: &'a Ast, block: &Node, timing: &'a Node) -> R<Vec<Event<'a>>> {
    let mut nodes: Vec<&Node> = Vec::new();
    match timing.kind.as_str() {
        "SignalEvent" => nodes.push(timing),
        "EventList" => {
            let Some(Value::List(items)) = timing.get("events") else {
                return Err(malformed(timing, "events"));
            };
            for it in items {
                let Value::Node(id) = it else {
                    return Err(malformed(timing, "events"));
                };
                nodes.push(ast.node(*id).map_err(one)?);
            }
        }
        _ => {
            return Err(event_shape(
                block,
                "the block waits for something other than clock and reset edges",
            ));
        }
    }
    let mut out = Vec::new();
    for e in nodes {
        if e.kind != "SignalEvent" {
            return Err(event_shape(block, "an event that is not a signal edge"));
        }
        if !matches!(e.get("iffCondition"), None | Some(Value::Null)) {
            return Err(event_shape(block, "an event with an `iff` guard"));
        }
        let edge = match text(e, "edge")? {
            "PosEdge" => Edge::Pos,
            "NegEdge" => Edge::Neg,
            _ => {
                return Err(event_shape(
                    block,
                    "an event without an edge or on both edges",
                ));
            }
        };
        out.push(Event {
            expr: child(ast, e, "expr")?,
            edge,
        });
    }
    Ok(out)
}

/// The assignment mode of the statements under `root`: all blocking, all nonblocking (also when
/// there is no assignment), or both.
pub(super) fn assign_mode(ast: &Ast, root: &Node) -> Assign {
    match assign_kinds(ast, root) {
        (true, true) => Assign::Mixed,
        (true, false) => Assign::Blocking,
        _ => Assign::NonBlocking,
    }
}

/// Whether a nonblocking assignment is somewhere under `root`.
pub(super) fn has_nonblocking(ast: &Ast, root: &Node) -> bool {
    assign_kinds(ast, root).1
}

/// Whether a blocking and whether a nonblocking assignment is under `root`.
fn assign_kinds(ast: &Ast, root: &Node) -> (bool, bool) {
    let (mut blocking, mut nonblocking) = (false, false);
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        // A loop has a blocking loop variable, and `++` and `--` are blocking assignments (11.4.2).
        if n.kind == "ForLoop"
            || (n.kind == "UnaryOp"
                && matches!(
                    n.get("op"),
                    Some(Value::Str(o)) if o.contains("crement")
                ))
        {
            blocking = true;
        }
        // An automatic local with an initial value is assigned it on each entry to its block
        // (6.21), which is a blocking write.
        if n.kind == "VariableDeclaration"
            && let Some(Value::Link(l)) = n.get("symbol")
            && let Ok(id) = ast.target(l)
            && let Ok(var) = ast.node(id)
            && matches!(var.get("lifetime"), Some(Value::Str(k)) if k == "Automatic")
            && var
                .get("initializer")
                .is_some_and(|v| !matches!(v, Value::Null))
        {
            blocking = true;
        }
        if n.kind == "Assignment" {
            if matches!(n.get("isNonBlocking"), Some(Value::Bool(true))) {
                nonblocking = true;
            } else {
                blocking = true;
            }
            continue;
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
                    if let Ok(c) = ast.node(*id) {
                        stack.push(c);
                    }
                }
                Value::List(items) => values.extend(items.iter()),
                Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                _ => {}
            }
        }
    }
    (blocking, nonblocking)
}

// ---- registers ------------------------------------------------------------------------------

/// What a bit of a register does while the reset is active.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    /// Not written by the block.
    None,
    /// Loaded with the constant by the asynchronous reset.
    Reset(Bit4),
    /// Loaded by the asynchronous reset with the bit of the reset branch ([`Plan::reset`]), which is a
    /// constant only in the whole design, if at all ([`crate::map::reset`]).
    Load,
    /// Written by the clocked branch only: holds while the reset is active.
    Hold,
    /// Written, no asynchronous reset in the block.
    Plain,
}

fn same_class(a: Class, b: Class) -> bool {
    matches!(
        (a, b),
        (Class::Reset(_) | Class::Load, Class::Reset(_) | Class::Load)
            | (Class::Hold, Class::Hold)
            | (Class::Plain, Class::Plain)
    )
}

/// The asynchronous reset of a block: its signal, level, the declarations in front of the `if`,
/// and the reset branch.
struct Reset<'a> {
    block: &'a Node,
    sig: SigId,
    level: Level,
    decls: Vec<&'a Node>,
    branch: Option<&'a Node>,
}

/// Maps an `always_ff` or an `always @(edges)` block into `bm`.
///
/// # Errors
///
/// `EQV0121` for an event list that is not a clock edge or a clock edge and one reset edge,
/// `EQV0154` for a reset `if` that is missing or does not match its edge; `EQV0126` for a reset branch that assigns a bit on
/// some paths only; `EQV0101` for a statement the lowering
/// does not read, `EQV0112` for a bit with another driver,
/// and the errors of [`crate::map::proc_comb::lower_stmts`].
pub fn map_block(bm: &mut BodyMap<'_>, block: &Node) -> Result<(), Vec<Diagnostic>> {
    let ast = bm.ctx.ast;
    let body = child(ast, block, "body")?;
    if body.kind != "Timed" {
        return Err(event_shape(block, "the block has no event control"));
    }
    let timing = child(ast, body, "timing")?;
    let stmt = child(ast, body, "stmt")?;
    let Some(Value::Node(stmt_id)) = body.get("stmt") else {
        return Err(malformed(body, "stmt"));
    };
    let evs = events(ast, block, timing)?;
    let mode = assign_mode(ast, stmt);
    match evs.as_slice() {
        [clock] => {
            let clk = clock_signal(&mut bm.ctx, block, clock.expr)?;
            let mut lowered = lower_stmts_held(&mut bm.ctx, &[stmt], mode)?;
            drop_automatic(ast, &mut lowered)?;
            let is_plain =
                matches!(block.get("procedureKind"), Some(Value::Str(k)) if k == "Always");
            let place = place_of(&mut bm.ctx, clock.expr)?;
            let mut plans: Vec<Plan> = Vec::new();
            for (sym, st) in &lowered.syms {
                let cls = st.written.iter();
                let plan = Plan {
                    sym: *sym,
                    cur: st.cur,
                    reset: None,
                    classes: cls
                        .map(|w| if *w { Class::Plain } else { Class::None })
                        .collect(),
                };
                // The registers of a variable with another such block are made with those of that one.
                match bm.shared.get_mut(sym) {
                    Some(writers) if is_plain && !lowered.blocking.contains(sym) => {
                        writers.push(Writer {
                            at: crate::ast::place(&ast.files, block),
                            stmt: *stmt_id,
                            mode,
                            clk,
                            place,
                            edge: clock.edge,
                            plan,
                        });
                    }
                    _ => plans.push(plan),
                }
            }
            build(bm, &plans, None, clk, clock.edge)
        }
        [a, b] => {
            let (reset_ev, clock_ev) = async_pair(&mut bm.ctx, block, stmt, a, b)?;
            let (decls, cond_stmt) = sole(ast, stmt)?
                .filter(|(_, s)| s.kind == "Conditional")
                .ok_or_else(|| reset_shape(block, "the body is not one `if` on the reset"))?;
            let clk = clock_signal(&mut bm.ctx, block, clock_ev.expr)?;
            let rst = clock_signal(&mut bm.ctx, block, reset_ev.expr)?;
            let level = if reset_ev.edge == Edge::Pos {
                Level::High
            } else {
                Level::Low
            };
            let reset = Reset {
                block,
                sig: rst,
                level,
                decls,
                branch: Some(child(ast, cond_stmt, "ifTrue")?),
            };
            let else_branch = ast.child(cond_stmt, "ifFalse").map_err(one)?;
            async_block(bm, &reset, else_branch, mode, clk, clock_ev.edge)
        }
        _ => Err(event_shape(
            block,
            "the list has more than a clock edge and one reset edge",
        )),
    }
}

/// The 1-bit signal of the clock or reset event expression `e`.
fn clock_signal(ctx: &mut ExprCtx<'_>, block: &Node, e: &Node) -> R<SigId> {
    let s = crate::map::expr::map_expr(ctx, e)?;
    if ctx.width(s) != 1 {
        return Err(event_shape(
            block,
            "a clock or reset edge on a signal wider than one bit",
        ));
    }
    Ok(s)
}

/// Splits the two events into the reset and the clock by the `if` of the body.
fn async_pair<'a, 'e>(
    ctx: &mut ExprCtx<'a>,
    block: &Node,
    stmt: &'a Node,
    a: &'e Event<'a>,
    b: &'e Event<'a>,
) -> R<(&'e Event<'a>, &'e Event<'a>)> {
    let ast = ctx.ast;
    let (_, cond_stmt) = sole(ast, stmt)?
        .filter(|(_, s)| s.kind == "Conditional")
        .ok_or_else(|| reset_shape(block, "the body is not one `if` on the reset"))?;
    let cond = if_condition(ast, cond_stmt)?;
    let Some(active) = active_of(ctx, cond)? else {
        return Err(reset_shape(
            block,
            "the `if` does not test a signal of the event list",
        ));
    };
    let (pa, pb) = (place_of(ctx, a.expr)?, place_of(ctx, b.expr)?);
    if pa.is_some() && pa == pb {
        return Err(reset_shape(block, "both edges are on the same signal"));
    }
    let rules = ctx.rules;
    let tested = |p: Option<LvPart>| p.is_some_and(|p| same_place(rules, &p, &active.place));
    let (reset_ev, clock_ev) = if tested(pa) {
        (a, b)
    } else if tested(pb) {
        (b, a)
    } else {
        return Err(reset_shape(
            block,
            "the `if` does not test a signal of the event list",
        ));
    };
    let want = if active.level == Level::High {
        Edge::Pos
    } else {
        Edge::Neg
    };
    if reset_ev.edge != want {
        return Err(reset_shape(
            block,
            "the reset edge and the level the `if` tests do not agree",
        ));
    }
    Ok((reset_ev, clock_ev))
}

fn async_block(
    bm: &mut BodyMap<'_>,
    reset: &Reset<'_>,
    else_branch: Option<&Node>,
    mode: Assign,
    clk: SigId,
    edge: Edge,
) -> R<()> {
    let ast = bm.ctx.ast;
    // The reset branch: constants per bit.
    let first_node = bm.ctx.module.nodes.len();
    // Each pass of the block starts with its declarations, whichever branch it takes: a local
    // with an initial value is assigned it in both (6.21).
    let mut branch: Vec<&Node> = reset.decls.clone();
    branch.extend(reset.branch);
    let a = lower_stmts(&mut bm.ctx, &branch, mode)?;
    let mut folder = Folder::new(&bm.ctx, first_node, &a);
    let mut resets: BTreeMap<NodeId, (SigId, Vec<Class>)> = BTreeMap::new();
    for (sym, st) in &a.syms {
        if is_automatic(ast, *sym)? {
            continue;
        }
        let name = ast.node(*sym).map_err(one)?.name.clone();
        let cur = folder.fold(&bm.ctx, st.cur);
        let mut per = vec![Class::None; st.written.len()];
        #[allow(
            clippy::needless_range_loop,
            reason = "b indexes three masks and names the bit"
        )]
        for b in 0..st.written.len() {
            if !st.written[b] {
                continue;
            }
            if !st.assigned[b] {
                return Err(one(Diagnostic::new(
                    EQV0126,
                    format!(
                        "the reset branch assigns bit {b} of `{name}` on some paths only, so it \
                         has no constant reset value"
                    ),
                )));
            }
            per[b] = match cur.get(b) {
                Some(Fold::Const(v)) => Class::Reset(*v),
                Some(Fold::Dc) => Class::Reset(Bit4::X),
                _ => Class::Load,
            };
        }
        resets.insert(*sym, (st.cur, per));
    }
    // The clocked branch: the next value, an unassigned bit holds.
    let mut tail: Vec<&Node> = reset.decls.clone();
    tail.extend(else_branch);
    let mut held = lower_stmts_held(&mut bm.ctx, &tail, mode)?;
    drop_automatic(ast, &mut held)?;
    let mut syms: Vec<NodeId> = resets.keys().copied().collect();
    syms.extend(
        held.syms
            .keys()
            .copied()
            .filter(|k| !resets.contains_key(k)),
    );
    syms.sort();
    let mut plans = Vec::new();
    for sym in syms {
        let bst = held.syms.get(&sym);
        let cur = match bst {
            Some(st) => st.cur,
            // Only the reset branch writes it: the register holds in the clocked branch.
            None => bm.ctx.symbols.get(&sym).copied().ok_or_else(|| {
                one(Diagnostic::new(
                    EQV0139,
                    "a register written by the reset branch has no signal in this body",
                ))
            })?,
        };
        let width = bst.map_or_else(|| resets[&sym].1.len(), |st| st.written.len());
        let classes = (0..width)
            .map(|i| {
                let loads = resets.get(&sym).and_then(|r| r.1.get(i)).copied();
                let written = bst.is_some_and(|st| st.written[i]);
                match loads {
                    Some(c @ (Class::Reset(_) | Class::Load)) => c,
                    _ if written => Class::Hold,
                    _ => Class::None,
                }
            })
            .collect();
        plans.push(Plan {
            sym,
            cur,
            reset: resets.get(&sym).map(|r| r.0),
            classes,
        });
    }
    build(bm, &plans, Some(reset), clk, edge)
}

/// The registers of one variable: the next value, the value that the reset branch leaves, and the class of
/// each bit.
struct Plan {
    sym: NodeId,
    cur: SigId,
    reset: Option<SigId>,
    classes: Vec<Class>,
}

/// A plain `always` block on one clock edge whose nonblocking assignments write a variable that
/// another block writes too.
pub(super) struct Writer {
    /// `file:line:column` of the block.
    at: String,
    /// The statements of the block.
    stmt: NodeId,
    mode: Assign,
    clk: SigId,
    /// The bits of a variable that the clock is; `None` for a clock that is an expression.
    place: Option<LvPart>,
    edge: Edge,
    /// The next value of the variable when only this block writes it.
    plan: Plan,
}

/// The variables that several plain `always` blocks of `blocks` on one clock edge write, from what each
/// block writes: those whose registers [`settle_shared`] makes.
pub(super) fn shared_variables<'b>(
    ast: &Ast,
    blocks: impl Iterator<Item = (NodeId, &'b BTreeSet<NodeId>)>,
) -> BTreeSet<NodeId> {
    let is_one_edge = |id: NodeId| {
        let timing = ast
            .node(id)
            .ok()
            .filter(|b| matches!(b.get("procedureKind"), Some(Value::Str(k)) if k == "Always"))
            .and_then(|b| ast.child(b, "body").ok().flatten())
            .filter(|b| b.kind == "Timed")
            .and_then(|b| ast.child(b, "timing").ok().flatten());
        timing.is_some_and(|t| {
            t.kind == "SignalEvent"
                && matches!(t.get("edge"), Some(Value::Str(e)) if e == "PosEdge" || e == "NegEdge")
        })
    };
    let (mut one_block, mut several) = (BTreeSet::new(), BTreeSet::new());
    for (id, writes) in blocks {
        if is_one_edge(id) {
            several.extend(writes.iter().copied().filter(|w| !one_block.insert(*w)));
        }
    }
    several
}

/// Makes the registers of the variable `sym` that `writers` write, in the order of the source. A
/// bit that one block writes is its register. A bit that two write has the value of the one or of
/// the other, whichever update comes last: the module documentation says why the order is
/// open and what x stands for. The two values come from the two orders of the whole
/// blocks. With "first, then second" the bit is what the second leaves on top of the first, a bit
/// that it does not write keeps the value of the first, and the other way round. So where one
/// block writes alone both orders give its value, also when a condition or an index decides at run
/// time which bits it writes, and the merge is that value.
///
/// Cost: the statements of two blocks once more, and one merge of the bits that both can write.
///
/// # Errors
///
/// `EQV0112` for a bit of three blocks and for blocks on different clock edges.
pub(super) fn settle_shared(bm: &mut BodyMap<'_>, sym: NodeId, writers: &[Writer]) -> R<()> {
    let ast = bm.ctx.ast;
    let clash = |bm: &BodyMap<'_>, bits: (usize, usize), of: &[&Writer], why: &str| {
        let name = ast.node(sym).map(|n| n.name.clone()).unwrap_or_default();
        let places: Vec<&str> = of.iter().map(|w| w.at.as_str()).collect();
        one(Diagnostic::new(
            EQV0112,
            format!(
                "module `{}`: bits {}..{} of `{name}` has more than one driver: {why}: {}",
                bm.ctx.module.name,
                bits.1 - 1,
                bits.0,
                places.join(", ")
            ),
        ))
    };
    let has_bit = |w: &Writer, b: usize| w.plan.classes.get(b) == Some(&Class::Plain);
    // The partner of each block: the other block that writes one of its bits.
    let mut partner: Vec<Option<usize>> = vec![None; writers.len()];
    let width = writers.first().map_or(0, |w| w.plan.classes.len());
    for b in 0..width {
        let mut of = (0..writers.len()).filter(|k| has_bit(&writers[*k], b));
        let (Some(i), Some(j)) = (of.next(), of.next()) else {
            continue;
        };
        let known = (partner[i], partner[j]) == (Some(j), Some(i));
        let is_new = partner[i].is_none() && partner[j].is_none();
        if of.next().is_some() || !(known || is_new) {
            let all: Vec<&Writer> = writers.iter().collect();
            let why = "more than two `always` blocks write bits of it together";
            return Err(clash(bm, (b, b + 1), &all, why));
        }
        (partner[i], partner[j]) = (Some(j), Some(i));
    }
    for (i, first) in writers.iter().enumerate() {
        let Some(j) = partner[i] else {
            build(
                bm,
                std::slice::from_ref(&first.plan),
                None,
                first.clk,
                first.edge,
            )?;
            continue;
        };
        if j < i {
            continue;
        }
        let second = &writers[j];
        let both: Vec<bool> = (0..width)
            .map(|b| has_bit(first, b) && has_bit(second, b))
            .collect();
        let runs = runs_of(&both);
        let is_one_event =
            first.place.is_some() && first.place == second.place && first.edge == second.edge;
        if !is_one_event {
            let why = "two `always` blocks write it, and not on the same edge of the same clock";
            let bits = runs.first().copied().unwrap_or_default();
            return Err(clash(bm, bits, &[first, second], why));
        }
        let cur = either_order(bm, sym, [first, second], &runs)?;
        let classes = (0..width)
            .map(|b| {
                if has_bit(first, b) || has_bit(second, b) {
                    Class::Plain
                } else {
                    Class::None
                }
            })
            .collect();
        let name = ast.node(sym).map_err(one)?.name.clone();
        let bits: Vec<String> = runs
            .iter()
            .map(|(lo, hi)| format!("{}..{lo}", hi - 1))
            .collect();
        bm.ctx.notes.push(Diagnostic::new(
            EQV0199,
            format!(
                "module `{}`: the `always` blocks at {} and {} write bits {} of `{name}` on the \
                 same clock edge; a bit that both write is x where the values differ",
                bm.ctx.module.name,
                first.at,
                second.at,
                bits.join(", ")
            ),
        ));
        build(
            bm,
            &[Plan {
                sym,
                cur,
                reset: None,
                classes,
            }],
            None,
            first.clk,
            first.edge,
        )?;
    }
    Ok(())
}

/// The next value of the variable `sym` that two blocks write in the bits `runs`: the merge of the value
/// when the update of the second comes last with that when the update of the first does.
fn either_order(
    bm: &mut BodyMap<'_>,
    sym: NodeId,
    [first, second]: [&Writer; 2],
    runs: &[(usize, usize)],
) -> R<SigId> {
    // What a block leaves in the variable when it runs after the other.
    let after = |bm: &mut BodyMap<'_>, w: &Writer, base: SigId| -> R<SigId> {
        let stmt = bm.ctx.ast.node(w.stmt).map_err(one)?;
        // The first pass over the statements has said what there is to say.
        let notes = bm.ctx.notes.len();
        let lowered = lower_stmts_after(&mut bm.ctx, &[stmt], w.mode, sym, base)?;
        bm.ctx.notes.truncate(notes);
        Ok(lowered.syms.get(&sym).map_or(base, |st| st.cur))
    };
    let in_order = after(bm, second, first.plan.cur)?;
    if last_block_wins(bm.ctx.rules) {
        return Ok(in_order);
    }
    let reversed = after(bm, first, second.plan.cur)?;
    merge_runs(&mut bm.ctx, in_order, reversed, runs)
}

/// The seeded fault `LastBlockWins`: the update of the later block of the source comes last.
#[cfg(feature = "mutation-controls")]
fn last_block_wins(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::LastBlockWins)
}

#[cfg(not(feature = "mutation-controls"))]
fn last_block_wins(_rules: Rules) -> bool {
    false
}

/// The runs `[lo, hi)` of the bits of `mask` that are set.
fn runs_of(mask: &[bool]) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for b in (0..mask.len()).filter(|b| mask[*b]) {
        match runs.last_mut() {
            Some((_, hi)) if *hi == b => *hi = b + 1,
            _ => runs.push((b, b + 1)),
        }
    }
    runs
}

/// `value` with the bits of `runs` merged with those of `other`: a bit where the two agree keeps its value
/// and any other is x, as a conditional on x gives it (11.4.11, Table 11-20). Under the x the value rail is
/// that of `value`.
fn merge_runs(
    ctx: &mut ExprCtx<'_>,
    value: SigId,
    other: SigId,
    runs: &[(usize, usize)],
) -> R<SigId> {
    let width = ctx.width(value) as usize;
    let unknown = ctx.constant(Bits4::repeat(Bit4::X, 1))?;
    let slice = |ctx: &mut ExprCtx<'_>, s: SigId, lo: usize, hi: usize| -> R<SigId> {
        if (lo, hi) == (0, width) {
            return Ok(s);
        }
        let op = Op::Slice {
            lo: as_u32(lo),
            width: as_u32(hi - lo),
        };
        ctx.emit(op, &[s], as_u32(hi - lo))
    };
    let mut parts = Vec::new();
    let mut next = 0;
    for (lo, hi) in runs.iter().copied().chain([(width, width)]) {
        if next < lo {
            parts.push(slice(ctx, value, next, lo)?);
        }
        if lo < hi {
            let (v, o) = (slice(ctx, value, lo, hi)?, slice(ctx, other, lo, hi)?);
            let form = SelectForm::Cond;
            parts.push(ctx.emit(Op::Mux { form }, &[unknown, o, v], as_u32(hi - lo))?);
        }
        next = hi;
    }
    if let [whole] = parts[..] {
        return Ok(whole);
    }
    parts.reverse();
    ctx.emit(Op::Concat, &parts, as_u32(width))
}

#[allow(
    clippy::many_single_char_names,
    reason = "d, q, w, e: the names of the register fields"
)]
#[allow(clippy::too_many_lines, reason = "one pass over the planned registers")]
fn build(
    bm: &mut BodyMap<'_>,
    plans: &[Plan],
    reset: Option<&Reset<'_>>,
    clk: SigId,
    edge: Edge,
) -> R<()> {
    let ast = bm.ctx.ast;
    // The enable of the bits that hold while the reset is active: the reset is inactive.
    let mut hold_en: Option<SigId> = None;
    for Plan {
        sym,
        cur,
        reset: loads,
        classes: cls,
    } in plans
    {
        let width = cls.len();
        let node = ast.node(*sym).map_err(one)?;
        let four_state = bm.ctx.type_of(node)?.four_state;
        let orig = bm.ctx.symbols.get(sym).copied().ok_or_else(|| {
            one(Diagnostic::new(
                EQV0139,
                format!("the variable `{}` has no signal in this body", node.name),
            ))
        })?;
        let sig_name = bm
            .ctx
            .module
            .sigs
            .get(orig.index())
            .and_then(|s| s.name.clone());
        // The elements of an array of registers are registers of their own.
        let elems = match &sig_name {
            Some(dn) => crate::map::array::elements(&mut bm.ctx, node, &dn.pieces)?,
            None => None,
        };
        // The enum facts of the variable, on its signal: the registers of its bits may be split
        // in runs (`crate::map::facts::resolve` follows them). An array of registers gives none.
        if elems.is_none() {
            let facts = crate::map::facts::enum_facts(&mut bm.ctx, node, orig);
            bm.ctx.facts.extend(facts);
        }
        let leaf = elems
            .as_ref()
            .and_then(|e| e.first())
            .map_or(0, |e| e.width as usize);
        let mut lo = 0usize;
        while lo < width {
            if cls[lo] == Class::None {
                lo += 1;
                continue;
            }
            let mut hi = lo + 1;
            while hi < width
                && same_class(cls[lo], cls[hi])
                && (leaf == 0 || !hi.is_multiple_of(leaf))
            {
                hi += 1;
            }
            let w = as_u32(hi - lo);
            let d = if lo == 0 && hi == width {
                *cur
            } else {
                bm.ctx.emit(
                    Op::Slice {
                        lo: as_u32(lo),
                        width: w,
                    },
                    &[*cur],
                    w,
                )?
            };
            let q = bm.ctx.new_sig(w)?;
            let name = match (&sig_name, &elems) {
                (_, Some(el)) => {
                    // A run lies in one element and is named by its indices, a part of the element
                    // by its bits too. The first element holds the highest bits.
                    let of = el.iter().rev().nth(lo / leaf.max(1));
                    of.map_or_else(
                        || RegName(Vec::new()),
                        |e| {
                            let whole = RegName(vec![e.name.clone()]);
                            if e.width == w {
                                return whole;
                            }
                            let lo = lo as u64 - u64::from(e.lo);
                            whole.part(lo, lo + u64::from(w))
                        },
                    )
                }
                (Some(dn), None) if lo == 0 && hi == width => bm.ctx.reg_name(node, &dn.pieces)?,
                // A run of part of the variable: its bits by name. A variable whose bits have
                // no names leaves the run without one.
                (Some(dn), None) => bm.ctx.part_names(node, &dn.pieces).map_or_else(
                    |_| RegName(Vec::new()),
                    |full| full.part(lo as u64, hi as u64),
                ),
                _ => RegName(Vec::new()),
            };
            let mut en = None;
            let mut async_rst = None;
            match (cls[lo], reset) {
                (Class::Reset(_) | Class::Load, Some(r)) => {
                    let v = reset_value(&mut bm.ctx, &cls[lo..hi], *loads, lo)?;
                    let reads = loads.map(|s| (bm.ctx.module.regs.len(), s));
                    bm.reset_reads.extend(reads);
                    if cls[lo..hi].contains(&Class::Load) {
                        bm.loaded.push(Loaded {
                            reg: bm.ctx.module.regs.len(),
                            name: node.name.clone(),
                            lo,
                            place: crate::ast::at_payload(r.block),
                        });
                    }
                    async_rst = Some((r.sig, r.level, v));
                }
                (Class::Hold, Some(r)) => {
                    let e = if let Some(e) = hold_en {
                        e
                    } else {
                        let e = if r.level == Level::Low {
                            r.sig
                        } else {
                            bm.ctx.emit(Op::Not, &[r.sig], 1)?
                        };
                        hold_en = Some(e);
                        e
                    };
                    en = Some(e);
                }
                _ => {}
            }
            let init = (!four_state).then(|| {
                let bit = crate::map::expr::start_bit(
                    bm.ctx.rules,
                    four_state,
                    crate::map::expr::ZeroSite::Register,
                );
                Bits4::repeat(bit, w)
            });
            bm.ctx.module.regs.push(Reg {
                name,
                clk,
                edge,
                d,
                en,
                sync_rst: None,
                async_rst,
                init,
                q,
            });
            bm.drive(*sym, as_u32(lo), w, q)?;
            lo = hi;
        }
    }
    Ok(())
}

/// The signal of the reset value of a register, whose bits have the classes `of` and start at bit `lo` of the
/// variable: a constant, or for the bits of [`Class::Load`] those of `loads`.
fn reset_value(ctx: &mut ExprCtx<'_>, of: &[Class], loads: Option<SigId>, lo: usize) -> R<SigId> {
    let mut parts = Vec::new();
    let mut at = 0;
    for run in of.chunk_by(|a, b| (*a == Class::Load) == (*b == Class::Load)) {
        let w = as_u32(run.len());
        parts.push(match loads {
            Some(s) if run[0] == Class::Load => {
                let op = Op::Slice {
                    lo: as_u32(lo + at),
                    width: w,
                };
                ctx.emit(op, &[s], w)?
            }
            _ => {
                let bits = run.iter().map(|c| match c {
                    Class::Reset(v) => *v,
                    _ => Bit4::X,
                });
                ctx.emit(Op::Const(Bits4::new(bits.collect())), &[], w)?
            }
        });
        at += run.len();
    }
    if let [whole] = parts[..] {
        return Ok(whole);
    }
    parts.reverse();
    ctx.emit(Op::Concat, &parts, as_u32(of.len()))
}

// ---- constant folding of the reset branch ---------------------------------------------------

/// What the fold knows about one bit of a signal of the reset branch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fold {
    /// The bit is this constant on every path.
    Const(Bit4),
    /// The bit is the value of a `unique` or `priority` path that matches no item.
    Dc,
    /// Anything else.
    Var,
}

fn join(a: Fold, b: Fold) -> Fold {
    match (a, b) {
        (Fold::Dc, y) => y,
        (x, Fold::Dc) => x,
        (Fold::Const(p), Fold::Const(q)) if p == q => Fold::Const(p),
        _ => Fold::Var,
    }
}

/// The bits of the signal `s`, which the reset branch only reads. A variable or net that a constant
/// drives (`assign r = '1;`, 10.3.2) has this value at every edge of the reset, so it is a constant
/// here; any other signal is a variable.
fn driven_constant(ctx: &ExprCtx<'_>, s: SigId, width: usize) -> Vec<Fold> {
    let Some(bits) = ctx.fold_driven(s) else {
        return vec![Fold::Var; width];
    };
    #[cfg(feature = "mutation-controls")]
    if ctx.rules.mutation() == Some(sc_equiv_model::rules::Mutation::ResetReadsUndriven) {
        return vec![Fold::Const(Bit4::Zero); width];
    }
    bits.bits().iter().map(|b| Fold::Const(*b)).collect()
}

/// The constant value of the signals of a lowered reset branch, bit by bit. The nodes built
/// after `first` are the reset branch; any other signal is read by [`driven_constant`].
struct Folder<'v> {
    by_out: HashMap<SigId, usize>,
    memo: HashMap<SigId, Vec<Fold>>,
    violation: &'v BTreeMap<SigId, Vec<bool>>,
}

impl<'v> Folder<'v> {
    fn new(ctx: &ExprCtx<'_>, first: usize, lowered: &'v Lowered) -> Folder<'v> {
        let by_out = ctx
            .module
            .nodes
            .iter()
            .enumerate()
            .skip(first)
            .map(|(i, n)| (n.out, i))
            .collect();
        Folder {
            by_out,
            memo: HashMap::new(),
            violation: &lowered.violation,
        }
    }

    /// The bits of `root`, bit 0 first. Iterative: a long chain of arms does not use the stack.
    fn fold(&mut self, ctx: &ExprCtx<'_>, root: SigId) -> Vec<Fold> {
        let mut stack = vec![root];
        while let Some(&s) = stack.last() {
            if self.memo.contains_key(&s) {
                stack.pop();
                continue;
            }
            let Some(&idx) = self.by_out.get(&s) else {
                let w = ctx.width(s) as usize;
                self.memo.insert(s, driven_constant(ctx, s, w));
                stack.pop();
                continue;
            };
            let node: &ModelNode = &ctx.module.nodes[idx];
            let pending: Vec<SigId> = node
                .args
                .iter()
                .copied()
                .filter(|a| !self.memo.contains_key(a))
                .collect();
            if !pending.is_empty() {
                stack.extend(pending);
                continue;
            }
            let arg = |i: usize| -> &Vec<Fold> { &self.memo[&node.args[i]] };
            let mut bits: Vec<Fold> = match &node.op {
                Op::Const(b) => b.bits().iter().map(|v| Fold::Const(*v)).collect(),
                Op::Concat => node
                    .args
                    .iter()
                    .rev()
                    .flat_map(|a| self.memo[a].iter().copied())
                    .collect(),
                Op::Slice { lo, width } => {
                    let a = arg(0);
                    (0..*width as usize)
                        .map(|i| a.get(*lo as usize + i).copied().unwrap_or(Fold::Var))
                        .collect()
                }
                Op::Mux { .. } => {
                    let (x, y) = (arg(1), arg(2));
                    x.iter().zip(y).map(|(p, q)| join(*p, *q)).collect()
                }
                Op::Select { .. } => {
                    // selector, then (label, value) pairs, then the default.
                    let n = node.args.len();
                    let mut acc = arg(n - 1).clone();
                    let mut i = 2;
                    while i + 1 < n {
                        for (slot, v) in acc.iter_mut().zip(arg(i)) {
                            *slot = join(*slot, *v);
                        }
                        i += 2;
                    }
                    acc
                }
                op => {
                    // Any other node folds when all its operand bits are constants: the
                    // model evaluates it once, for this node only.
                    let consts: Option<Vec<Vec<Bit4>>> = node
                        .args
                        .iter()
                        .map(|a| {
                            self.memo[a]
                                .iter()
                                .map(|f| match f {
                                    Fold::Const(b) => Some(*b),
                                    _ => None,
                                })
                                .collect()
                        })
                        .collect();
                    let width = ctx.width(s);
                    consts
                        .and_then(|c| eval_node(op, &c, width, ctx.rules))
                        .map_or_else(
                            || vec![Fold::Var; width as usize],
                            |v| v.into_iter().map(Fold::Const).collect(),
                        )
                }
            };
            if let Some(mask) = self.violation.get(&s) {
                for (slot, dc) in bits.iter_mut().zip(mask) {
                    if *dc {
                        *slot = Fold::Dc;
                    }
                }
            }
            self.memo.insert(s, bits);
            stack.pop();
        }
        self.memo.get(&root).cloned().unwrap_or_default()
    }
}

/// The value of the node `op` on constant operands (bit 0 first), by the rules of the model: the
/// node is built into a one-node module and blasted with the four-state encoding. `None` if the
/// model refuses the node. Cost: one small AIG per node.
fn eval_node(op: &Op, args: &[Vec<Bit4>], width: u32, rules: Rules) -> Option<Vec<Bit4>> {
    let mut sigs = Vec::new();
    let mut nodes = Vec::new();
    let mut ids = Vec::new();
    for a in args {
        let id = SigId(as_u32(sigs.len()));
        sigs.push(Sig {
            width: as_u32(a.len()),
            name: None,
        });
        nodes.push(ModelNode {
            op: Op::Const(Bits4::new(a.clone())),
            args: Vec::new(),
            out: id,
        });
        ids.push(id);
    }
    let out = SigId(as_u32(sigs.len()));
    sigs.push(Sig { width, name: None });
    nodes.push(ModelNode {
        op: op.clone(),
        args: ids,
        out,
    });
    let module = Module {
        name: "fold".to_owned(),
        ports: Vec::new(),
        sigs,
        nodes,
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    };
    let mut aig = AigBuilder::new();
    let blasted = blast::comb(
        &module,
        Encoding::Dual,
        &rules,
        &mut aig,
        &BTreeMap::new(),
        false,
    )
    .ok()?;
    let bits = blasted.sigs.get(&out)?.clone();
    let graph = aig.finish().ok()?;
    let ev = eval(
        &graph,
        &Trace {
            init: Vec::new(),
            steps: vec![Vec::new()],
        },
    );
    Some(
        bits.iter()
            .map(|l| {
                if ev.value(0, l.x) {
                    Bit4::X
                } else if ev.value(0, l.v) {
                    Bit4::One
                } else {
                    Bit4::Zero
                }
            })
            .collect(),
    )
}

// ---- latches --------------------------------------------------------------------------------

/// Whether the `always @*` block `block` has the clock gate latch shape: one `if` without
/// `else` on `!x`, `~x` or a compare of `x` with a literal.
#[must_use]
pub fn is_gate_latch(ast: &Ast, block: &Node) -> bool {
    let Ok(Some(body)) = ast.child(block, "body") else {
        return false;
    };
    let Ok(Some(stmt)) = ast.child(body, "stmt") else {
        return false;
    };
    let Ok(Some((decls, cond_stmt))) = sole(ast, stmt) else {
        return false;
    };
    if !decls.is_empty() {
        return false;
    }
    if cond_stmt.kind != "Conditional"
        || !matches!(cond_stmt.get("ifFalse"), None | Some(Value::Null))
    {
        return false;
    }
    let Ok(cond) = if_condition(ast, cond_stmt) else {
        return false;
    };
    let Ok(cond) = peel(ast, cond) else {
        return false;
    };
    if cond.kind == "UnaryOp" && matches!(text(cond, "op"), Ok("LogicalNot" | "BitwiseNot")) {
        return true;
    }
    // A compare with a literal: `map_latch` decides whether it is the clock low form.
    matches!(is_compare(cond), Ok(true))
        && ["left", "right"].iter().any(|k| {
            child(ast, cond, k)
                .and_then(|n| peel(ast, n))
                .is_ok_and(|n| n.kind == "IntegerLiteral")
        })
}

fn not_gate(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0155,
        format!(
            "the latch at line {} is not the standard clock gate form: {why}",
            n.span.map_or(0, |s| s.line)
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn flip(level: Level) -> Level {
    match level {
        Level::High => Level::Low,
        Level::Low => Level::High,
    }
}

/// Whether `n` is an equality or inequality operator (any of the four spellings).
fn is_compare(n: &Node) -> R<bool> {
    Ok(n.kind == "BinaryOp"
        && matches!(
            text(n, "op")?,
            "Equality" | "CaseEquality" | "Inequality" | "CaseInequality"
        ))
}

/// A compare of an expression with the constant 0 or 1: the expression and the level at which
/// the compare is true. `c == 0` and `c != 1` are true while `c` is low; `c == 1` and `c != 0`
/// while it is high. The case forms read as the plain ones (the model has no z). The constant
/// may be of any width and sits on either side; a constant with an x or z, or any value other
/// than 0 and 1, and a compare of two non-constants give `None`. The width of the expression is
/// checked by the caller.
fn zero_test<'a>(ctx: &mut ExprCtx<'a>, cmp: &'a Node) -> R<Option<(&'a Node, Level)>> {
    let ast = ctx.ast;
    if !is_compare(cmp)? {
        return Ok(None);
    }
    let invert = matches!(text(cmp, "op")?, "Inequality" | "CaseInequality");
    let (l, r) = (child(ast, cmp, "left")?, child(ast, cmp, "right")?);
    let (sig, konst) = match ctx.const_of(r)? {
        Some(k) => (l, k),
        None => match ctx.const_of(l)? {
            Some(k) => (r, k),
            None => return Ok(None),
        },
    };
    let bits = konst.bits();
    let Some((first, rest)) = bits.split_first() else {
        return Ok(None);
    };
    if !rest.iter().all(|b| *b == Bit4::Zero) {
        return Ok(None);
    }
    let high = match first {
        Bit4::One => true,
        Bit4::Zero => false,
        _ => return Ok(None),
    };
    let level = if high == invert {
        Level::Low
    } else {
        Level::High
    };
    // A sign extension of `c` changes its value as a 1, so only the compare with 0 may look
    // through one.
    let sig = peel_value(ctx, sig, !high)?;
    Ok(sig.map(|sig| (sig, level)))
}

/// Looks through the conversions of a compare operand that keep its value: a widening that
/// zero-extends (or sign-extends, when `sign_ok`: the test is for 0, which it keeps) and does
/// not turn a four-state value into a two-state one (which `map_expr` checks). Any other
/// conversion (a cast, a truncation, a change of state) gives `None`.
fn peel_value<'a>(ctx: &mut ExprCtx<'a>, mut n: &'a Node, sign_ok: bool) -> R<Option<&'a Node>> {
    let ast = ctx.ast;
    while n.kind == "Conversion" {
        let operand = child(ast, n, "operand")?;
        let (from, to) = (ctx.type_of(operand)?, ctx.type_of(n)?);
        let keeps = to.width >= from.width
            && (to.four_state || !from.four_state)
            && (!from.signed || to.width == from.width || sign_ok);
        if !keeps {
            return Ok(None);
        }
        n = operand;
    }
    Ok(Some(n))
}

/// The enable of a latch condition and the level at which the condition holds: `!e` and `~e`
/// are true while `e` is low, and so are the compares of `zero_test`. Any other condition is
/// its own enable at the high level. A `!` over an unrecognised compare gives `None`.
fn gate_enable<'a>(ctx: &mut ExprCtx<'a>, cond: &'a Node) -> R<Option<(&'a Node, Level)>> {
    let ast = ctx.ast;
    if is_compare(cond)? {
        return zero_test(ctx, cond);
    }
    if cond.kind == "UnaryOp" && matches!(text(cond, "op")?, "LogicalNot" | "BitwiseNot") {
        let operand = child(ast, cond, "operand")?;
        // `~` of a widened bit has ones above it, so it is always true.
        if text(cond, "op")? == "BitwiseNot" && ctx.type_of(operand)?.width != 1 {
            return Ok(None);
        }
        let inner = peel(ast, operand)?;
        if is_compare(inner)? {
            return Ok(zero_test(ctx, inner)?.map(|(e, level)| (e, flip(level))));
        }
        return Ok(Some((inner, Level::Low)));
    }
    Ok(Some((cond, Level::High)))
}

/// Maps an `always_latch` block, or an `always @*` block of the same shape, into `bm`. Only the
/// clock gate form is accepted: `if (!c) q = d;` (or `<=`; `c` may also be tested as `c == 0` and
/// the other spellings of `zero_test`), a latch transparent while `c` is low
/// that assigns every bit it writes.
///
/// # Errors
///
/// `EQV0155` for any other latch, `EQV0112` for a bit with another driver, and the errors of
/// [`crate::map::proc_comb::lower_stmts`].
pub fn map_latch(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let mut body = child(ast, block, "body")?;
    if body.kind == "Timed" {
        body = child(ast, body, "stmt")?;
    }
    let stmt = match sole(ast, body)? {
        Some((decls, s)) if decls.is_empty() && s.kind == "Conditional" => s,
        _ => return Err(not_gate(block, "the body is not one `if`")),
    };
    if !matches!(stmt.get("ifFalse"), None | Some(Value::Null)) {
        return Err(not_gate(stmt, "the `if` has an `else`"));
    }
    let cond = peel(ast, if_condition(ast, stmt)?)?;
    let enable = match gate_enable(&mut bm.ctx, cond)? {
        Some((enable, Level::Low)) => enable,
        Some((_, Level::High)) => {
            return Err(not_gate(
                stmt,
                "the latch is transparent while its enable is high",
            ));
        }
        None => {
            return Err(not_gate(
                stmt,
                "the condition is not `!c` or a compare of one bit `c` that is true exactly when `c` is 0",
            ));
        }
    };
    let en = crate::map::expr::map_expr(&mut bm.ctx, enable)?;
    if bm.ctx.width(en) != 1 {
        return Err(not_gate(stmt, "the enable is wider than one bit"));
    }
    let then = child(ast, stmt, "ifTrue")?;
    let mode = assign_mode(ast, then);
    let lowered = lower_stmts(&mut bm.ctx, &[then], mode)?;
    for (sym, st) in &lowered.syms {
        if let Some(bit) = st.first_latch_bit() {
            let name = ast.node(*sym).map_err(one)?.name.clone();
            return Err(not_gate(
                stmt,
                &format!("the transparent branch assigns bit {bit} of `{name}` on some paths only"),
            ));
        }
    }
    for (sym, st) in &lowered.syms {
        let node = ast.node(*sym).map_err(one)?;
        let width = st.written.len();
        let orig = bm.ctx.symbols.get(sym).copied();
        let sig_name = orig
            .and_then(|o| bm.ctx.module.sigs.get(o.index()))
            .and_then(|s| s.name.clone());
        let mut lo = 0;
        while lo < width {
            if !st.written[lo] {
                lo += 1;
                continue;
            }
            let mut hi = lo + 1;
            while hi < width && st.written[hi] {
                hi += 1;
            }
            let w = as_u32(hi - lo);
            let d = if lo == 0 && hi == width {
                st.cur
            } else {
                bm.ctx.emit(
                    Op::Slice {
                        lo: as_u32(lo),
                        width: w,
                    },
                    &[st.cur],
                    w,
                )?
            };
            let q = bm.ctx.new_sig(w)?;
            let name = match &sig_name {
                Some(dn) if lo == 0 && hi == width => bm.ctx.reg_name(node, &dn.pieces)?,
                _ => RegName(Vec::new()),
            };
            bm.ctx.module.latches.push(Latch {
                name,
                en,
                en_level: Level::Low,
                d,
                q,
            });
            bm.drive(*sym, as_u32(lo), w, q)?;
            lo = hi;
        }
    }
    Ok(())
}
