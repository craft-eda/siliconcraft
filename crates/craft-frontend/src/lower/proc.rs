//! Procedures to logic and registers.
//!
//! A procedure is one driver of the bits that it writes (`driver::DriverKind`). [`unit()`] finds
//! those bits without running the procedure: every assignment and every call that the
//! statements hold, with the subroutines that they call. [`lower_proc()`] runs the statements
//! (`stmt::Exec`) and drives each written range with its final value.
//!
//! - `always_comb`, and `always` with an implicit or a level-sensitive event list, are
//!   combinational: a range that is not assigned on every path becomes a `latch` whose
//!   enable is the condition under which it was assigned, with the warning `RTL0204`; a latch
//!   that nothing reads takes its assigned value with no warning (`Drivers::resolve`). A range
//!   that no path assigns is no latch: it is undriven (`Drivers::unassigned`).
//!   `always_latch` makes the same latches without the warning. A level-sensitive list that
//!   misses a variable that the body reads gives `RTL0208`, and bits that are read before the
//!   body assigns them give `RTL0285` (`order`).
//! - `always_ff`, and `always` with edge events, make registers. One event is the clock,
//!   the event whose signal the outer `if` of the body does not test. A second event is an
//!   asynchronous reset: the outer `if` tests it with the polarity of its edge, its first
//!   branch runs like any other (`if`, `case`, loops and calls fold or unroll) and must give
//!   every variable that it assigns one constant on every path, and those variables are
//!   registers with that reset; the variables that only the other branch assigns, or that
//!   the folded reset branch does not reach, hold their value while the reset is active.
//!   Synchronous resets and enables stay as muxes in front of the register input.

#![allow(
    clippy::many_single_char_names,
    reason = "bits a and b, a value v and a select c, as in the IR rules"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_word::fold::{Decided, Operand, decide_operands, fold_constants};
use craft_word::{Bits, OpKind, OpSpec, Reset, ResetKind, ValueId, ValueRank};

use super::driver::{self, DriverKind, Drivers};
use super::expr::support::{expr_kids, expr_node, kval, static_hit, static_range_hit, value_width};
use super::expr::unknown_cond;
use super::expr::{array_of, expr, flat_view};
use super::lvalue::{Written, written};
use super::name::Layouts;
use super::order::{Early, Order, Rerun};
use super::state::{Cond, Seg, VarMap};
use super::stmt::{Done, Exec, Undef};
use super::{Cx, KnownVal};
use crate::codes::{
    RTL0204, RTL0205, RTL0206, RTL0207, RTL0208, RTL0215, RTL0218, RTL0219, RTL0220, RTL0235,
    RTL0240, RTL0241, RTL0242, RTL0243, RTL0244, RTL0252, RTL0258, RTL0260, RTL0262, RTL0285,
    WIDTH_RULE,
};
use crate::exchange::model::{
    BinOp, CaseItem, CaseKind, Edge, Event, Expr, Proc, ProcKind, Span, Stmt, Timing, Type,
    UnaryOp, VarKind,
};

type R<T> = Result<T, Diagnostic>;

/// A stretch of a variable between two cuts: its bounds, and the segment of the reset and of the
/// next state that hold it, if any.
type Stretch = (u32, u32, Option<Seg>, Option<Seg>);

/// What the plan of the drivers needs to know of a procedure.
pub(crate) struct ProcUnit {
    /// The kind of driver.
    pub kind: DriverKind,
    /// Where the procedure is.
    pub span: Span,
    /// The words that name it in a message.
    pub what: String,
    /// The writes of the procedure, or the error of a left side.
    pub written: R<Vec<Written>>,
    /// Whether it is a general purpose `always` that classifies without error.
    pub plain: bool,
    /// Bodies of additional plain synchronous `always` procedures on the same clock edge that
    /// write the same unpacked array, overlaid in source order after this procedure's body.
    pub merged_bodies: Vec<u32>,
    /// True when this procedure was merged into an earlier `ProcUnit` via `merge_sync_arrays`.
    pub skipped: bool,
}

/// How a procedure is lowered.
enum Mode {
    Comb {
        /// `always_latch`: latches are no warning.
        latch: bool,
        /// The variables of a level-sensitive event list: the list is checked.
        listed: Option<BTreeSet<u32>>,
    },
    Ff {
        events: Vec<Event>,
    },
}

pub(crate) fn stmt_at<'m>(cx: &Cx<'m>, i: u32) -> R<&'m Stmt> {
    cx.md
        .stmts
        .get(i as usize)
        .ok_or_else(|| Diagnostic::new(RTL0252, format!("statement {i} is not in the module")))
}

fn err(
    cx: &Cx<'_>,
    code: craft_api::diag::Code,
    span: &Span,
    msg: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(code, msg).at(super::location(cx.ex, span))
}

pub(super) fn var_name(cx: &Cx<'_>, var: u32) -> String {
    cx.md
        .vars
        .get(var as usize)
        .map_or_else(|| format!("variable {var}"), |v| v.name.clone())
}

/// The name of the register of array type that holds the whole unpacked array `var`, its
/// elements in the order of the array (`Layouts::array_seq_name`).
fn array_seq_name(cx: &Cx<'_>, d: &mut Drivers<'_>, var: u32, (a, b): (u32, u32)) -> R<String> {
    let base = var_name(cx, var);
    let width = d.width(cx, var)?;
    let ty = cx.md.vars.get(var as usize).map(|v| v.ty);
    ty.filter(|_| (a, b) == (0, width))
        .and_then(|ty| cx.layouts.array_seq_name(cx.ex, &base, ty))
        .ok_or_else(|| {
            Diagnostic::new(
                RTL0252,
                format!("bits {a} to {b} are outside the variable `{base}`"),
            )
        })
}

/// The name of the sequential element that holds bits `a..b` of `var`: the declared name of
/// each of its bits (`q[5]`, `mem[3][5]`, `s.f[2]`), in the form of `craft_word::bit_names`.
fn seq_name(cx: &Cx<'_>, d: &mut Drivers<'_>, var: u32, a: u32, b: u32) -> R<String> {
    let base = var_name(cx, var);
    d.width(cx, var)?;
    let ty = cx.md.vars.get(var as usize).map(|v| v.ty);
    ty.and_then(|ty| d.seq_name(cx, &base, ty, a, b))
        .ok_or_else(|| {
            Diagnostic::new(
                RTL0252,
                format!("bits {a} to {b} are outside the variable `{base}`"),
            )
        })
}

/// The variables that expression `root` reads.
fn refs(cx: &Cx<'_>, root: u32) -> R<BTreeSet<u32>> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let e = expr_node(cx, i)?;
        if let Expr::Ref { var, .. } = e {
            out.insert(*var);
        }
        stack.extend(expr_kids(cx, e));
    }
    Ok(out)
}

fn kind_word(k: ProcKind) -> &'static str {
    match k {
        ProcKind::AlwaysComb => "always_comb",
        ProcKind::AlwaysFf => "always_ff",
        ProcKind::AlwaysLatch => "always_latch",
        ProcKind::Always => "always",
    }
}

// ----- the writes of a procedure -----

/// The bits that the statements under `body` write, with the subroutines that they call.
fn collect_writes(cx: &Cx<'_>, body: u32) -> R<Vec<Written>> {
    let mut out = Vec::new();
    collect_in(cx, body, &mut out, &mut BTreeSet::new())?;
    Ok(out)
}

/// [`collect_writes`] into `out`; `locals` gets the local variables that the statements write.
fn collect_in(cx: &Cx<'_>, body: u32, out: &mut Vec<Written>, locals: &mut BTreeSet<u32>) -> R<()> {
    let mut stmts = vec![body];
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    while let Some(s) = stmts.pop() {
        let mut roots: Vec<u32> = Vec::new();
        match stmt_at(cx, s)? {
            Stmt::Empty { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Unsupported { .. } => {}
            Stmt::Block { items, .. } => stmts.extend(items.iter().rev()),
            Stmt::Expr { e, .. } => roots.push(*e),
            Stmt::Local { init, .. } => roots.extend(init),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                roots.push(*cond);
                match static_cond(cx, *cond)? {
                    Some(true) => stmts.push(*then_),
                    Some(false) => stmts.extend(else_),
                    None => {
                        stmts.push(*then_);
                        stmts.extend(else_);
                    }
                }
            }
            Stmt::Case {
                kind,
                sel,
                items,
                default,
                ..
            } => {
                roots.push(*sel);
                for it in items {
                    roots.extend(it.matches.iter().copied());
                    for r in &it.ranges {
                        roots.extend(r.lo);
                        roots.extend(r.hi);
                    }
                }
                match static_item(cx, *kind, *sel, items)? {
                    Some(Taken::Item(i)) => stmts.extend(items.get(i).map(|it| it.body)),
                    Some(Taken::Default) => stmts.extend(default),
                    None => {
                        stmts.extend(items.iter().map(|it| it.body));
                        stmts.extend(default);
                    }
                }
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                stmts.extend(init.iter().rev());
                roots.extend(cond);
                roots.extend(step.iter().copied());
                stmts.push(*body);
            }
            Stmt::Repeat { count, body, .. } => {
                roots.push(*count);
                stmts.push(*body);
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                roots.push(*cond);
                stmts.push(*body);
            }
            Stmt::Foreach { array, body, .. } => {
                roots.push(*array);
                stmts.push(*body);
            }
            Stmt::Return { e, .. } => roots.extend(e),
        }
        for r in roots {
            scan_expr(cx, r, out, &mut stmts, &mut seen, locals)?;
        }
    }
    Ok(())
}

/// The truth of `if` condition `e` when it is a constant, by the rule of the executor
/// (`Exec::cond_of`): a constant with an x or z bit is true only where a known bit is 1 (IEEE
/// 1800-2023 12.4). A defined 0 operand of `&&` makes it 0 and a defined nonzero operand of
/// `||` makes it 1 whatever the other operand is (11.4.7), and `!` of a decided operand is
/// decided: the worker sends each constant subtree as one `const`, so the executor folds the
/// `and`, `or` and `not` it builds the same way (`expr::fold_op`), and `P && en` with `P` 0 is
/// decided. `None` when the condition is not decided.
fn static_cond(cx: &Cx<'_>, e: u32) -> R<Option<bool>> {
    enum Step {
        Enter(u32),
        Exit(u32),
    }
    if let Some(t) = unknown_cond(cx, e)? {
        return Ok(Some(t));
    }
    // One walk on an explicit stack over `&&`, `||` and `!`; any other node is a leaf, decided
    // only when it is a constant without x or z bits.
    let mut steps = vec![Step::Enter(e)];
    let mut out: Vec<Option<bool>> = Vec::new();
    let short = || Diagnostic::new(RTL0252, "the operand stack of a condition ran short");
    while let Some(step) = steps.pop() {
        match step {
            Step::Enter(i) => match expr_node(cx, i)? {
                Expr::Binary {
                    op: BinOp::Land | BinOp::Lor,
                    a,
                    b,
                    ..
                } => {
                    steps.push(Step::Exit(i));
                    steps.push(Step::Enter(*b));
                    steps.push(Step::Enter(*a));
                }
                Expr::Unary {
                    op: UnaryOp::Lnot,
                    a,
                    ..
                } => {
                    steps.push(Step::Exit(i));
                    steps.push(Step::Enter(*a));
                }
                _ => out.push(kval(cx, i)?.map(|k| k.bits != 0)),
            },
            Step::Exit(i) => {
                let v = match expr_node(cx, i)? {
                    Expr::Binary { op, .. } => {
                        let b = out.pop().ok_or_else(short)?;
                        let a = out.pop().ok_or_else(short)?;
                        // The value that decides the operator: 0 for `&&`, 1 for `||`.
                        let decide = *op == BinOp::Lor;
                        match (a, b) {
                            (Some(x), _) | (_, Some(x)) if x == decide => Some(decide),
                            (Some(_), Some(_)) => Some(!decide),
                            _ => None,
                        }
                    }
                    _ => out.pop().ok_or_else(short)?.map(|t| !t),
                };
                out.push(v);
            }
        }
    }
    Ok(out.pop().flatten())
}

/// The branch of a `case` that a constant selection takes.
enum Taken {
    /// The first item that matches (IEEE 1800-2023 12.5).
    Item(usize),
    /// No item matches: the default, if there is one.
    Default,
}

/// What a `case` takes when the items up to the first one that surely matches (or all of them)
/// are decided against the selector; `None` when one of them is not a constant.
fn static_item(cx: &Cx<'_>, kind: CaseKind, sel: u32, items: &[CaseItem]) -> R<Option<Taken>> {
    for (i, it) in items.iter().enumerate() {
        let mut hit = false;
        for m in &it.matches {
            match static_hit(cx, kind, sel, *m)? {
                Some(true) => hit = true,
                Some(false) => {}
                None => return Ok(None),
            }
        }
        for r in &it.ranges {
            match static_range_hit(cx, sel, (r.lo, r.hi))? {
                Some(true) => hit = true,
                Some(false) => {}
                None => return Ok(None),
            }
        }
        if hit {
            return Ok(Some(Taken::Item(i)));
        }
    }
    Ok(Some(Taken::Default))
}

/// The writes inside expression `root`: assignments, output arguments of calls, and the bodies
/// of the subroutines that it calls, which go to `stmts`.
fn scan_expr(
    cx: &Cx<'_>,
    root: u32,
    out: &mut Vec<Written>,
    stmts: &mut Vec<u32>,
    seen: &mut BTreeSet<u32>,
    locals: &mut BTreeSet<u32>,
) -> R<()> {
    let mut stack = vec![root];
    let mut keep = |cx: &Cx<'_>, w: Written| {
        let kept = cx
            .md
            .vars
            .get(w.var as usize)
            .is_some_and(|v| v.kind != VarKind::Local);
        if !kept {
            locals.insert(w.var);
        }
        kept
    };
    while let Some(i) = stack.pop() {
        let e = expr_node(cx, i)?;
        match e {
            Expr::Assign { lhs, .. } => {
                for w in written(cx, *lhs)? {
                    if keep(cx, w) {
                        out.push(w);
                    }
                }
            }
            Expr::Call { sub, args, .. } => {
                let Some(sd) = cx.md.subs.get(*sub as usize) else {
                    continue;
                };
                if seen.insert(*sub) {
                    stmts.push(sd.body);
                }
                for (a, actual) in sd.args.iter().zip(args) {
                    if a.dir != crate::exchange::model::PortDir::In {
                        for w in written(cx, *actual)? {
                            if keep(cx, w) {
                                out.push(w);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        stack.extend(expr_kids(cx, e));
    }
    Ok(())
}

/// Whether calling subroutine `sub` writes a variable that is not its own: an output or inout
/// argument, or a variable of the module.
///
/// # Errors
/// The errors of the left sides of the subroutine.
pub(crate) fn has_side_effects(cx: &Cx<'_>, sub: u32) -> R<bool> {
    let Some(sd) = cx.md.subs.get(sub as usize) else {
        return Ok(false);
    };
    if sd
        .args
        .iter()
        .any(|a| a.dir != crate::exchange::model::PortDir::In)
    {
        return Ok(true);
    }
    Ok(!collect_writes(cx, sd.body)?.is_empty())
}

/// How a procedure drives, for the plan of the drivers. A procedure that cannot be classified
/// is planned as combinational; the lowering reports its error.
pub(crate) fn unit(cx: &mut Cx<'_>, p: &Proc) -> ProcUnit {
    let mode = classify(&*cx, p);
    let plain = p.kind == ProcKind::Always && mode.is_ok();
    let kind = match mode {
        Ok(Mode::Ff { .. }) => DriverKind::Ff,
        Ok(Mode::Comb { latch: true, .. }) => DriverKind::Latch,
        _ => {
            if p.kind == ProcKind::AlwaysLatch {
                DriverKind::Latch
            } else {
                DriverKind::Comb
            }
        }
    };
    ProcUnit {
        kind,
        span: p.span,
        what: format!("the `{}` procedure", kind_word(p.kind)),
        written: planned_writes(cx, p.body),
        plain,
        merged_bodies: Vec::new(),
        skipped: false,
    }
}

/// The clock edge of a procedure with exactly one clock event: the edge and the signal bit.
pub(super) fn single_clock(cx: &Cx<'_>, p: &Proc) -> Option<(Edge, (u32, u32))> {
    let Ok(Mode::Ff { events }) = classify(cx, p) else {
        return None;
    };
    let [ev] = events.as_slice() else {
        return None;
    };
    let sig = bit_target(cx, ev.expr).ok().flatten()?;
    Some((ev.edge, sig))
}

/// Merges two or more plain `always` synchronous procedures that share the exact same single
/// clock edge (with no asynchronous reset) and write only the same unpacked array variable,
/// such as generated memories with several write ports. Each merged procedure executes
/// independently against the pre-clock state and its writes are overlaid in source order.
pub(crate) fn merge_sync_arrays(cx: &Cx<'_>, procs: &[Proc], units: &mut [ProcUnit]) {
    let mut writers: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, u) in units.iter().enumerate() {
        if let Ok(list) = &u.written {
            for w in list {
                let v = writers.entry(w.var).or_default();
                if v.last() != Some(&i) {
                    v.push(i);
                }
            }
        }
    }
    for (var, ws) in writers {
        if ws.len() < 2 {
            continue;
        }
        let is_unpacked_array = cx.md.vars.get(var as usize).is_some_and(|v| {
            v.kind == VarKind::Variable
                && matches!(
                    cx.ex.types.get(v.ty as usize),
                    Some(crate::exchange::model::Type::Array { .. })
                )
        });
        if !is_unpacked_array {
            continue;
        }
        let mut clock_key: Option<(Edge, (u32, u32))> = None;
        let mut ok = true;
        for &i in &ws {
            let u = &units[i];
            if !u.plain || u.kind != DriverKind::Ff || u.skipped {
                ok = false;
                break;
            }
            let Ok(list) = &u.written else {
                ok = false;
                break;
            };
            if list.is_empty() || list.iter().any(|w| w.var != var) {
                ok = false;
                break;
            }
            let Ok(Mode::Ff { events }) = classify(cx, &procs[i]) else {
                ok = false;
                break;
            };
            let [ev] = events.as_slice() else {
                ok = false;
                break;
            };
            let Some(sig) = bit_target(cx, ev.expr).ok().flatten() else {
                ok = false;
                break;
            };
            let key = (ev.edge, sig);
            match clock_key {
                None => clock_key = Some(key),
                Some(prev) if prev == key => {}
                Some(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let first = ws[0];
        let mut extra_writes = Vec::new();
        let mut extra_bodies = Vec::new();
        for &rest in &ws[1..] {
            if let Ok(mut list) = std::mem::replace(&mut units[rest].written, Ok(Vec::new())) {
                extra_writes.append(&mut list);
            }
            extra_bodies.push(procs[rest].body);
            units[rest].skipped = true;
        }
        if let Ok(list) = &mut units[first].written {
            list.append(&mut extra_writes);
        }
        units[first].merged_bodies.extend(extra_bodies);
    }
}

/// The bits that the procedure body `body` writes, for the plan of the drivers: as
/// [`collect_writes`], except that a `for` loop whose bounds are constants (the loop variable
/// starts at a constant, the condition is a constant for each value and the step changes only
/// the loop variable) gives the bits that each iteration writes, with the loop variable known,
/// so `a[i].f` is the field of each element and not the whole array. The iterations are those
/// that the lowering unrolls (at most `unroll_limit`); a loop that does not fit keeps the
/// longest static prefix of its writes.
fn planned_writes(cx: &mut Cx<'_>, body: u32) -> R<Vec<Written>> {
    let mut out = Vec::new();
    planned_in(cx, body, &mut out, &mut BTreeSet::new())?;
    Ok(out)
}

fn planned_in(
    cx: &mut Cx<'_>,
    body: u32,
    out: &mut Vec<Written>,
    locals: &mut BTreeSet<u32>,
) -> R<()> {
    let mut stmts = vec![body];
    let mut seen = BTreeSet::new();
    // The constant that a local was declared with: `for (int i = 0; ...)` is the declaration
    // of `i` before the loop, and the loop has no initial statement.
    let mut inits: BTreeMap<u32, KnownVal> = BTreeMap::new();
    while let Some(s) = stmts.pop() {
        match stmt_at(cx, s)? {
            Stmt::Block { items, .. } => stmts.extend(items.iter().rev()),
            Stmt::Local {
                var, init: Some(e), ..
            } => {
                let (var, e) = (*var, *e);
                collect_in(cx, s, out, locals)?;
                locals.remove(&var);
                match kval(cx, e)? {
                    Some(k) => {
                        inits.insert(
                            var,
                            KnownVal {
                                width: k.width,
                                bits: k.bits,
                            },
                        );
                    }
                    None => {
                        inits.remove(&var);
                    }
                }
            }
            Stmt::If {
                then_, else_, cond, ..
            } => {
                // The condition and the branches that can run.
                scan_expr(cx, *cond, out, &mut stmts, &mut seen, locals)?;
                match static_cond(cx, *cond)? {
                    Some(true) => stmts.push(*then_),
                    Some(false) => stmts.extend(else_),
                    None => {
                        stmts.extend(else_);
                        stmts.push(*then_);
                    }
                }
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                let (init, cond, step, body) = (init.clone(), *cond, step.clone(), *body);
                let declared = (|| {
                    let Some(Expr::Assign { lhs, .. }) =
                        step.first().and_then(|e| expr_node(cx, *e).ok())
                    else {
                        return None;
                    };
                    match expr_node(cx, *lhs).ok()? {
                        Expr::Ref { var, .. } if !locals.contains(var) => inits.get(var).copied(),
                        _ => None,
                    }
                })();
                let before = out.len();
                // The condition and the step, then the iterations, then the initial
                // statements, as `collect_in` visits them.
                for r in cond.iter().chain(&step) {
                    scan_expr(cx, *r, out, &mut stmts, &mut seen, locals)?;
                }

                if for_writes(cx, &init, cond, &step, body, declared, out, locals)? {
                    // A variable that the body writes and no iteration wrote (a loop that
                    // runs no iteration, or a write that no iteration reaches) is still
                    // driven by the procedure: it keeps its static prefix.
                    let mut stat = Vec::new();
                    collect_in(cx, body, &mut stat, &mut BTreeSet::new())?;
                    let seen_vars: BTreeSet<u32> = out[before..].iter().map(|w| w.var).collect();
                    out.extend(stat.into_iter().filter(|w| !seen_vars.contains(&w.var)));
                    for i in init.iter().rev() {
                        collect_in(cx, *i, out, locals)?;
                    }
                } else {
                    out.truncate(before);
                    collect_in(cx, s, out, locals)?;
                }
            }
            _ => collect_in(cx, s, out, locals)?,
        }
    }
    Ok(())
}

/// The writes of the iterations of a `for` loop with constant bounds, into `out`; `false`
/// when the loop is not of that form (the caller then plans it by the static prefix).
/// `declared` is the constant that the loop variable was declared with before the loop, for a
/// loop that has no initial statement.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the parts of the loop, the declared value and the two outputs; one walk of the iterations"
)]
fn for_writes(
    cx: &mut Cx<'_>,
    init: &[u32],
    cond: Option<u32>,
    step: &[u32],
    body: u32,
    declared: Option<KnownVal>,
    out: &mut Vec<Written>,
    locals: &mut BTreeSet<u32>,
) -> R<bool> {
    let (Some(cond), [step]) = (cond, step) else {
        return Ok(false);
    };
    let Expr::Assign {
        lhs: step_lhs,
        rhs: step_rhs,
        op: step_op,
        ..
    } = expr_node(cx, *step)?
    else {
        return Ok(false);
    };
    let (step_lhs, step_rhs, step_op) = (*step_lhs, *step_rhs, *step_op);
    let Expr::Ref { var, .. } = expr_node(cx, step_lhs)? else {
        return Ok(false);
    };
    let var = *var;
    let first = match init {
        [] => declared,
        [i] => {
            let (v, e) = match stmt_at(cx, *i)? {
                Stmt::Local {
                    var: v,
                    init: Some(e),
                    ..
                } => (*v, *e),
                Stmt::Expr { e, .. } => match expr_node(cx, *e)? {
                    Expr::Assign {
                        lhs, rhs, op: None, ..
                    } => match expr_node(cx, *lhs)? {
                        Expr::Ref { var: v, .. } => (*v, *rhs),
                        _ => return Ok(false),
                    },
                    _ => return Ok(false),
                },
                _ => return Ok(false),
            };
            if v != var {
                return Ok(false);
            }
            kval(cx, e)?.map(|k| KnownVal {
                width: k.width,
                bits: k.bits,
            })
        }
        _ => return Ok(false),
    };
    let Some(mut cur) = first else {
        return Ok(false);
    };
    let saved = cx.known.get(&var).copied();
    let limit = cx.opts.unroll_limit;
    let mut count = 0u64;
    let result = loop {
        cx.known.insert(var, cur);
        let Some(go) = kval(cx, cond)? else {
            break false;
        };
        if go.bits == 0 {
            break true;
        }
        count += 1;
        if count > limit {
            break false;
        }
        let mut inner = BTreeSet::new();
        let at = out.len();
        planned_in(cx, body, out, &mut inner)?;
        // A body that changes the loop variable has no constant per iteration.
        if inner.contains(&var) || out[at..].iter().any(|w| w.var == var) {
            break false;
        }
        locals.extend(inner);
        let Some(by) = kval(cx, step_rhs)? else {
            break false;
        };
        let next = match step_op {
            None => Some(by.bits),
            Some(BinOp::Add) => Some(cur.bits.wrapping_add(by.bits)),
            Some(BinOp::Sub) => Some(cur.bits.wrapping_sub(by.bits)),
            Some(BinOp::Mul) => Some(cur.bits.wrapping_mul(by.bits)),
            Some(_) => None,
        };
        let Some(next) = next else {
            break false;
        };
        let mask = if cur.width >= 128 {
            u128::MAX
        } else {
            (1u128 << cur.width) - 1
        };
        cur.bits = next & mask;
    };
    match saved {
        Some(k) => {
            cx.known.insert(var, k);
        }
        None => {
            cx.known.remove(&var);
        }
    }
    Ok(result)
}

// ----- classification -----

fn classify(cx: &Cx<'_>, p: &Proc) -> R<Mode> {
    let events_mode = |events: &[Event], always_ff: bool| -> R<Mode> {
        let edges = events.iter().filter(|e| e.edge != Edge::Any).count();
        if edges == 0 && !always_ff {
            let mut listed = BTreeSet::new();
            for e in events {
                listed.extend(refs(cx, e.expr)?);
            }
            return Ok(Mode::Comb {
                latch: false,
                listed: Some(listed),
            });
        }
        if let Some(bad) = events.iter().find(|e| e.edge == Edge::Any) {
            let name = refs(cx, bad.expr)?.into_iter().next().map_or_else(
                || "an expression".to_owned(),
                |v| format!("`{}`", var_name(cx, v)),
            );
            let at = crate::lower::expr::support::expr_span(expr_node(cx, bad.expr)?);
            return Err(err(
                cx,
                RTL0219,
                &at,
                format!(
                    "the event list mixes edge events with the event on {name}, which has no edge; a register has one clock and, if any, one asynchronous control, all with `posedge` or `negedge`"
                ),
            ));
        }
        Ok(Mode::Ff {
            events: events.to_vec(),
        })
    };
    match (p.kind, &p.timing) {
        (ProcKind::AlwaysComb, _) | (ProcKind::Always, Timing::Implicit) => Ok(Mode::Comb {
            latch: false,
            listed: None,
        }),
        (ProcKind::AlwaysLatch, _) => Ok(Mode::Comb {
            latch: true,
            listed: None,
        }),
        (ProcKind::AlwaysFf, Timing::Events { events }) if !events.is_empty() => {
            events_mode(events, true)
        }
        (ProcKind::AlwaysFf, _) => Err(err(
            cx,
            RTL0243,
            &p.span,
            "this `always_ff` has no event list, so it has no clock",
        )),
        (ProcKind::Always, Timing::None) => Err(err(
            cx,
            RTL0218,
            &p.span,
            "this `always` has no event control at the top; its body holds its own timing controls",
        )),
        (ProcKind::Always, Timing::Events { events }) => {
            if events.is_empty() {
                return Err(err(
                    cx,
                    RTL0243,
                    &p.span,
                    "this `always` has an empty event list",
                ));
            }
            let edges = events.iter().filter(|e| e.edge != Edge::Any).count();
            if edges != 0 && edges != events.len() {
                return Err(err(
                    cx,
                    RTL0219,
                    &p.span,
                    "the event list of this `always` mixes edge events with events that have no edge; a register has one clock and, if any, one asynchronous control, all with `posedge` or `negedge`",
                ));
            }
            events_mode(events, false)
        }
    }
}

// ----- lowering -----

/// The warnings for reads of local variables that were not assigned: one per variable. A static
/// variable of a subroutine is the error `RTL0258` instead.
pub(crate) fn undefined_reads(cx: &mut Cx<'_>, undef: &[Undef]) {
    let mut by_var: BTreeMap<u32, (Span, Vec<(u32, u32)>)> = BTreeMap::new();
    for u in undef {
        let e = by_var.entry(u.var).or_insert((u.span, Vec::new()));
        if !e.1.contains(&(u.lo, u.hi)) {
            e.1.push((u.lo, u.hi));
        }
    }
    for (var, (span, ranges)) in by_var {
        let name = var_name(cx, var);
        let text: Vec<String> = ranges
            .iter()
            .map(|(lo, hi)| format!("[{}:{lo}]", hi - 1))
            .collect();
        // A static variable of a subroutine would read the value of an earlier call.
        if let Some(sub) = cx.md.subs.iter().find(|s| s.statics.contains(&var)) {
            let d = Diagnostic::new(
                RTL0258,
                format!(
                    "bits {} of `{name}`, a static variable of subroutine `{}`, are read before the call writes them, so they would hold the value of an earlier call (IEEE 1800-2023 13.3.2); declare the subroutine `automatic` or assign them first",
                    text.join(", "),
                    sub.name
                ),
            )
            .at(super::location(cx.ex, &span))
            .with_payload(serde_json::json!({
                "variable": name,
                "subroutine": sub.name,
                "ranges": ranges.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
            }));
            cx.diags.push(d);
            continue;
        }
        let d = Diagnostic::new(
            RTL0235,
            format!(
                "bits {} of the local variable `{name}` are read before they are assigned on some path; they read as the default of IEEE 1800-2023 Table 6-7",
                text.join(", ")
            ),
        )
        .at(super::location(cx.ex, &span))
        .with_payload(serde_json::json!({
            "variable": name,
            "ranges": ranges.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
        }));
        cx.diags.push(d);
    }
}

/// The note for writes of which only some bits were inside their variable: one per variable.
fn partial_writes(cx: &mut Cx<'_>, writes: &[(u32, Span, bool)]) {
    // The slices of unpacked arrays (`RTL0260`) are counted apart from the parts of packed
    // vectors (`RTL0244`).
    let mut by_var: BTreeMap<(u32, bool), (Span, u64)> = BTreeMap::new();
    for (var, span, unpacked) in writes {
        let e = by_var.entry((*var, *unpacked)).or_insert((*span, 0));
        e.1 += 1;
    }
    for ((var, unpacked), (span, count)) in by_var {
        let name = var_name(cx, var);
        let (code, what, rule) = if unpacked {
            (RTL0260, "elements", "7.4.5, and 11.5.1 by analogy")
        } else {
            (RTL0244, "bits", "11.5.1")
        };
        let d = Diagnostic::new(
            code,
            format!(
                "{} to `{name}` {} {what} outside it, which are not written (IEEE 1800-2023 {rule})",
                craft_api::coverage::times(count).replace("time", "write"),
                if count == 1 { "has" } else { "have" }
            ),
        )
        .at(super::location(cx.ex, &span))
        .with_payload(serde_json::json!({ "variable": name, "count": count }));
        cx.diags.push(d);
    }
}

/// The note for writes that fell outside their variable and did nothing: one per variable.
pub(crate) fn outside_writes(
    cx: &mut Cx<'_>,
    writes: &[(u32, Span)],
    partial: &[(u32, Span, bool)],
) {
    partial_writes(cx, partial);
    let mut by_var: BTreeMap<u32, (Span, u64)> = BTreeMap::new();
    for (var, span) in writes {
        let e = by_var.entry(*var).or_insert((*span, 0));
        e.1 += 1;
    }
    for (var, (span, count)) in by_var {
        let name = var_name(cx, var);
        let d = Diagnostic::new(
            RTL0240,
            format!(
                "{} to `{name}` {} outside its bits and do nothing (IEEE 1800-2023 7.4.5)",
                craft_api::coverage::times(count).replace("time", "write"),
                if count == 1 { "is" } else { "are" }
            ),
        )
        .at(super::location(cx.ex, &span))
        .with_payload(serde_json::json!({ "variable": name, "count": count }));
        cx.diags.push(d);
    }
}

/// The segments of `map` for `var` over `[lo, hi)`, with gaps as `None`.
fn pieces(map: &VarMap, var: u32, lo: u32, hi: u32) -> Vec<(u32, u32, Option<Seg>)> {
    let segs = map.overlap(var, lo, hi);
    let mut out = Vec::new();
    let mut pos = lo;
    for s in &segs {
        let (a, b) = (s.lo.max(lo), s.hi.min(hi));
        if pos < a {
            out.push((pos, a, None));
        }
        out.push((a, b, Some(*s)));
        pos = b;
    }
    if pos < hi {
        out.push((pos, hi, None));
    }
    out
}

fn op(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span) -> R<ValueId> {
    crate::lower::expr::support::emit_op(cx, spec, span)
}

/// Gives the register or latch that makes `q` the keep flag when the variable `var` is declared
/// with `(* keep *)`. `q` is the result of the `reg` or `latch` op that the caller has just built
/// (`op` never returns another value for them), so the flag cannot be refused (`WRD0103`).
pub(super) fn mark_keep(cx: &mut Cx<'_>, var: u32, q: ValueId) -> R<()> {
    if cx.md.vars.get(var as usize).is_some_and(|v| v.keep) {
        let o = cx.ir.value_op(q);
        cx.ir.set_op_keep(o, true)?;
        cx.kept.insert(var);
    }
    Ok(())
}

/// The note `RTL0276` for each variable that is declared with `(* keep *)` and that no register
/// or latch holds, at its declaration, in variable order.
pub(super) fn note_unheld_keeps(cx: &mut Cx<'_>) {
    for (i, v) in cx.md.vars.iter().enumerate() {
        let var = u32::try_from(i).unwrap_or(u32::MAX);
        if v.keep && !cx.kept.contains(&var) {
            cx.diags.push(
                Diagnostic::new(
                    crate::codes::RTL0276,
                    format!(
                        "`{}` is declared with `keep`, but no register or latch holds it, so the attribute has no effect",
                        v.name
                    ),
                )
                .at(super::location(cx.ex, &v.span)),
            );
        }
    }
}

/// The array type of the register of `var` for the bits `[lo, hi)` that a procedure drives: the
/// variable is an unpacked array (its first dimension), and the procedure drives all of it.
/// A part of an array, or a struct with an array in it, is a register of integer type.
fn array_reg_type(
    cx: &Cx<'_>,
    d: &mut Drivers<'_>,
    var: u32,
    (lo, hi): (u32, u32),
) -> R<Option<craft_word::Ty>> {
    let Some(v) = cx.md.vars.get(var as usize) else {
        return Ok(None);
    };
    let Some(Type::Array { elem, left, right }) = cx.ex.types.get(v.ty as usize) else {
        return Ok(None);
    };
    if lo != 0 || hi != d.width(cx, var)? {
        return Ok(None);
    }
    let count = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
    let row = cx.layouts.storage(*elem).unwrap_or(0);
    Ok(u32::try_from(count)
        .ok()
        .zip(u32::try_from(row).ok())
        .and_then(|(n, w)| craft_word::Ty::array(n, w))
        .filter(|t| matches!(t, craft_word::Ty::Array { len, elem } if u64::from(*len) * u64::from(*elem) == u64::from(hi))))
}

/// `sel ? t : f` over the bits of a register. The register of an array is merged as arrays: the
/// register output and the data it takes are values of its array type, so the hold is the
/// register itself.
fn hold_mux(
    cx: &mut Cx<'_>,
    array_ty: Option<craft_word::Ty>,
    (sel, t, f): (ValueId, ValueId, ValueId),
    span: &Span,
) -> R<ValueId> {
    let Some(ty) = array_ty else {
        return op(cx, OpSpec::Mux { sel, t, f }, span);
    };
    let ta = array_of(cx, t, ty, span)?;
    let fa = array_of(cx, f, ty, span)?;
    let m = op(cx, OpSpec::Mux { sel, t: ta, f: fa }, span)?;
    flat_view(cx, m, span)
}

fn cut(cx: &mut Cx<'_>, s: &Seg, a: u32, b: u32, span: &Span) -> R<ValueId> {
    crate::lower::expr::support::extract_value(cx, s.value, a - s.lo, b - a, span)
}

fn concat(cx: &mut Cx<'_>, parts_lsb_first: &[ValueId], span: &Span) -> R<ValueId> {
    let rev: Vec<ValueId> = parts_lsb_first.iter().rev().copied().collect();
    match rev.as_slice() {
        [one] => Ok(*one),
        _ => op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &rev,
            },
            span,
        ),
    }
}

/// Lowers procedure `p` and drives the bits that it writes. A variable with an initial value
/// that a register drives goes to `regs`.
///
/// # Errors
/// The errors of the procedure, with the codes of its kind.
pub(crate) fn lower_proc(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    p: &Proc,
    unit: &ProcUnit,
    regs: &mut BTreeSet<u32>,
) -> R<()> {
    if unit.skipped {
        return Ok(());
    }
    let Ok(list) = &unit.written else {
        return Ok(());
    };
    let ivs = d.merge_writes(cx, list)?;
    match classify(cx, p)? {
        Mode::Comb { latch, listed } => comb(cx, d, layouts, p, (latch, listed), &ivs),
        Mode::Ff { events } => ff(
            cx,
            d,
            layouts,
            p,
            (&events, &unit.merged_bodies),
            &ivs,
            regs,
        ),
    }
}

/// The warnings for the variables that a combinational procedure reads before it assigns them.
fn early_reads(cx: &mut Cx<'_>, early: &[Early]) {
    for e in early {
        let name = var_name(cx, e.var);
        let text: Vec<String> = e
            .ranges
            .iter()
            .map(|(lo, hi)| format!("[{}:{lo}]", hi - 1))
            .collect();
        let d = Diagnostic::new(
            RTL0285,
            format!(
                "this combinational procedure reads bits {} of `{name}` before it assigns them, the first at {} with the assignment at {}; simulation reads the value of the previous run of the procedure (IEEE 1800-2023 10.4.1), the logic has the value assigned later; move the assignment in front of the read",
                text.join(", "),
                driver::at(cx, &e.read),
                driver::at(cx, &e.assign),
            ),
        )
        .at(super::location(cx.ex, &e.read))
        .at(super::location(cx.ex, &e.assign))
        .with_payload(serde_json::json!({
            "variable": name,
            "ranges": e.ranges.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
        }));
        cx.diags.push(d);
    }
}

/// The warning for the variables that the body reads and its level-sensitive event list does not
/// name.
fn unlisted_reads(cx: &mut Cx<'_>, listed: &BTreeSet<u32>, done: &Done, span: &Span) {
    // A name in the list does not help a variable that is only read too early: `RTL0285` tells
    // what does.
    let early: BTreeSet<u32> = done.early.iter().filter(|e| e.all).map(|e| e.var).collect();
    let names: Vec<String> = done
        .ext_reads
        .iter()
        .filter(|v| !listed.contains(v) && !early.contains(v))
        .map(|v| var_name(cx, *v))
        .collect();
    if names.is_empty() {
        return;
    }
    let list: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    let diag = Diagnostic::new(
        RTL0208,
        format!(
            "the event list of this `always` does not name {}, which the body reads; it is lowered as combinational logic",
            list.join(", ")
        ),
    )
    .at(super::location(cx.ex, span))
    .with_payload(serde_json::json!({ "missing": names }));
    cx.diags.push(diag);
}

/// The latched bits of one variable, and each latch with the value where it is enabled.
type Latched = (Vec<(u32, u32)>, Vec<(ValueId, ValueId)>);

fn comb(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    p: &Proc,
    (latch_kind, listed): (bool, Option<BTreeSet<u32>>),
    ivs: &[(u32, u32, u32)],
) -> R<()> {
    let span = p.span;
    let limit = cx.opts.unroll_limit;
    let rerun = match (&listed, p.kind) {
        (Some(_), _) => Rerun::Listed,
        (None, ProcKind::Always) => Rerun::Named,
        (None, _) => Rerun::Never,
    };
    let mut ex = Exec::new(&mut *d, layouts, limit, false);
    ex.order = Some(Order::new(ivs.iter().map(|i| i.0).collect(), rerun));
    ex.run(cx, p.body)?;
    let done = ex.finish();
    cx.fold.peak_run(done.iters, done.calls);
    undefined_reads(cx, &done.undef);
    early_reads(cx, &done.early);
    outside_writes(cx, &done.outside_writes, &done.partial_writes);
    if let Some(listed) = &listed {
        unlisted_reads(cx, listed, &done, &span);
    }
    let mut latched: BTreeMap<u32, Latched> = BTreeMap::new();
    for &(var, lo, hi) in ivs {
        // Neighbours that are assigned on the same paths are one range, so that bits written
        // one by one are one latch. Bits that no path assigns hold nothing: no latch, but the
        // value of bits that nothing drives.
        let mut runs: Vec<(u32, u32, Cond, Vec<ValueId>)> = Vec::new();
        for (a, b, seg) in pieces(&done.st.cur, var, lo, hi) {
            let asg = seg.map_or(Cond::Never, |s| s.asg);
            let v = match seg {
                Some(s) if asg != Cond::Never => cut(cx, &s, a, b, &span)?,
                _ => d.unassigned(cx, var, (a, b), &span)?,
            };
            match runs.last_mut() {
                Some(r) if r.2 == asg => {
                    r.1 = b;
                    r.3.push(v);
                }
                _ => runs.push((a, b, asg, vec![v])),
            }
        }
        let mut parts: Vec<ValueId> = Vec::new();
        for (a, b, asg, vals) in runs {
            let v = concat(cx, &vals, &span)?;
            if matches!(asg, Cond::Always | Cond::Never) {
                parts.push(v);
            } else {
                let en = asg.value(cx, &span)?;
                let name = seq_name(cx, d, var, a, b)?;
                let q = op(
                    cx,
                    OpSpec::Latch {
                        name: &name,
                        en,
                        d: v,
                    },
                    &span,
                )?;
                mark_keep(cx, var, q)?;
                parts.push(q);
                let e = latched.entry(var).or_default();
                e.0.push((a, b));
                e.1.push((q, v));
            }
        }
        let whole = concat(cx, &parts, &span)?;
        d.drive(cx, var, lo, hi - lo, whole, &span)?;
    }
    if !latch_kind {
        for (var, (ranges, ops)) in latched {
            let name = var_name(cx, var);
            let text: Vec<String> = ranges
                .iter()
                .map(|(lo, hi)| format!("[{}:{lo}]", hi - 1))
                .collect();
            let diag = Diagnostic::new(
                RTL0204,
                format!(
                    "this combinational procedure does not assign bits {} of `{name}` on every path, so they become a latch",
                    text.join(", ")
                ),
            )
            .at(super::location(cx.ex, &span))
            .with_payload(serde_json::json!({
                "variable": name,
                "ranges": ranges.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
            }));
            d.latch(var, ranges, ops, diag);
        }
    }
    Ok(())
}

// ----- registers -----

/// The statement that `s` is once blocks that hold one statement are looked through.
fn unwrap_block(cx: &Cx<'_>, s: u32) -> R<u32> {
    let mut cur = s;
    loop {
        match stmt_at(cx, cur)? {
            Stmt::Block { items, .. } => {
                let mut real = Vec::new();
                for i in items {
                    if !matches!(stmt_at(cx, *i)?, Stmt::Empty { .. }) {
                        real.push(*i);
                    }
                }
                match real.as_slice() {
                    [one] => cur = *one,
                    _ => return Ok(cur),
                }
            }
            _ => return Ok(cur),
        }
    }
}

/// The `if` chain at the top of a body: the conditions, and the first `if`.
fn outer_chain(cx: &Cx<'_>, body: u32) -> R<Option<(Vec<u32>, u32)>> {
    let first = unwrap_block(cx, body)?;
    let mut conds = Vec::new();
    let mut cur = first;
    while let Stmt::If { cond, else_, .. } = stmt_at(cx, cur)? {
        conds.push(*cond);
        let Some(e) = else_ else {
            break;
        };
        let u = unwrap_block(cx, *e)?;
        if !matches!(stmt_at(cx, u)?, Stmt::If { .. }) {
            break;
        }
        cur = u;
    }
    Ok(if conds.is_empty() {
        None
    } else {
        Some((conds, first))
    })
}

/// The one-bit variable and bit offset that expression `e` selects, looking through conversions.
pub(super) fn bit_target(cx: &Cx<'_>, e: u32) -> R<Option<(u32, u32)>> {
    let mut cur = e;
    loop {
        match expr_node(cx, cur)? {
            Expr::Conv { a, .. } => cur = *a,
            _ => {
                return Ok(super::expr::fixed_target(cx, cur)?
                    .filter(|f| f.width == 1)
                    .map(|f| (f.var, f.lo)));
            }
        }
    }
}

/// Whether condition expression `cond` references the signal of event expression `ev`.
/// When `ev` selects one constant bit of a variable (such as a field of a struct), references
/// to disjoint constant slices of that same variable do not count as testing `ev`.
fn cond_touches_event(cx: &Cx<'_>, cond: u32, ev: u32) -> R<bool> {
    let ev_refs = refs(cx, ev)?;
    let cond_refs = refs(cx, cond)?;
    if ev_refs.is_disjoint(&cond_refs) {
        return Ok(false);
    }
    let Some((ev_var, ev_bit)) = bit_target(cx, ev)? else {
        return Ok(true);
    };
    let mut stack = vec![cond];
    while let Some(id) = stack.pop() {
        if let Some(f) = super::expr::fixed_target(cx, id)?
            && f.var == ev_var
        {
            if f.lo <= ev_bit && ev_bit < f.lo + f.width {
                return Ok(true);
            }
            continue;
        }
        let e = expr_node(cx, id)?;
        if let Expr::Ref { var, .. } = e {
            if *var == ev_var {
                return Ok(true);
            }
            continue;
        }
        stack.extend(expr_kids(cx, e));
    }
    Ok(false)
}

/// The level of the one-bit signal `target` `(var, bit)` at which condition `e` is true:
/// `Some(true)` for high, `Some(false)` for low, `None` for a form that is not a plain test of
/// that one-bit signal.
fn level(cx: &Cx<'_>, e: u32, target: (u32, u32)) -> R<Option<bool>> {
    let mut neg = false;
    let mut cur = e;
    loop {
        match expr_node(cx, cur)? {
            Expr::Unary {
                op: UnaryOp::Lnot | UnaryOp::Not,
                a,
                ..
            } => {
                neg = !neg;
                cur = *a;
            }
            Expr::Conv { a, .. } => cur = *a,
            Expr::Binary {
                op: op @ (BinOp::Eq | BinOp::Ne),
                a,
                b,
                ..
            } => {
                let k = if bit_target(cx, *a)? == Some(target) {
                    *b
                } else if bit_target(cx, *b)? == Some(target) {
                    *a
                } else {
                    return Ok(None);
                };
                let Some(c) = kval(cx, k)? else {
                    return Ok(None);
                };
                // `v == c` is true at the level `c`; `!=` is the other.
                let high = (c.bits != 0) == (*op == BinOp::Eq);
                return Ok(Some(high != neg));
            }
            _ => return Ok((bit_target(cx, cur)? == Some(target)).then_some(!neg)),
        }
    }
}

/// A value that `fold_bits` has already folded, in this call or an earlier one.
fn folded<'a>(
    vals: &'a BTreeMap<ValueId, Bits>,
    cache: &'a BTreeMap<ValueId, Bits>,
    x: ValueId,
) -> Option<&'a Bits> {
    vals.get(&x).or_else(|| cache.get(&x))
}

/// The value of `v` as bits when it is a constant op or a concatenation, replication,
/// extension or extract of constants, or a `mux` or `onehot_mux` whose data inputs are all the
/// same constant (the select is not looked at). The read of bits that exactly one continuous
/// assignment drives is the value of that assignment (`Drivers::assigned_value`), also through
/// a chain of such reads. `cache` holds the bits of each such read already followed in the
/// module, so the readers of one constant table fold it once.
#[allow(
    clippy::too_many_lines,
    reason = "one loop over the ops that fold, one arm for each"
)]
fn fold_bits(
    cx: &Cx<'_>,
    d: &Drivers<'_>,
    cache: &mut BTreeMap<ValueId, Bits>,
    v: ValueId,
) -> Option<Bits> {
    enum Step {
        Enter(ValueId),
        Exit(ValueId),
        /// The placeholder takes the bits of the value that drives it.
        Alias(ValueId, ValueId),
    }
    let ir = &*cx.ir;
    let mut steps = vec![Step::Enter(v)];
    // The placeholders being followed: coming back to one is a loop of assignments.
    let mut open: BTreeSet<ValueId> = BTreeSet::new();
    let mut vals: BTreeMap<ValueId, Bits> = BTreeMap::new();
    while let Some(s) = steps.pop() {
        match s {
            Step::Enter(x) => {
                if folded(&vals, cache, x).is_some() {
                    continue;
                }
                let o = ir.value_op(x);
                match ir.op_kind(o) {
                    OpKind::Const => {
                        vals.insert(x, ir.const_bits(o));
                    }
                    OpKind::Input => {
                        let b = d.const_input(x)?;
                        vals.insert(x, b.clone());
                    }
                    OpKind::Undef => {
                        let y = d.assigned_value(x)?;
                        if !open.insert(x) {
                            return None;
                        }
                        steps.push(Step::Alias(x, y));
                        steps.push(Step::Enter(y));
                    }
                    OpKind::Concat
                    | OpKind::Replicate
                    | OpKind::Zext
                    | OpKind::Sext
                    | OpKind::Extract => {
                        steps.push(Step::Exit(x));
                        steps.extend(ir.op_args(o).into_iter().map(Step::Enter));
                    }
                    // An op of arithmetic or logic of values that fold: the value of the op,
                    // which `craft_word::fold::fold_constants` gives.
                    k if is_nary(k) => {
                        steps.push(Step::Exit(x));
                        steps.extend(ir.op_args(o).into_iter().map(Step::Enter));
                    }
                    // A select between arms that are the same constant is that constant,
                    // whatever the select is; the select itself is not looked at.
                    OpKind::Mux | OpKind::OnehotMux => {
                        steps.push(Step::Exit(x));
                        steps.extend(ir.op_args(o).into_iter().skip(1).map(Step::Enter));
                    }
                    _ => return None,
                }
            }
            Step::Alias(x, y) => {
                open.remove(&x);
                let b = folded(&vals, cache, y)?.clone();
                ir.probes().fold_bits.add(u64::from(b.width()));
                cache.insert(x, b);
            }
            Step::Exit(x) => {
                let o = ir.value_op(x);
                let args = ir.op_args(o);
                let w = ir.value_width(x);
                let attr = ir.op_attr(o);
                let get = |i: usize| folded(&vals, cache, args[i]);
                let bits_of =
                    |b: &Bits| -> Vec<bool> { (0..b.width()).map(|i| b.bit(i)).collect() };
                let out: Vec<bool> = match ir.op_kind(o) {
                    OpKind::Concat => {
                        let mut lsb_first: Vec<bool> = Vec::new();
                        for a in args.iter().rev() {
                            lsb_first.extend(bits_of(folded(&vals, cache, *a)?));
                        }
                        lsb_first
                    }
                    // The rule of the two-arm `mux` is `MuxSame` of `craft_word::fold`, with the
                    // select opaque; a `onehot_mux` has no such rule (a zero select gives 0),
                    // the frontend takes it under its one-hot assumption.
                    OpKind::Mux => {
                        let (t, f) = (get(1)?, get(2)?);
                        let ops = [Operand::Opaque, Operand::Const(t), Operand::Const(f)];
                        let (_, Decided::Arg(i)) = decide_operands(OpKind::Mux, w, &ops)? else {
                            return None;
                        };
                        bits_of(get(i)?)
                    }
                    OpKind::OnehotMux => {
                        let first = bits_of(get(1)?);
                        for i in 2..args.len() {
                            if bits_of(get(i)?) != first {
                                return None;
                            }
                        }
                        first
                    }
                    k if is_nary(k) => {
                        let mut ops = Vec::with_capacity(args.len());
                        for i in 0..args.len() {
                            ops.push(Operand::Const(get(i)?));
                        }
                        let b = fold_constants(k, [0, 0], w, &ops)?;
                        if b.width() != w {
                            return None;
                        }
                        bits_of(&b)
                    }
                    OpKind::Replicate => {
                        let one = bits_of(get(0)?);
                        (0..attr[0]).flat_map(|_| one.clone()).collect()
                    }
                    OpKind::Zext | OpKind::Sext => {
                        let mut b = bits_of(get(0)?);
                        let fill =
                            ir.op_kind(o) == OpKind::Sext && b.last().copied().unwrap_or(false);
                        b.resize(w as usize, fill);
                        b
                    }
                    // Only the bits of the extract are read, so an extract of a large table costs
                    // its own width.
                    _ => {
                        let b = get(0)?;
                        let lo = attr[0];
                        (lo..(lo + w).min(b.width())).map(|i| b.bit(i)).collect()
                    }
                };
                ir.probes().fold_bits.add(out.len() as u64);
                vals.insert(x, bits_from(&out)?);
            }
        }
    }
    folded(&vals, cache, v).cloned()
}

/// Whether `k` is an op of arithmetic or logic on a plain list of operands (`OpSpec::Nary`).
fn is_nary(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Neg
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
    )
}

/// `Bits` from bits, least significant first.
pub(super) fn bits_from(b: &[bool]) -> Option<Bits> {
    let mut words = vec![0u32; b.len().div_ceil(32)];
    for (i, bit) in b.iter().enumerate() {
        if *bit {
            words[i / 32] |= 1 << (i % 32);
        }
    }
    Bits::from_words(u32::try_from(b.len()).ok()?, &words).ok()
}

#[allow(
    clippy::too_many_lines,
    reason = "the register inference is one sequence of rules"
)]
fn ff(
    cx: &mut Cx<'_>,
    d: &mut Drivers<'_>,
    layouts: &Layouts,
    p: &Proc,
    (events, merged_bodies): (&[Event], &[u32]),
    ivs: &[(u32, u32, u32)],
    regs: &mut BTreeSet<u32>,
) -> R<()> {
    let span = p.span;
    let bare_name = |cx: &Cx<'_>, e: &Event| -> R<String> {
        Ok(match refs(cx, e.expr)?.into_iter().next() {
            Some(v) => var_name(cx, v),
            None => "an expression".to_owned(),
        })
    };
    let event_name =
        |cx: &Cx<'_>, e: &Event| -> R<String> { Ok(format!("`{}`", bare_name(cx, e)?)) };
    if events.len() > 2 {
        let mut names = Vec::new();
        for e in events {
            names.push(event_name(cx, e)?);
        }
        return Err(err(
            cx,
            RTL0205,
            &span,
            format!(
                "the event list has {} events ({}): one clock and {} asynchronous controls; a register has one asynchronous control",
                events.len(),
                names.join(", "),
                events.len() - 1
            ),
        ));
    }
    // Which event is the clock, and the branches of the reset.
    let chain = if events.len() == 2 {
        outer_chain(cx, p.body)?
    } else {
        None
    };
    let (clock, asynch, reset_stmt, other): (Event, Option<Event>, Option<u32>, Option<u32>) =
        if events.len() == 1 {
            (events[0].clone(), None, None, Some(p.body))
        } else {
            let mut candidates = Vec::new();
            for (k, e) in events.iter().enumerate() {
                let mut touched = false;
                if let Some((conds, _)) = &chain {
                    for &c in conds {
                        if cond_touches_event(cx, c, e.expr)? {
                            touched = true;
                            break;
                        }
                    }
                }
                if !touched {
                    candidates.push(k);
                }
            }
            match candidates.as_slice() {
                [] => {
                    let mut names = Vec::new();
                    for e in events {
                        names.push(event_name(cx, e)?);
                    }
                    return Err(err(
                        cx,
                        RTL0207,
                        &span,
                        format!(
                            "every event ({}) is tested by the outer `if`, so none is the clock",
                            names.join(", ")
                        ),
                    ));
                }
                [one] => {
                    let a = events[1 - one].clone();
                    let c = events[*one].clone();
                    let Some((conds, first)) = chain else {
                        return Err(err(cx, RTL0220, &span, "the outer `if` is missing"));
                    };
                    let Stmt::If { then_, else_, .. } = stmt_at(cx, first)? else {
                        return Err(err(cx, RTL0220, &span, "the outer `if` is missing"));
                    };
                    let aname = event_name(cx, &a)?;
                    let vars = refs(cx, a.expr)?;
                    if vars.len() != 1 {
                        return Err(err(
                            cx,
                            RTL0242,
                            &span,
                            if vars.is_empty() {
                                format!("the asynchronous event on {aname} reads no variable")
                            } else {
                                let all: Vec<String> = vars
                                    .iter()
                                    .map(|v| format!("`{}`", var_name(cx, *v)))
                                    .collect();
                                format!(
                                    "the asynchronous event reads {}, not one signal",
                                    all.join(", ")
                                )
                            },
                        ));
                    }
                    let want = a.edge == Edge::Pos;
                    let found = match bit_target(cx, a.expr)? {
                        Some(target) => level(cx, conds[0], target)?,
                        None => None,
                    };
                    match found {
                        Some(l) if l == want => {}
                        found => {
                            let edge = if want { "posedge" } else { "negedge" };
                            let wants = if want { "high" } else { "low" };
                            let raw = bare_name(cx, &a)?;
                            let got = match found {
                                Some(true) => "tests it high",
                                Some(false) => "tests it low",
                                None => "does not test it as a plain one-bit signal",
                            };
                            return Err(err(
                                cx,
                                RTL0220,
                                &span,
                                format!(
                                    "the outer `if` {got}, and the event is `{edge}` on {aname}, which needs the test `{}` ({wants} is the reset level)",
                                    if want { raw } else { format!("!{raw}") }
                                ),
                            ));
                        }
                    }
                    (c, Some(a), Some(*then_), *else_)
                }
                _ => {
                    let mut names = Vec::new();
                    for e in events {
                        names.push(event_name(cx, e)?);
                    }
                    return Err(err(
                        cx,
                        RTL0241,
                        &span,
                        format!(
                            "the outer `if` tests none of the events ({}) as a reset, so either could be the clock",
                            names.join(", ")
                        ),
                    ));
                }
            }
        };
    // The reset branch, run on an empty state.
    let limit = cx.opts.unroll_limit;
    let mut reset_state = None;
    // The constant of each segment of the reset branch, folded once.
    let mut reset_bits: BTreeMap<ValueId, Bits> = BTreeMap::new();
    if let Some(rs) = reset_stmt {
        let mut ex = Exec::new(&mut *d, layouts, limit, false);
        ex.clocked = true;
        ex.run(cx, rs)?;
        let done = ex.finish();
        cx.fold.peak_run(done.iters, done.calls);
        undefined_reads(cx, &done.undef);
        outside_writes(cx, &done.outside_writes, &done.partial_writes);
        // Every variable that the procedure drives gets one constant on every path. The locals
        // of the branch (loop variables, temporaries) are no registers and are not checked.
        let driven: BTreeSet<u32> = ivs.iter().map(|r| r.0).collect();
        for (var, s) in done.st.cur.iter() {
            if !driven.contains(&var) {
                continue;
            }
            if s.asg != Cond::Always {
                return Err(err(
                    cx,
                    RTL0262,
                    &span,
                    format!(
                        "the reset branch assigns bits [{}:{}] of `{}` on some paths only; a register with an asynchronous reset needs one constant on every path",
                        s.hi - 1,
                        s.lo,
                        var_name(cx, var)
                    ),
                ));
            }
            let mut cache = std::mem::take(&mut d.folded);
            let bits = fold_bits(cx, d, &mut cache, s.value);
            d.folded = cache;
            if let Some(b) = bits {
                reset_bits.insert(s.value, b);
            } else {
                return Err(err(
                    cx,
                    RTL0206,
                    &span,
                    format!(
                        "the reset branch assigns bits [{}:{}] of `{}` a value that is not a constant",
                        s.hi - 1,
                        s.lo,
                        var_name(cx, var)
                    ),
                ));
            }
        }
        reset_state = Some(done.st.cur);
    }
    let mut port_log = super::state::PortLog::default();
    let next_state = match other {
        Some(o) => {
            let mut ex = Exec::new(&mut *d, layouts, limit, false);
            ex.clocked = true;
            ex.run_merged(cx, o, merged_bodies)?;
            let done = ex.finish();
            cx.fold.peak_run(done.iters, done.calls);
            undefined_reads(cx, &done.undef);
            outside_writes(cx, &done.outside_writes, &done.partial_writes);
            port_log = done.st.ports;
            done.st.cur
        }
        None => VarMap::new(),
    };
    // The clock and the reset signal.
    let one_bit = |cx: &mut Cx<'_>, d: &mut Drivers<'_>, e: &Event, what: &str| -> R<ValueId> {
        let v = expr(cx, d, e.expr)?;
        let w = value_width(cx, v);
        if w != 1 {
            return Err(err(
                cx,
                WIDTH_RULE,
                &span,
                format!("the {what} of this register has {w} bits, not 1"),
            ));
        }
        if e.edge == Edge::Neg {
            op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                },
                &span,
            )
        } else {
            Ok(v)
        }
    };
    let clk = one_bit(cx, d, &clock, "clock")?;
    let rst = match &asynch {
        Some(a) => Some(one_bit(cx, d, a, "asynchronous control")?),
        None => None,
    };
    // The writes to memories are write ports, in source order.
    super::memory::emit_ports(cx, clk, &port_log, &span)?;
    let empty = VarMap::new();
    let reset_map = reset_state.as_ref().unwrap_or(&empty);
    for &(var, lo, hi) in ivs {
        // A memory is no register: its writes are the ports above.
        if cx.mems.has(var) {
            continue;
        }
        // The ends of every range of the reset and of the next state cut the variable.
        let mut bs: Vec<u32> = vec![lo, hi];
        for m in [reset_map, &next_state] {
            for s in &m.segs(var) {
                bs.extend([s.lo, s.hi].into_iter().filter(|b| *b > lo && *b < hi));
            }
        }
        bs.sort_unstable();
        bs.dedup();
        // What each stretch between two cuts holds: the reset segment and the next-state
        // segment, if any.
        let mut parts: Vec<Stretch> = Vec::new();
        for w in bs.windows(2) {
            let (a, b) = (w[0], w[1]);
            let r = pieces(reset_map, var, a, b)
                .into_iter()
                .next()
                .and_then(|x| x.2);
            let n = pieces(&next_state, var, a, b)
                .into_iter()
                .next()
                .and_then(|x| x.2);
            parts.push((a, b, r.filter(|_| rst.is_some()), n));
        }
        // The registers of an unpacked array that the procedure drives whole, all with or all
        // without the reset, are one register of array type: the elements are not registers of
        // their own. Its type is the array of the elements of the declared top dimension.
        let array_ty = array_reg_type(cx, d, var, (lo, hi))?
            .filter(|_| parts.iter().all(|p| p.2.is_some() == parts[0].2.is_some()));
        // Neighbours with the same kind of register are one register: both reset or both not,
        // and the next state assigned on the same paths.
        let mut groups: Vec<Vec<Stretch>> = Vec::new();
        for p in parts {
            let same = array_ty.is_some()
                || groups.last().and_then(|g| g.last()).is_some_and(|q| {
                    q.2.is_some() == p.2.is_some() && q.3.map(|s| s.asg) == p.3.map(|s| s.asg)
                });
            if same {
                if let Some(g) = groups.last_mut() {
                    g.push(p);
                } else {
                    groups.push(vec![p]);
                }
            } else {
                groups.push(vec![p]);
            }
        }
        let mut outs: Vec<ValueId> = Vec::new();
        for g in groups {
            let (ga, gb) = (g[0].0, g[g.len() - 1].1);
            // The output of the register, as the next state or the hold of a register reads it.
            let mut q: Option<ValueId> = None;
            let mut old = |cx: &mut Cx<'_>, d: &mut Drivers<'_>| -> R<ValueId> {
                if let Some(v) = q {
                    Ok(v)
                } else {
                    let v = d.placeholder(cx, var, ga, gb - ga, &span)?;
                    q = Some(v);
                    Ok(v)
                }
            };
            let uniform = g
                .iter()
                .all(|p| p.3.map(|s| s.asg) == g[0].3.map(|s| s.asg));
            let next = match g[0].3 {
                _ if !uniform => {
                    // The stretches of one array register hold on the paths where they are not
                    // assigned, each by its own condition.
                    let o = old(cx, d)?;
                    let mut vals = Vec::with_capacity(g.len());
                    for (a, b, _, n) in &g {
                        let held = crate::lower::expr::support::extract_value(
                            cx,
                            o,
                            a - ga,
                            b - a,
                            &span,
                        )?;
                        vals.push(match n {
                            None => held,
                            Some(sg) => {
                                let v = cut(cx, sg, *a, *b, &span)?;
                                match sg.asg {
                                    Cond::Val(c) => op(
                                        cx,
                                        OpSpec::Mux {
                                            sel: c,
                                            t: v,
                                            f: held,
                                        },
                                        &span,
                                    )?,
                                    _ => v,
                                }
                            }
                        });
                    }
                    concat(cx, &vals, &span)?
                }
                None => old(cx, d)?,
                Some(first) => {
                    let mut vals = Vec::with_capacity(g.len());
                    for (a, b, _, n) in &g {
                        if let Some(sg) = n {
                            vals.push(cut(cx, sg, *a, *b, &span)?);
                        }
                    }
                    let v = concat(cx, &vals, &span)?;
                    match first.asg {
                        Cond::Val(c) => {
                            let o = old(cx, d)?;
                            hold_mux(cx, array_ty, (c, v, o), &span)?
                        }
                        _ => v,
                    }
                }
            };
            let (din, reset) = match (rst, g[0].2.is_some()) {
                (Some(r), true) => {
                    // The constant of the reset branch is the reset value when it is the whole
                    // range; otherwise the constants of the stretches make a new one.
                    let one = &g[0];
                    let reuse = match one.2 {
                        Some(sg)
                            if g.len() == 1
                                && (one.0, one.1) == (sg.lo, sg.hi)
                                && cx.ir.op_kind(cx.ir.value_op(sg.value)) == OpKind::Const =>
                        {
                            Some(sg.value)
                        }
                        _ => None,
                    };
                    let value = if let Some(v) = reuse {
                        v
                    } else {
                        let mut bits: Vec<bool> = Vec::new();
                        for (a, b, rs, _) in &g {
                            let Some(sg) = rs else {
                                continue;
                            };
                            let whole = reset_bits.get(&sg.value).ok_or_else(|| {
                                err(cx, RTL0206, &span, "the reset value is not a constant")
                            })?;
                            bits.extend((a - sg.lo..b - sg.lo).map(|i| whole.bit(i)));
                        }
                        let bits = bits_from(&bits).ok_or_else(|| {
                            err(cx, RTL0206, &span, "the reset value is not a constant")
                        })?;
                        op(cx, OpSpec::Const(&bits), &span)?
                    };
                    (
                        next,
                        Some(Reset {
                            kind: ResetKind::Async,
                            signal: r,
                            value,
                        }),
                    )
                }
                (Some(r), false) => {
                    // The register holds while the reset is active.
                    let o = old(cx, d)?;
                    let held = if next == o {
                        o
                    } else {
                        hold_mux(cx, array_ty, (r, o, next), &span)?
                    };
                    (held, None)
                }
                (None, _) => (next, None),
            };
            // The register of an array names its elements in the order of the array.
            let name = if array_ty.is_some() {
                array_seq_name(cx, d, var, (ga, gb))?
            } else {
                seq_name(cx, d, var, ga, gb)?
            };
            let (din, reset) = match array_ty {
                Some(ty) => (
                    array_of(cx, din, ty, &span)?,
                    match reset {
                        Some(r) => Some(Reset {
                            value: array_of(cx, r.value, ty, &span)?,
                            ..r
                        }),
                        None => None,
                    },
                ),
                None => (din, reset),
            };
            let q = op(
                cx,
                OpSpec::Reg {
                    name: &name,
                    clk,
                    d: din,
                    en: None,
                    reset,
                },
                &span,
            )?;
            mark_keep(cx, var, q)?;
            // A reader of the variable reads its bits: the integer form of the array.
            outs.push(if array_ty.is_some() {
                flat_view(cx, q, &span)?
            } else {
                q
            });
        }
        let whole = concat(cx, &outs, &span)?;
        d.drive(cx, var, lo, hi - lo, whole, &span)?;
        if cx
            .md
            .vars
            .get(var as usize)
            .is_some_and(|v| v.init.is_some() && v.kind == VarKind::Variable)
        {
            regs.insert(var);
        }
    }
    Ok(())
}

/// Whether an op has no effect besides its values, so that it can go when nothing reads them.
fn pure_op(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Const
            | OpKind::Undef
            | OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Neg
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR
            | OpKind::Icmp
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
            | OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Mux
            | OpKind::OnehotMux
            | OpKind::Bitcast
            | OpKind::ArrayGet
            | OpKind::ArrayInject
            | OpKind::ArrayCreate
    )
}

/// The number of readers of each value of a module. The table has one slot per result of the
/// module's own ops (`ValueRank`: a subtraction when their IDs are dense, a search when they
/// are not), so its size is the size of the module whatever the IDs of its ops are, and the
/// cost of a pass does not depend on the rest of the design.
pub(super) struct Users {
    rank: ValueRank,
    counts: Vec<u32>,
}

impl Users {
    /// Counts the operands of `ops`, the ops of one module in ID order.
    pub(super) fn new(cx: &Cx<'_>, ops: &[craft_word::OpId]) -> Users {
        let rank = ValueRank::of_results(cx.ir, ops);
        let mut counts = vec![0u32; rank.len()];
        for o in ops {
            for a in cx.ir.op_args(*o) {
                if let Some(k) = rank.rank(a.raw()) {
                    counts[k as usize] += 1;
                }
            }
        }
        Users { rank, counts }
    }

    /// One reader less, saturating at zero.
    pub(super) fn dec(&mut self, v: u32) {
        if let Some(k) = self.rank.rank(v) {
            let c = &mut self.counts[k as usize];
            *c = c.saturating_sub(1);
        }
    }

    /// The readers of `v`; a value outside the module has none.
    pub(super) fn count(&self, v: u32) -> u32 {
        self.rank.rank(v).map_or(0, |k| self.counts[k as usize])
    }
}

/// Kills the ops of the module that nothing reads: the constants of unrolled loop variables, the
/// values that a later write replaced. Ports, instances, registers and latches stay. One pass
/// over the ops, and a worklist for the ops whose last reader went.
///
/// # Errors
/// The errors of the kill, which do not occur for ops that nothing reads.
pub(crate) fn remove_dead_ops(cx: &mut Cx<'_>) -> R<()> {
    let ops = cx.ir.ops_of(cx.m);
    let mut users = Users::new(cx, &ops);
    let unused = |cx: &Cx<'_>, users: &Users, o: craft_word::OpId| {
        pure_op(cx.ir.op_kind(o)) && cx.ir.op_results(o).all(|v| users.count(v) == 0)
    };
    let mut work: Vec<craft_word::OpId> = ops
        .iter()
        .copied()
        .filter(|o| unused(cx, &users, *o))
        .collect();
    let mut dead: Vec<craft_word::OpId> = Vec::new();
    // An op is found by its rank among the ops of the module.
    let op_rank = ValueRank::counted(
        ops.iter().map(|o| o.raw()).collect(),
        &cx.ir.probes().sparse,
    );
    let mut gone = vec![false; ops.len()];
    while let Some(o) = work.pop() {
        let Some(k) = op_rank.rank(o.raw()) else {
            continue;
        };
        if std::mem::replace(&mut gone[k as usize], true) {
            continue;
        }
        dead.push(o);
        for a in cx.ir.op_args(o) {
            users.dec(a.raw());
            let p = cx.ir.value_op(a);
            if users.count(a.raw()) == 0 && unused(cx, &users, p) {
                work.push(p);
            }
        }
    }
    if !dead.is_empty() {
        cx.ir.kill_ops(&dead)?;
    }
    Ok(())
}

/// The note for the initial values of registers that are ignored: one per module.
pub(crate) fn register_inits(cx: &mut Cx<'_>, regs: &BTreeSet<u32>) {
    let Some(first) = regs.iter().next() else {
        return;
    };
    let names: Vec<String> = regs.iter().map(|v| var_name(cx, *v)).collect();
    let list: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    let at = cx.md.vars.get(*first as usize).map(|v| v.span);
    let mut d = Diagnostic::new(
        RTL0215,
        format!(
            "the initial value of {} is ignored: a register without reset starts unknown in the netlist",
            list.join(", ")
        ),
    )
    .with_payload(serde_json::json!({ "variables": names }));
    if let Some(s) = at {
        d = d.at(super::location(cx.ex, &s));
    }
    cx.diags.push(d);
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod scaling;
