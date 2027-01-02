//! Statements to the Word IR by symbolic execution.
//!
//! [`Exec`] runs the statements of a procedure or of a continuous expression on a
//! [`State`] and makes the ops of the values that the variables take. It is
//! a machine with an explicit stack of tasks, so neither the nesting of statements nor the
//! nesting of subroutine calls reaches the call stack.
//!
//! - A statement that has expressions first runs the calls and assignments that are inside them
//!   in evaluation order (`Task::Fx`), then lowers the expression with those values and goes on
//!   (`Task::Sink`).
//! - `if` and `case` run each branch on a copy of the state and merge (see `state`). A constant
//!   condition, or a case item that is constant against a constant selector, takes its branch
//!   alone. `unique` and `unique0` merge with a `onehot_mux`. A plain or `priority` `case`
//!   whose items are constants with no x or z bit, compared against one selector, drops the
//!   labels that an earlier label already has and merges by the hit of each entry
//!   (`Merge::Exclusive`, `state::exclusive`); every other selection with a chain of `mux` in source
//!   order.
//! - A loop unrolls: its condition must be a constant (`RTL0210`) once the constants of the
//!   loop variables are propagated (`Cx::known`) unless a conjunct of it bounds the loop
//!   (`loop_bound`), when the rest is a guard like a `break` at the top of the iteration, and
//!   a procedure unrolls at most
//!   `frontend.unroll_limit` iterations (`RTL0209`). `break` and `continue` under a condition
//!   clear `State::live` for those paths, so the rest of the iteration is guarded by it.
//! - A call inlines the body of the subroutine on the same state: the arguments and the locals
//!   are variables of the subroutine, the paths that `return` end the body, and the output
//!   arguments are copied out at the end. A subroutine on the inline stack is `RTL0211`.

#![allow(
    clippy::many_single_char_names,
    reason = "bits a and b, a value v and a select c, as in the IR rules"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use craft_api::diag::Diagnostic;
use craft_word::{Bits, OpKind, OpSpec, ValueId};

mod mem;

use super::Cx;
use super::Reads;
use super::expr::expr;
use super::expr::support::{
    CaseKey, KConst, LoopBound, case_hit, case_key, case_range_hit, compound, const_cone,
    const_extract, const_of, const_value, covers_all, emit_op, expr_kids, expr_node, expr_span,
    extract_value, kval, loop_bound, packed_type, static_hit, static_range_hit, sx, truth_value,
    value_width, xz_const,
};
use super::expr::{BitSel, Extent, Level, static_window, unknown_cond};
use super::lvalue::{Target, assigned_constant, targets};
use super::name::Layouts;
use super::order::{Early, Order, Path, Picks};
use super::state::{
    Cond, Ctl, Seg, State, exclusive, implied, join_ports, meet_opt, merge2, onehot, write_map,
};
use crate::codes::{
    JUMP_OUTSIDE, RTL0209, RTL0210, RTL0211, RTL0223, RTL0234, RTL0236, RTL0237, RTL0238, RTL0239,
    RTL0252, WIDTH_RULE,
};
use crate::exchange::check::expr_ty;
use crate::exchange::model::{
    BinOp, CaseItem, CaseKind, Check, Expr, InsideItem, PortDir, Span, Stmt, Type, UnaryOp, VarKind,
};
use craft_word::affine::affine;

type R<T> = Result<T, Diagnostic>;

/// The most ops that one write with a computed index may make: the width of the variable times
/// the width of the select (proposed).
const MAX_DYNAMIC_OPS: u64 = 1 << 22;

/// The window of a write at a computed offset when everything about it is constant after all:
/// its offset `p` and the bits `[j0, j1)` of the value that are inside every value of `extents`.
/// `None` when the offset or an extent is not a constant.
fn const_window(
    cx: &Cx<'_>,
    offset: ValueId,
    width: u32,
    extents: &[Extent],
) -> Option<(i128, (i128, i128))> {
    let (ow, raw) = const_cone(cx, offset)?;
    let (mut j0, mut j1) = (0i128, i128::from(width));
    for e in extents {
        let (dw, raw) = const_cone(cx, e.d)?;
        let d = sx(raw, dw);
        // Bit `j` is inside the value when `0 <= d + j < len`.
        j0 = j0.max(-d);
        j1 = j1.min(i128::from(e.len) - d);
    }
    Some((sx(raw, ow), (j0, j1)))
}

/// An offset that a write at a computed offset can reach: `p = c * x + d` for the bits `bits`
/// of the value `x` below the affine form of the offset ([`affine`]).
struct Row {
    p: i128,
    x: ValueId,
    bits: u128,
}

/// The offsets in `[a, b]` that the signed offset `offset` can reach, by its affine form
/// `c * x + d`, ascending in `x`; `None` when the form does not narrow the `n_pos` offsets of
/// `[a, b]` (then every offset is a candidate, compared on `offset` itself).
fn reachable(cx: &Cx<'_>, offset: ValueId, (a, b): (i128, i128), n_pos: u32) -> Option<Vec<Row>> {
    let f = affine(cx.ir, offset, true);
    if f.c == 0 {
        return None;
    }
    let (xl, xh) = f.x_range(cx.ir)?;
    // `c * x + d` in `[a, b]`, with `x` in `[xl, xh]`.
    let ceil = |n: i128, m: i128| -> i128 { -((-n).div_euclid(m)) };
    let (lo, hi) = if f.c > 0 {
        (
            ceil(a.checked_sub(f.d)?, f.c),
            b.checked_sub(f.d)?.div_euclid(f.c),
        )
    } else {
        let m = f.c.checked_neg()?;
        (
            ceil(f.d.checked_sub(b)?, m),
            f.d.checked_sub(a)?.div_euclid(m),
        )
    };
    let (lo, hi) = (lo.max(xl), hi.min(xh));
    let count = if hi >= lo { hi - lo + 1 } else { 0 };
    if count >= i128::from(n_pos) {
        return None;
    }
    let mut out = Vec::with_capacity(usize::try_from(count).ok()?);
    for xv in lo..=hi {
        out.push(Row {
            p: f.c * xv + f.d,
            x: f.x,
            bits: f.x_bits(cx.ir, xv),
        });
    }
    Some(out)
}

/// Where the offset is each of the `n_pos` candidates from `first_p` up: for the `rows` that
/// [`reachable`] found, a compare of the value below the affine form of the offset, and no
/// compare for the others, which it cannot reach; without rows, a compare of the offset (of
/// `ow` bits) with every candidate.
fn candidates(
    cx: &mut Cx<'_>,
    (offset, ow): (ValueId, u32),
    rows: Option<&[Row]>,
    (first_p, n_pos): (i128, u32),
    span: &Span,
) -> R<Vec<Option<ValueId>>> {
    let mut eq: Vec<Option<ValueId>> = vec![None; n_pos as usize];
    let icmp = |cx: &mut Cx<'_>, a: ValueId, b: ValueId| {
        emit_op(
            cx,
            OpSpec::Icmp {
                pred: craft_word::Pred::Eq,
                a,
                b,
            },
            span,
        )
    };
    if let Some(rows) = rows {
        for r in rows {
            let xw = value_width(cx, r.x);
            let c = const_value(cx, xw, r.bits, span)?;
            let hit = icmp(cx, r.x, c)?;
            let k = usize::try_from(r.p - first_p).unwrap_or(usize::MAX);
            if let Some(e) = eq.get_mut(k) {
                *e = Some(hit);
            }
        }
    } else {
        for (k, e) in eq.iter_mut().enumerate() {
            let p = first_p + i128::try_from(k).unwrap_or(0);
            let c = const_value(cx, ow, p.cast_unsigned(), span)?;
            *e = Some(icmp(cx, offset, c)?);
        }
    }
    Ok(eq)
}

/// For each bit `j` of a window of `width` bits, the paths where it is inside every value of
/// `extents`: `0 <= d + j < len` (IEEE 1800-2023 11.5.1). Empty when there is no extent. An
/// extent with a constant `d` gives a constant; for a computed one the compares are signed, in
/// the width of `d`, which holds `d` and the constants `-j` and `len - j` (their magnitude is
/// below `2^25`, and `d` has at least 58 bits).
fn window_inside(cx: &mut Cx<'_>, extents: &[Extent], width: u32, span: &Span) -> R<Vec<Cond>> {
    if extents.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(width as usize);
    for j in 0..width {
        let mut ok = Cond::Always;
        for e in extents {
            let (lo, hi) = (-i128::from(j), i128::from(e.len) - i128::from(j));
            let here = if let Some((dw, raw)) = const_cone(cx, e.d) {
                let d = sx(raw, dw);
                if lo <= d && d < hi {
                    Cond::Always
                } else {
                    Cond::Never
                }
            } else {
                let dw = value_width(cx, e.d);
                let (kl, kh) = (
                    const_value(cx, dw, lo.cast_unsigned(), span)?,
                    const_value(cx, dw, hi.cast_unsigned(), span)?,
                );
                let ge = emit_op(
                    cx,
                    OpSpec::Icmp {
                        pred: craft_word::Pred::Sge,
                        a: e.d,
                        b: kl,
                    },
                    span,
                )?;
                let lt = emit_op(
                    cx,
                    OpSpec::Icmp {
                        pred: craft_word::Pred::Slt,
                        a: e.d,
                        b: kh,
                    },
                    span,
                )?;
                Cond::Val(ge).and(Cond::Val(lt), cx, span)?
            };
            ok = ok.and(here, cx, span)?;
        }
        out.push(ok);
    }
    Ok(out)
}

/// A read of bits of a local variable that were not assigned.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Undef {
    /// The variable.
    pub var: u32,
    /// The lowest bit read.
    pub lo: u32,
    /// One past the highest bit read.
    pub hi: u32,
    /// Where it was read.
    pub span: Span,
}

/// What a run leaves.
pub(crate) struct Done {
    /// The final state, with the nonblocking assignments applied.
    pub st: State,
    /// The variables of the module that were read from outside the procedure.
    pub ext_reads: BTreeSet<u32>,
    /// The reads of local variables that were not assigned.
    pub undef: Vec<Undef>,
    /// The variables that were read before they were assigned, when [`Exec::order`] was set.
    pub early: Vec<Early>,
    /// The writes outside their variable, which do nothing: variable and place.
    pub outside_writes: Vec<(u32, Span)>,
    /// The writes of which only some bits were inside the variable: variable and place.
    pub partial_writes: Vec<(u32, Span, bool)>,
    /// The loop iterations that were unrolled.
    pub iters: u64,
    /// The subroutine calls that were inlined.
    pub calls: u64,
}

/// What consumes the value of the expressions of a statement, after their effects ran.
#[derive(Clone, Copy, Debug)]
enum Sink {
    /// Nothing: the expression is a statement.
    Discard,
    /// The initial value of a local variable, statement `s`.
    Local(u32),
    /// The condition of `if` statement `s`.
    If(u32),
    /// The conditions of the `unique` or `unique0` `if` chain that starts at `s`.
    UniqueIf(u32),
    /// The selector and the items of `case` statement `s`.
    Case(u32),
    /// The condition of the loop that is on top of the loop stack.
    LoopCond,
    /// The condition at the end of a `do while` iteration.
    DoCond,
    /// The count of `repeat` statement `s`.
    Repeat(u32),
    /// The value of `return` statement `s`.
    Return(u32),
    /// The value of the whole expression is the result of the run.
    Value,
}

#[derive(Clone, Debug)]
enum Task {
    Stmt(u32),
    Fx(u32),
    Sink(Sink, Vec<u32>),
    CallExit,
    SelNext,
    SelDone,
    SelMerge,
    LoopTop,
    LoopIterEnd,
    LoopExit,
}

/// The keys of the labels of a plain or `priority` `case` whose labels are all constants with no
/// x or z bit (one list per item, see [`case_key`]), so that two labels with different keys
/// never match together; `None` for any other selection (`unique` and `unique0` keep their
/// one-hot merge and every label).
fn disjoint_keys(
    cx: &Cx<'_>,
    (kind, check): (CaseKind, Check),
    sel: u32,
    items: &[CaseItem],
) -> R<Option<Vec<Vec<CaseKey>>>> {
    if kind != CaseKind::Case
        || matches!(check, Check::Unique | Check::Unique0)
        || items.iter().any(|it| !it.ranges.is_empty())
    {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let mut keys = Vec::with_capacity(it.matches.len());
        for m in &it.matches {
            match case_key(cx, sel, *m)? {
                Some(k) => keys.push(k),
                None => return Ok(None),
            }
        }
        out.push(keys);
    }
    Ok(Some(out))
}

/// One selection that runs: its entries with their match conditions and bodies.
struct SelFrame {
    base: State,
    /// The paths of the procedure where no earlier entry hit (the path condition of `base` at the
    /// start), for the path condition of the next entry of a chain.
    rest: Cond,
    /// The match condition and the body of each entry. A body of `None` leaves the state as
    /// it was.
    entries: Vec<(Cond, Option<u32>)>,
    results: Vec<State>,
    next: usize,
    merge: Merge,
    /// The selection and the paths that reach it, for [`Order`].
    at: Option<(u32, Path)>,
    span: Span,
}

/// How a selection merges the states of its entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Merge {
    /// A priority chain of `mux` in entry order, the last entry being the else.
    Chain,
    /// The entries whose labels are distinct constants, so that at most one matches: each
    /// variable takes the value of the entry that matches, the last entry being the else (no
    /// other matches). Each variable is one `onehot_mux` of the hits; the passes choose its form.
    Exclusive,
    /// A `onehot_mux` over the matches.
    OneHot,
}

#[derive(Clone, Debug)]
enum LoopKind {
    For,
    While,
    DoWhile,
    Repeat(u64),
    Foreach {
        dims: Vec<(i32, i32)>,
        vars: Vec<Option<u32>>,
        total: u64,
        k: u64,
    },
}

struct LoopCtx {
    stmt: u32,
    kind: LoopKind,
    saved_brk: Cond,
    saved_ret: Cond,
    saved_brk_ctl: Option<Ctl>,
    saved_cont_ctl: Option<Ctl>,
    /// The paths that were live when the loop began: after it, those that did not return.
    live_entry: Cond,
    /// The paths that were live when the current iteration began.
    iter_live: Cond,
    /// The call depth of the loop: a `break` must find a loop of its own subroutine.
    depth: usize,
}

struct CallFrame {
    node: u32,
    sub: u32,
    live: Cond,
    brk: Cond,
    /// The `State::ret` of the caller.
    ret_live: Cond,
    brk_ctl: Option<Ctl>,
    cont_ctl: Option<Ctl>,
    ret: Option<u32>,
    /// The output and inout arguments: the variable of the subroutine and the expression of
    /// the caller that receives it.
    outs: Vec<(u32, u32)>,
    span: Span,
}

/// How an expression reads the variables: the state first, then the world outside.
struct Env<'a> {
    /// A variable that counts as assigned on every path where it has a segment: the result of
    /// a function whose paths all returned.
    assumed: Option<u32>,
    ext: &'a mut dyn Reads,
    st: &'a State,
    fx: &'a BTreeMap<u32, ValueId>,
    ext_reads: &'a mut BTreeSet<u32>,
    undef: &'a mut Vec<Undef>,
    local_x: bool,
    /// Reads of the variables of `Cx::known` are their constants.
    subst: bool,
    /// What the reads are reported to, and whether they are in the statement of the procedure
    /// itself, not in a subroutine.
    order: Option<&'a mut Order>,
    named: bool,
    /// The bits that the selects above the next read can use of it.
    picks: Option<Picks>,
}

fn var_at<'m>(cx: &Cx<'m>, var: u32) -> R<&'m crate::exchange::model::Var> {
    cx.md
        .vars
        .get(var as usize)
        .ok_or_else(|| Diagnostic::new(RTL0252, format!("variable {var} is not in the module")))
}

fn four_state(cx: &Cx<'_>, var: u32) -> bool {
    var_at(cx, var)
        .ok()
        .and_then(|v| cx.ex.types.get(v.ty as usize))
        .is_some_and(|t| {
            matches!(
                t,
                Type::Bits {
                    four_state: true,
                    ..
                }
            )
        })
}

impl Env<'_> {
    /// The value of bits `[a, b)` of `var` that the state holds only where `assigned` is true: a
    /// local variable reads its default, any other variable reads outside the procedure. `used`
    /// has the ranges of `var` that the read needs, `None` for all bits.
    fn outside(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        (a, b): (u32, u32),
        assigned: Cond,
        used: Option<&[(u32, u32)]>,
        span: &Span,
    ) -> R<ValueId> {
        if var_at(cx, var)?.kind == VarKind::Local {
            self.undef.push(Undef {
                var,
                lo: a,
                hi: b,
                span: *span,
            });
            if four_state(cx, var) {
                self.local_x = true;
                emit_op(cx, OpSpec::Undef { width: b - a }, span)
            } else {
                const_value(cx, b - a, 0, span)
            }
        } else {
            self.ext_reads.insert(var);
            if let Some(o) = self.order.as_mut().filter(|o| o.tracks(var)) {
                let paths = (self.st.live, assigned);
                match used {
                    None => o.read(cx, var, (a, b), paths, self.named, span),
                    Some(ranges) => {
                        let from = ranges.partition_point(|r| r.1 <= a);
                        for r in ranges[from..].iter().take_while(|r| r.0 < b) {
                            let bits = (r.0.max(a), r.1.min(b));
                            o.read(cx, var, bits, paths, self.named, span);
                        }
                    }
                }
            }
            self.ext.read(cx, var, a, b - a, span)
        }
    }
}

impl Reads for Env<'_> {
    fn read(&mut self, cx: &mut Cx<'_>, var: u32, lo: u32, width: u32, span: &Span) -> R<ValueId> {
        let picks = self.picks.take();
        if self.subst
            && lo == 0
            && let Some(k) = cx.known.get(&var).copied()
            && k.width == width
        {
            return const_value(cx, k.width, k.bits, span);
        }
        let hi = lo + width;
        let st = self.st;
        let used = picks
            .filter(|_| self.order.as_ref().is_some_and(|o| o.tracks(var)))
            .and_then(|p| p.ranges(lo));
        let used = used.as_deref();
        let segs: Vec<Seg> = st.cur.overlap(var, lo, hi);
        let mut parts: Vec<ValueId> = Vec::new();
        let mut pos = lo;
        // `overlap` gives the segments that have bits in the range, ascending.
        for s in &segs {
            let (a, b) = (s.lo.max(lo), s.hi.min(hi));
            if pos < a {
                parts.push(self.outside(cx, var, (pos, a), Cond::Never, used, span)?);
            }
            let v = extract_value(cx, s.value, a - s.lo, b - a, span)?;
            // Bits that were assigned under the paths that are live now, or under paths that
            // contain them, are assigned.
            let asg = match s.asg {
                Cond::Val(c) if self.assumed == Some(var) || implied(cx, c, st.live) => {
                    Cond::Always
                }
                other => other,
            };
            parts.push(match asg {
                Cond::Always => v,
                Cond::Never => self.outside(cx, var, (a, b), asg, used, span)?,
                Cond::Val(c) => {
                    let o = self.outside(cx, var, (a, b), asg, used, span)?;
                    emit_op(cx, OpSpec::Mux { sel: c, t: v, f: o }, span)?
                }
            });
            pos = b;
        }
        if pos < hi {
            parts.push(self.outside(cx, var, (pos, hi), Cond::Never, used, span)?);
        }
        parts.reverse();
        match parts.as_slice() {
            [one] => Ok(*one),
            _ => emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                },
                span,
            ),
        }
    }

    fn unknown(&mut self) -> bool {
        let x = std::mem::take(&mut self.local_x);
        self.ext.unknown() | x
    }

    fn effect(&mut self, node: u32) -> Option<ValueId> {
        self.fx.get(&node).copied()
    }

    fn wants_picks(&self) -> bool {
        self.order.is_some() && self.picks.is_none()
    }

    fn picks(&mut self, picks: Picks) {
        self.picks = Some(picks);
    }
}

/// The statement `i` of the module of `cx`.
fn stmt_at<'m>(cx: &Cx<'m>, i: u32) -> R<&'m Stmt> {
    cx.md
        .stmts
        .get(i as usize)
        .ok_or_else(|| Diagnostic::new(RTL0252, format!("statement {i} is not in the module")))
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Empty { span }
        | Stmt::Block { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Local { span, .. }
        | Stmt::If { span, .. }
        | Stmt::Case { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Repeat { span, .. }
        | Stmt::While { span, .. }
        | Stmt::DoWhile { span, .. }
        | Stmt::Foreach { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Return { span, .. }
        | Stmt::Unsupported { span, .. } => *span,
    }
}

fn error(
    cx: &Cx<'_>,
    code: craft_api::diag::Code,
    span: &Span,
    msg: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(code, msg).at(super::location(cx.ex, span))
}

/// The calls and assignments inside expression `root`, in evaluation order: operands before the
/// node that holds them, and the root last.
///
/// A call or assignment runs before the expression, so it must not be in an operand that may
/// not run (an arm of `?:`, the right side of `&&`, `||` and `->`) unless it is a call of a
/// function that has no side effect.
///
/// # Errors
/// `RTL0239` for a side effect in an operand that may not run, and a diagnostic when the exchange
/// is malformed.
pub(crate) fn effects(cx: &Cx<'_>, root: u32) -> R<Vec<u32>> {
    enum Step {
        Enter(u32, bool),
        Exit(u32, bool),
    }
    let mut out = Vec::new();
    let mut steps = vec![Step::Enter(root, false)];
    while let Some(s) = steps.pop() {
        match s {
            Step::Enter(i, cond) => {
                let e = expr_node(cx, i)?;
                steps.push(Step::Exit(i, cond));
                let kids = expr_kids(cx, e);
                // The operands that may not run.
                let from = match e {
                    Expr::Cond { .. }
                    | Expr::Binary {
                        op: BinOp::Land | BinOp::Lor | BinOp::Limp,
                        ..
                    } => 1,
                    _ => kids.len(),
                };
                steps.extend(
                    kids.into_iter()
                        .enumerate()
                        .rev()
                        .map(|(k, c)| Step::Enter(c, cond || k >= from)),
                );
            }
            Step::Exit(i, cond) => {
                let e = expr_node(cx, i)?;
                match e {
                    Expr::Assign { span, .. } => {
                        if cond {
                            return Err(error(
                                cx,
                                RTL0239,
                                span,
                                "an assignment is an operand that may not run",
                            ));
                        }
                        out.push(i);
                    }
                    Expr::Call { sub, span, .. } => {
                        if cond && super::proc::has_side_effects(cx, *sub)? {
                            let name = cx
                                .md
                                .subs
                                .get(*sub as usize)
                                .map_or("a subroutine", |s| s.name.as_str());
                            return Err(error(
                                cx,
                                RTL0239,
                                span,
                                format!(
                                    "the call of `{name}` writes a variable that is not its own, and it is an operand that may not run"
                                ),
                            ));
                        }
                        out.push(i);
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

/// The variables that expression `root` reads.
fn refs(cx: &Cx<'_>, root: u32) -> R<Vec<u32>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let e = expr_node(cx, i)?;
        if let Expr::Ref { var, .. } = e {
            out.push(*var);
        }
        stack.extend(expr_kids(cx, e));
    }
    Ok(out)
}

/// Runs statements.
pub(crate) struct Exec<'e> {
    ext: &'e mut dyn Reads,
    layouts: &'e Layouts,
    st: State,
    fx: BTreeMap<u32, ValueId>,
    tasks: Vec<Task>,
    sels: Vec<SelFrame>,
    frames: Vec<CallFrame>,
    loops: Vec<LoopCtx>,
    cache: BTreeMap<u32, Rc<Vec<u32>>>,
    ext_reads: BTreeSet<u32>,
    undef: Vec<Undef>,
    /// The writes that fell outside their variable and did nothing.
    outside_writes: Vec<(u32, Span)>,
    /// The writes of which only some bits were inside their variable.
    partial_writes: Vec<(u32, Span, bool)>,
    iters: u64,
    calls: u64,
    limit: u64,
    /// The run is a continuous context: it may write local variables only.
    value_mode: bool,
    /// Whether the procedure is clocked: bits that it does not write hold their value.
    pub(crate) clocked: bool,
    /// Finds the reads before an assignment; set for a combinational procedure.
    pub(crate) order: Option<Order>,
    out: Option<ValueId>,
}

impl<'e> Exec<'e> {
    /// A machine that reads variables outside the procedure through `ext`. `limit` is
    /// `frontend.unroll_limit`.
    pub(crate) fn new(
        ext: &'e mut dyn Reads,
        layouts: &'e Layouts,
        limit: u64,
        value_mode: bool,
    ) -> Exec<'e> {
        Exec {
            ext,
            layouts,
            st: State::new(),
            fx: BTreeMap::new(),
            tasks: Vec::new(),
            sels: Vec::new(),
            frames: Vec::new(),
            loops: Vec::new(),
            cache: BTreeMap::new(),
            ext_reads: BTreeSet::new(),
            undef: Vec::new(),
            outside_writes: Vec::new(),
            partial_writes: Vec::new(),
            iters: 0,
            calls: 0,
            limit,
            value_mode,
            clocked: false,
            order: None,
            out: None,
        }
    }

    /// Runs statement `body` and applies the nonblocking assignments.
    ///
    /// # Errors
    /// The first error of the statements.
    pub(crate) fn run(&mut self, cx: &mut Cx<'_>, body: u32) -> R<()> {
        self.run_merged(cx, body, &[])
    }

    /// Runs statement `body` and then each of `merged`, the bodies of other procedures at the same
    /// clock edge, and applies the nonblocking assignments of all of them after the last one: no
    /// body reads what another one writes with them.
    ///
    /// # Errors
    /// The first error of the statements.
    pub(crate) fn run_merged(&mut self, cx: &mut Cx<'_>, body: u32, merged: &[u32]) -> R<()> {
        for &b in std::iter::once(&body).chain(merged) {
            self.tasks.push(Task::Stmt(b));
            self.drain(cx)?;
        }
        self.apply_nba(cx)
    }

    /// What the run left.
    pub(crate) fn finish(self) -> Done {
        Done {
            st: self.st,
            ext_reads: self.ext_reads,
            undef: self.undef,
            early: self.order.map_or_else(Vec::new, Order::finish),
            outside_writes: self.outside_writes,
            partial_writes: self.partial_writes,
            iters: self.iters,
            calls: self.calls,
        }
    }

    fn drain(&mut self, cx: &mut Cx<'_>) -> R<()> {
        while let Some(t) = self.tasks.pop() {
            self.step(cx, t)?;
        }
        Ok(())
    }

    fn apply_nba(&mut self, cx: &mut Cx<'_>) -> R<()> {
        let nba = std::mem::take(&mut self.st.nba);
        for (var, s) in nba.iter() {
            let span = cx.md.span;
            write_map(
                cx,
                &mut self.st.cur,
                var,
                (s.lo, s.hi),
                s.value,
                s.asg,
                &span,
            )?;
        }
        Ok(())
    }

    fn var_width(&self, cx: &Cx<'_>, var: u32) -> R<u32> {
        let v = var_at(cx, var)?;
        self.layouts.width_of(cx.ex, v.ty, &v.name, &v.span)
    }

    // ----- expressions -----

    /// Schedules the effects of `roots`, then `sink`.
    fn eval(&mut self, cx: &Cx<'_>, roots: Vec<u32>, sink: Sink) -> R<()> {
        let mut fxs: Vec<u32> = Vec::new();
        for r in &roots {
            let list = if let Some(l) = self.cache.get(r) {
                Rc::clone(l)
            } else {
                let l = Rc::new(effects(cx, *r)?);
                self.cache.insert(*r, Rc::clone(&l));
                l
            };
            fxs.extend(list.iter().copied());
        }
        self.tasks.push(Task::Sink(sink, roots));
        self.tasks.extend(fxs.into_iter().rev().map(Task::Fx));
        Ok(())
    }

    /// The variables of `roots` that are known constants on the live paths, for the next
    /// lowering.
    fn set_known(&self, cx: &mut Cx<'_>, roots: &[u32]) -> R<()> {
        cx.known.clear();
        cx.known_expr.clear();
        if self.st.ctl.is_empty() {
            return Ok(());
        }
        for r in roots {
            for var in refs(cx, *r)? {
                if let Some(k) = self.st.ctl.get(var) {
                    cx.known.insert(var, *k);
                }
            }
        }
        Ok(())
    }

    /// The selects of `roots` that read bits of a variable and are known constants on the live
    /// paths, for [`kval`]: a field of a struct that was passed to a subroutine as a constant
    /// is one, though the struct is wider than a known variable may be. Only bits that every
    /// path assigned count.
    fn set_known_fields(&self, cx: &mut Cx<'_>, roots: &[u32]) -> R<()> {
        let mut stack: Vec<u32> = roots.to_vec();
        while let Some(i) = stack.pop() {
            let e = expr_node(cx, i)?;
            if let Some((var, lo, width, signed)) = static_window(cx, i)? {
                let segs = self.st.cur.overlap(var, lo, lo + width);
                if let [sg] = segs.as_slice()
                    && sg.lo <= lo
                    && sg.hi >= lo + width
                    && sg.asg == Cond::Always
                    && let Some(bits) = const_extract(cx, sg.value, lo - sg.lo, width)
                {
                    cx.known_expr.insert(
                        i,
                        KConst {
                            width,
                            signed,
                            bits,
                        },
                    );
                }
                continue;
            }
            stack.extend(expr_kids(cx, e));
        }
        Ok(())
    }

    fn env(&mut self) -> Env<'_> {
        Env {
            assumed: None,
            ext: &mut *self.ext,
            st: &self.st,
            fx: &self.fx,
            ext_reads: &mut self.ext_reads,
            undef: &mut self.undef,
            local_x: false,
            subst: false,
            order: self.order.as_mut(),
            named: self.frames.is_empty(),
            picks: None,
        }
    }

    /// Lowers expression `e` with the values of the effects that ran.
    fn lower_expr(&mut self, cx: &mut Cx<'_>, e: u32) -> R<ValueId> {
        self.set_known(cx, &[e])?;
        let r = {
            let mut env = self.env();
            expr(cx, &mut env, e)
        };
        cx.known.clear();
        r
    }

    /// The value of `e`, as a constant op when the expression is constant.
    fn lower_value(&mut self, cx: &mut Cx<'_>, e: u32) -> R<ValueId> {
        self.set_known(cx, &[e])?;
        let k = kval(cx, e);
        cx.known.clear();
        if let Some(k) = k? {
            let span = expr_span(expr_node(cx, e)?);
            return const_value(cx, k.width, k.bits, &span);
        }
        self.lower_expr(cx, e)
    }

    /// The truth of expression `e` as a condition.
    fn cond_of(&mut self, cx: &mut Cx<'_>, e: u32) -> R<Cond> {
        // A constant condition with an x or z bit takes the `else` branch unless a known bit
        // is 1 (IEEE 1800-2023 12.4), not a mux on a don't-care; the worker warns (`RTL0422`).
        if let Some(t) = unknown_cond(cx, e)? {
            return Ok(if t { Cond::Always } else { Cond::Never });
        }
        // A condition that mixes an x or z constant with signals is read three-valued: the
        // branch is taken only when the condition is a known 1.
        if let Some(t) = self.known_true(cx, e)? {
            return Ok(t);
        }
        self.set_known(cx, &[e])?;
        let k = kval(cx, e);
        cx.known.clear();
        if let Some(k) = k? {
            return Ok(if k.bits != 0 {
                Cond::Always
            } else {
                Cond::Never
            });
        }
        let span = expr_span(expr_node(cx, e)?);
        let v = self.lower_expr(cx, e)?;
        let t = truth_value(cx, v, &span)?;
        Ok(Cond::of(cx, t))
    }

    /// The paths where condition `root` is a known 1 when a constant with an x or z bit reaches
    /// it through `&&`, `||`, `!` or `==` and `!=` against a signal (IEEE 1800-2023 11.4.7,
    /// 11.4.5, 12.4): only the bits of that constant are unknown, the signals are not. `None`
    /// when no such constant is there, or when it reaches the condition through any other
    /// operator (or `==` against a value of another width): the whole condition is then
    /// lowered once as it is, and the unknown bits are don't-cares.
    ///
    /// The cost is linear in the condition: one walk, which lowers each operand that no x or z
    /// constant reaches once and gives up at the first operator that is not handled (the ops it
    /// built are dead and are dropped), after which the whole condition is lowered once.
    #[allow(clippy::too_many_lines, reason = "one walk on an explicit stack")]
    fn known_true(&mut self, cx: &mut Cx<'_>, root: u32) -> R<Option<Cond>> {
        /// What a sub-condition is.
        enum Rail {
            /// No x or z constant reaches it: it is lowered as it is.
            Clean,
            /// The paths where it is a known 1 and where it is a known 0.
            Rails(Cond, Cond),
        }
        enum Step {
            Enter(u32),
            Exit(u32, usize),
        }
        let short = || Diagnostic::new(RTL0252, "the operand stack of a condition ran short");
        let mut steps = vec![Step::Enter(root)];
        let mut out: Vec<Rail> = Vec::new();
        while let Some(step) = steps.pop() {
            match step {
                Step::Enter(i) => {
                    if let Some(c) = xz_const(cx, i)? {
                        out.push(if c.known_one {
                            Rail::Rails(Cond::Always, Cond::Never)
                        } else {
                            Rail::Rails(Cond::Never, Cond::Never)
                        });
                        continue;
                    }
                    let n = expr_node(cx, i)?;
                    match n {
                        Expr::Binary {
                            op: BinOp::Land | BinOp::Lor,
                            a,
                            b,
                            ..
                        } => {
                            steps.push(Step::Exit(i, 2));
                            steps.push(Step::Enter(*b));
                            steps.push(Step::Enter(*a));
                        }
                        Expr::Unary {
                            op: UnaryOp::Lnot,
                            a,
                            ..
                        } => {
                            steps.push(Step::Exit(i, 1));
                            steps.push(Step::Enter(*a));
                        }
                        Expr::Binary {
                            op: BinOp::Eq | BinOp::Ne,
                            a,
                            b,
                            ..
                        } if xz_const(cx, *a)?.is_some() != xz_const(cx, *b)?.is_some() => {
                            let other = if xz_const(cx, *a)?.is_some() { *b } else { *a };
                            steps.push(Step::Exit(i, 1));
                            steps.push(Step::Enter(other));
                        }
                        // The right side holds wildcards, and `===` compares x and z bits.
                        Expr::Binary {
                            op: BinOp::Weq | BinOp::Wne | BinOp::Ceq | BinOp::Cne,
                            ..
                        }
                        | Expr::Inside { .. } => out.push(Rail::Clean),
                        other => {
                            let kids = expr_kids(cx, other);
                            steps.push(Step::Exit(i, kids.len()));
                            for k in kids.iter().rev() {
                                steps.push(Step::Enter(*k));
                            }
                        }
                    }
                }
                Step::Exit(i, count) => {
                    let at = out.len().checked_sub(count).ok_or_else(short)?;
                    let kids: Vec<Rail> = out.drain(at..).collect();
                    let n = expr_node(cx, i)?;
                    let span = expr_span(n);
                    let any_rails = kids.iter().any(|k| matches!(k, Rail::Rails(..)));
                    let all_clean = kids.iter().all(|k| matches!(k, Rail::Clean));
                    match n {
                        Expr::Binary {
                            op: op @ (BinOp::Land | BinOp::Lor),
                            a,
                            b,
                            ..
                        } if any_rails => {
                            let Ok([ra, rb]) = <[Rail; 2]>::try_from(kids) else {
                                return Err(short());
                            };
                            let rail = |this: &mut Self,
                                        cx: &mut Cx<'_>,
                                        k: Rail,
                                        child: u32|
                             -> R<(Cond, Cond)> {
                                Ok(match k {
                                    Rail::Rails(t, f) => (t, f),
                                    // No x or z constant reaches it: its truth, lowered once.
                                    Rail::Clean => {
                                        let sp = expr_span(expr_node(cx, child)?);
                                        let v = this.lower_expr(cx, child)?;
                                        let t = truth_value(cx, v, &sp)?;
                                        let t = Cond::of(cx, t);
                                        (t, t.not(cx, &sp)?)
                                    }
                                })
                            };
                            let (ta, fa) = rail(self, cx, ra, *a)?;
                            let (tb, fb) = rail(self, cx, rb, *b)?;
                            out.push(if *op == BinOp::Land {
                                Rail::Rails(ta.and(tb, cx, &span)?, fa.or(fb, cx, &span)?)
                            } else {
                                Rail::Rails(ta.or(tb, cx, &span)?, fa.and(fb, cx, &span)?)
                            });
                        }
                        Expr::Unary {
                            op: UnaryOp::Lnot, ..
                        } if any_rails => {
                            let Ok([Rail::Rails(t, f)]) = <[Rail; 1]>::try_from(kids) else {
                                return Err(short());
                            };
                            out.push(Rail::Rails(f, t));
                        }
                        Expr::Binary {
                            op: op @ (BinOp::Eq | BinOp::Ne),
                            a,
                            b,
                            ..
                        } if !any_rails && all_clean => {
                            if let Some((t, f)) =
                                self.eq_rails(cx, *op == BinOp::Eq, (*a, *b), &span)?
                            {
                                out.push(Rail::Rails(t, f));
                            } else {
                                return Ok(None);
                            }
                        }
                        // A constant with an x or z bit reaches this node through an operator
                        // that is not handled.
                        _ if !all_clean => return Ok(None),
                        _ => out.push(Rail::Clean),
                    }
                }
            }
        }
        Ok(match out.pop() {
            Some(Rail::Rails(t, _)) => Some(t),
            _ => None,
        })
    }

    /// `a == b` (`eq`) or `a != b` as the paths where it is a known 1 and a known 0, when one
    /// operand is a constant with x or z bits and the other has the same width: it is known
    /// to differ when a known bit differs, and is x otherwise.
    fn eq_rails(
        &mut self,
        cx: &mut Cx<'_>,
        eq: bool,
        (a, b): (u32, u32),
        span: &Span,
    ) -> R<Option<(Cond, Cond)>> {
        let (c, other) = match (xz_const(cx, a)?, xz_const(cx, b)?) {
            (Some(c), None) => (c, b),
            (None, Some(c)) => (c, a),
            _ => return Ok(None),
        };
        let v = self.lower_expr(cx, other)?;
        if value_width(cx, v) != c.width {
            return Ok(None);
        }
        let value = Bits::from_words(c.width, &c.value)?;
        let known = Bits::from_words(c.width, &c.known)?;
        let cv = emit_op(cx, OpSpec::Const(&value), span)?;
        let ck = emit_op(cx, OpSpec::Const(&known), span)?;
        let diff = emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Xor,
                args: &[v, cv],
            },
            span,
        )?;
        let masked = emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[diff, ck],
            },
            span,
        )?;
        let t = truth_value(cx, masked, span)?;
        let mismatch = Cond::of(cx, t);
        Ok(Some(if eq {
            (Cond::Never, mismatch)
        } else {
            (mismatch, Cond::Never)
        }))
    }

    /// The bits of variable `var`, as the state and the world outside give them.
    fn read_var(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        span: &Span,
    ) -> R<ValueId> {
        let mut env = self.env();
        env.read(cx, var, lo, width, span)
    }

    // ----- writes -----

    /// Removes a variable from the state, as the entry of a scope does.
    fn forget(&mut self, var: u32) {
        self.st.cur.remove_var(var);
        self.st.nba.remove_var(var);
        self.st.ctl.remove(var);
    }

    /// Writes `value` to bits `[lo, hi)` of `var` on the paths where `guard` holds, and
    /// updates what is known: a variable that is written whole with a constant is a known
    /// constant on the live paths, any other write makes it unknown. A nonblocking write
    /// changes no value that a read sees.
    #[allow(clippy::too_many_arguments, reason = "a write has these parts")]
    fn write(
        &mut self,
        cx: &mut Cx<'_>,
        nonblocking: bool,
        var: u32,
        range: (u32, u32),
        value: ValueId,
        guard: Cond,
        span: &Span,
    ) -> R<()> {
        let map = if nonblocking {
            &mut self.st.nba
        } else {
            &mut self.st.cur
        };
        write_map(cx, map, var, range, value, guard, span)?;
        self.note_write(cx, var, range, guard, nonblocking, span);
        if !nonblocking {
            let whole = range == (0, self.var_width(cx, var)?);
            match const_of(cx, value) {
                Some((width, bits)) if whole => {
                    self.st.ctl.insert(var, super::KnownVal { width, bits });
                }
                _ => {
                    self.st.ctl.remove(var);
                }
            }
        }
        Ok(())
    }

    /// Tells [`Order`] of an assignment of bits `bits` of `var` on the paths of `guard`.
    fn note_write(
        &mut self,
        cx: &Cx<'_>,
        var: u32,
        bits: (u32, u32),
        guard: Cond,
        nonblocking: bool,
        span: &Span,
    ) {
        if let Some(o) = &mut self.order {
            o.assign(cx, var, bits, guard, nonblocking, span);
        }
    }

    fn check_writable(&self, cx: &Cx<'_>, var: u32, span: &Span) -> R<()> {
        let v = var_at(cx, var)?;
        if self.value_mode && v.kind != VarKind::Local {
            let what = self
                .frames
                .last()
                .and_then(|f| cx.md.subs.get(f.sub as usize))
                .map_or("a subroutine", |s| s.name.as_str());
            return Err(error(
                cx,
                RTL0234,
                span,
                format!(
                    "`{what}` writes `{}`, which is not its own variable, and it is called from a continuous context",
                    v.name
                ),
            ));
        }
        Ok(())
    }

    /// Writes `value` to the targets of the left side `lhs`, most significant part first.
    fn store(
        &mut self,
        cx: &mut Cx<'_>,
        lhs: u32,
        value: ValueId,
        nonblocking: bool,
        span: &Span,
    ) -> R<()> {
        self.set_known(cx, &[lhs])?;
        let parts = {
            let mut env = self.env();
            targets(cx, &mut env, lhs)
        };
        cx.known.clear();
        let parts = parts?;
        let total: u32 = parts.iter().map(|p| p.1).sum();
        let have = value_width(cx, value);
        if have != total {
            return Err(error(
                cx,
                WIDTH_RULE,
                span,
                format!("the assignment gives {have} bits to a target of {total} bits"),
            ));
        }
        let mut pos = total;
        for (t, w) in parts {
            pos -= w;
            let part = extract_value(cx, value, pos, w, span)?;
            self.write_target(cx, t, part, nonblocking, span)?;
        }
        Ok(())
    }

    fn write_target(
        &mut self,
        cx: &mut Cx<'_>,
        t: Target,
        part: ValueId,
        nonblocking: bool,
        span: &Span,
    ) -> R<()> {
        let guard = self.st.live;
        let named = t.var();
        if self.clocked && cx.mems.has(named) && !matches!(t, Target::Outside { .. }) {
            return self.write_memory(cx, t, part, nonblocking, span);
        }
        match t {
            Target::Outside { var } => {
                self.check_writable(cx, var, span)?;
                self.outside_writes.push((var, *span));
                Ok(())
            }
            Target::Fixed { var, lo, width } => {
                self.check_writable(cx, var, span)?;
                self.write(cx, nonblocking, var, (lo, lo + width), part, guard, span)
            }
            Target::Clipped {
                var,
                lo,
                width,
                skip,
                unpacked,
                ..
            } => {
                self.check_writable(cx, var, span)?;
                self.partial_writes.push((var, *span, unpacked));
                let sub = extract_value(cx, part, skip, width, span)?;
                self.write(cx, nonblocking, var, (lo, lo + width), sub, guard, span)
            }
            Target::Elem {
                var,
                lo,
                width,
                skip,
                levels,
                bit,
            } => {
                self.check_writable(cx, var, span)?;
                let part = if skip > 0 || value_width(cx, part) != width {
                    self.partial_writes.push((var, *span, true));
                    extract_value(cx, part, skip, width, span)?
                } else {
                    part
                };
                self.write_elem(
                    cx,
                    (var, lo, width),
                    (&levels, bit.as_ref()),
                    part,
                    nonblocking,
                    span,
                )
            }
            Target::Dynamic {
                var,
                offset,
                width,
                lo: rlo,
                hi: rhi,
                extents,
            } => {
                self.check_writable(cx, var, span)?;
                if let Some(window) = const_window(cx, offset, width, &extents) {
                    // A start that is a constant after all. The offset is a signed number (a
                    // start before the variable is negative): the bits of the window that are
                    // inside every value it is taken from and inside the variable are written,
                    // and nothing else (IEEE 1800-2023 11.5.1).
                    let (p, (j0, j1)) = window;
                    let (lo, hi) = ((p + j0).max(i128::from(rlo)), (p + j1).min(i128::from(rhi)));
                    if lo >= hi {
                        self.outside_writes.push((var, *span));
                        return Ok(());
                    }
                    if (lo, hi) != (p, p + i128::from(width)) {
                        self.partial_writes.push((var, *span, false));
                    }
                    let (lo, hi) = (
                        u32::try_from(lo).unwrap_or(0),
                        u32::try_from(hi).unwrap_or(0),
                    );
                    let skip = u32::try_from(i128::from(lo) - p).unwrap_or(0);
                    let sub = extract_value(cx, part, skip, hi - lo, span)?;
                    return self.write(cx, nonblocking, var, (lo, hi), sub, guard, span);
                }
                let region = (rlo, rhi);
                self.write_dynamic(
                    cx,
                    (var, region),
                    (offset, width, &extents),
                    part,
                    (nonblocking, Cond::Always),
                    span,
                )
            }
        }
    }

    /// A write of an element of an array with computed positions. The array, or each array of a
    /// nest of them, is the value of its bits as an array type; the element at the position is
    /// replaced by `array_inject`, and a position outside the dimension changes nothing (IEEE
    /// 1800-2023 7.4.5). A position that is a constant after all is folded into the offset. The
    /// bits that the write does not cover are those of the old value of the array: the value
    /// of the variable where the procedure assigned it, else the register or latch that holds it.
    #[allow(clippy::too_many_lines, reason = "one pass down the levels and one up")]
    fn write_elem(
        &mut self,
        cx: &mut Cx<'_>,
        (var, lo, width): (u32, u32, u32),
        (levels, bit): (&[Level], Option<&BitSel>),
        value: ValueId,
        nonblocking: bool,
        span: &Span,
    ) -> R<()> {
        // A level with a computed position: where its array starts in its container (the
        // variable, or the element of the level before), its geometry and its position.
        struct Open {
            off: u64,
            count: u32,
            stride: u32,
            pos: ValueId,
        }
        let too_big =
            |cx: &Cx<'_>| error(cx, RTL0237, span, "an element is outside the Word IR value");
        let mut rel = 0u64;
        let mut sum_at = 0u64;
        let mut open: Vec<Open> = Vec::new();
        for l in levels {
            sum_at += l.at;
            if let Some((pw, raw)) = const_cone(cx, l.pos) {
                let p = sx(raw, pw);
                if p < 0 || p >= i128::from(l.count) {
                    self.outside_writes.push((var, *span));
                    return Ok(());
                }
                rel += l.at + u64::try_from(p).unwrap_or(0) * u64::from(l.stride);
            } else {
                open.push(Open {
                    off: rel + l.at,
                    count: l.count,
                    stride: l.stride,
                    pos: l.pos,
                });
                rel = 0;
            }
        }
        // The offset of the element in its innermost container.
        let inner = rel + u64::from(lo).saturating_sub(sum_at);
        let guard = self.st.live;
        if open.is_empty() {
            let at = u32::try_from(inner).map_err(|_| too_big(cx))?;
            match bit {
                None => {
                    let map = if nonblocking {
                        &mut self.st.nba
                    } else {
                        &mut self.st.cur
                    };
                    write_map(cx, map, var, (at, at + width), value, guard, span)?;
                    self.note_write(cx, var, (at, at + width), guard, nonblocking, span);
                    if !nonblocking {
                        self.st.ctl.remove(var);
                    }
                    return Ok(());
                }
                Some(b) => {
                    let ow = value_width(cx, b.offset);
                    let abs = if at == 0 {
                        b.offset
                    } else {
                        let c = const_value(cx, ow, u128::from(at), span)?;
                        emit_op(
                            cx,
                            OpSpec::Nary {
                                kind: OpKind::Add,
                                args: &[b.offset, c],
                            },
                            span,
                        )?
                    };
                    return self.write_dynamic(
                        cx,
                        (var, (at, at + b.region)),
                        (abs, width, &b.extents),
                        value,
                        (nonblocking, Cond::Always),
                        span,
                    );
                }
            }
        }
        let bits_of = |cx: &Cx<'_>, o: &Open| {
            u32::try_from(u64::from(o.count) * u64::from(o.stride)).map_err(|_| too_big(cx))
        };
        let region_lo = u32::try_from(open[0].off).map_err(|_| too_big(cx))?;
        let region_bits = bits_of(cx, &open[0])?;
        let old = self.old_region(cx, (var, region_lo, region_bits), nonblocking, span)?;
        // Down: the old row of each level.
        let mut conts = vec![old];
        let mut arrs: Vec<(ValueId, u32, u32)> = Vec::with_capacity(open.len());
        for (j, o) in open.iter().enumerate() {
            let off = if j == 0 {
                0
            } else {
                u32::try_from(o.off).map_err(|_| too_big(cx))?
            };
            let n_bits = bits_of(cx, o)?;
            let part = extract_value(cx, conts[j], off, n_bits, span)?;
            let ty = craft_word::Ty::array(o.count, o.stride).ok_or_else(|| too_big(cx))?;
            let arr = super::expr::array_of(cx, part, ty, span)?;
            let row = emit_op(cx, OpSpec::ArrayGet { a: arr, i: o.pos }, span)?;
            arrs.push((arr, off, n_bits));
            conts.push(row);
        }
        let inner = u32::try_from(inner).map_err(|_| too_big(cx))?;
        let mut cur = Self::modified(
            cx,
            (var, conts[open.len()]),
            (inner, width),
            bit,
            value,
            span,
        )?;
        // Up: the new row goes into its array, and the array into its container.
        for j in (0..open.len()).rev() {
            let (arr, off, n_bits) = arrs[j];
            let put = emit_op(
                cx,
                OpSpec::ArrayInject {
                    a: arr,
                    i: open[j].pos,
                    v: cur,
                },
                span,
            )?;
            let flat = super::expr::flat_view(cx, put, span)?;
            cur = splice(cx, conts[j], (off, n_bits), flat, span)?;
        }
        if !self.clocked
            && !nonblocking
            && !self.assigned(cx, var, (region_lo, region_lo + region_bits))
        {
            // A combinational procedure that has not assigned the array before: the elements
            // that the write does not reach keep their value, each in a latch of its own that
            // the paths where its position is hit enable (IEEE 1800-2023 9.2.2.2.2).
            let reach = bit.map_or(width, |b| b.region);
            let places: Vec<Place> = open.iter().map(|o| (o.pos, o.count, o.stride)).collect();
            let offs: Vec<u64> = open.iter().map(|o| o.off).collect();
            return self.write_latch_rows(
                cx,
                (var, region_lo, cur),
                (&places, &offs, u64::from(inner)),
                reach,
                span,
            );
        }
        // No report to `order`: another assignment gave every live path these bits and settled the
        // reads before it. Without one a nonblocking write here reads its own variable, which is a
        // combinational cycle (`WRD0104`).
        let map = if nonblocking {
            &mut self.st.nba
        } else {
            &mut self.st.cur
        };
        write_map(
            cx,
            map,
            var,
            (region_lo, region_lo + region_bits),
            cur,
            guard,
            span,
        )?;
        if !nonblocking {
            self.st.ctl.remove(var);
        }
        Ok(())
    }

    /// Whether the procedure has assigned bits `[lo, hi)` of `var` on every live path.
    fn assigned(&self, cx: &Cx<'_>, var: u32, (lo, hi): (u32, u32)) -> bool {
        let mut at = lo;
        for sg in self.st.cur.overlap(var, lo, hi) {
            let whole = match sg.asg {
                Cond::Always => true,
                Cond::Val(c) => implied(cx, c, self.st.live),
                Cond::Never => false,
            };
            if sg.lo > at || !whole {
                return false;
            }
            at = sg.hi.max(at);
        }
        at >= hi
    }

    /// This is the meaning of the source, not a choice of form (IEEE 1800-2023 9.2.2.2): bits that a
    /// combinational procedure does not assign on a path keep their value, and an array has no latch
    /// of array type, so the paths that name no element cannot be one enable.
    ///
    /// The write of a combinational procedure to an array that it has not assigned: `cur` is the
    /// new value of the array from bit `lo`, and each element that a combination of the
    /// positions names is written on the paths where every position is its number. A position
    /// outside its dimension equals no number, so nothing is written.
    fn write_latch_rows(
        &mut self,
        cx: &mut Cx<'_>,
        (var, lo, cur): (u32, u32, ValueId),
        (places, offs, inner): (&[Place], &[u64], u64),
        reach: u32,
        span: &Span,
    ) -> R<()> {
        let combos: u64 = places
            .iter()
            .fold(1u64, |p, l| p.saturating_mul(u64::from(l.1)));
        let ops = combos.saturating_mul(u64::from(reach));
        if ops > MAX_DYNAMIC_OPS {
            return Err(error(
                cx,
                RTL0237,
                span,
                format!(
                    "a write to `{}` with a computed index needs {ops} ops, above the limit of {MAX_DYNAMIC_OPS}",
                    var_at(cx, var)?.name
                ),
            ));
        }
        let mut eq: Vec<Vec<ValueId>> = Vec::with_capacity(places.len());
        for (pos, count, _) in places {
            let pw = value_width(cx, *pos);
            let mut v = Vec::with_capacity(*count as usize);
            for k in 0..*count {
                let c = const_value(cx, pw, u128::from(k), span)?;
                v.push(emit_op(
                    cx,
                    OpSpec::Icmp {
                        pred: craft_word::Pred::Eq,
                        a: *pos,
                        b: c,
                    },
                    span,
                )?);
            }
            eq.push(v);
        }
        let mut at = vec![0u32; places.len()];
        for _ in 0..combos {
            let mut hit = Cond::Always;
            let mut abs = inner;
            for (n, (_, _, stride)) in places.iter().enumerate() {
                hit = hit.and(Cond::Val(eq[n][at[n] as usize]), cx, span)?;
                abs += offs[n] + u64::from(at[n]) * u64::from(*stride);
            }
            let a = u32::try_from(abs)
                .map_err(|_| error(cx, RTL0237, span, "an element is outside the Word IR value"))?;
            let part = extract_value(cx, cur, a - lo, reach, span)?;
            let guard = self.st.live.and(hit, cx, span)?;
            write_map(cx, &mut self.st.cur, var, (a, a + reach), part, guard, span)?;
            self.note_write(cx, var, (a, a + reach), guard, false, span);
            for n in (0..at.len()).rev() {
                at[n] += 1;
                if at[n] < places[n].1 {
                    break;
                }
                at[n] = 0;
            }
        }
        self.st.ctl.remove(var);
        Ok(())
    }

    /// The value of bits `[lo, lo + w)` of `var` as this procedure sees it for a write: where a
    /// nonblocking write assigned them, that value, else the blocking value or the register.
    fn old_region(
        &mut self,
        cx: &mut Cx<'_>,
        (var, lo, w): (u32, u32, u32),
        nonblocking: bool,
        span: &Span,
    ) -> R<ValueId> {
        let cur = {
            let mut env = self.env();
            // The bits that an assignment leaves alone are no read of the source.
            env.order = None;
            env.read(cx, var, lo, w, span)?
        };
        if !nonblocking {
            return Ok(cur);
        }
        let segs = self.st.nba.overlap(var, lo, lo + w);
        if segs.is_empty() {
            return Ok(cur);
        }
        let mut parts: Vec<ValueId> = Vec::new();
        let mut pos = lo;
        let piece = |cx: &mut Cx<'_>, a: u32, b: u32| extract_value(cx, cur, a - lo, b - a, span);
        for sg in &segs {
            let (a, b) = (sg.lo.max(lo), sg.hi.min(lo + w));
            if pos < a {
                parts.push(piece(cx, pos, a)?);
            }
            let new = extract_value(cx, sg.value, a - sg.lo, b - a, span)?;
            parts.push(match sg.asg {
                Cond::Always => new,
                Cond::Never => piece(cx, a, b)?,
                Cond::Val(c) => {
                    let o = piece(cx, a, b)?;
                    emit_op(
                        cx,
                        OpSpec::Mux {
                            sel: c,
                            t: new,
                            f: o,
                        },
                        span,
                    )?
                }
            });
            pos = b;
        }
        if pos < lo + w {
            parts.push(piece(cx, pos, lo + w)?);
        }
        parts.reverse();
        match parts.as_slice() {
            [one] => Ok(*one),
            _ => emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                },
                span,
            ),
        }
    }

    /// The row `old` with the element at `(at, width)` replaced by `value`, or, with a select
    /// of a computed start inside the element, with the bits of that window replaced where the
    /// offset reaches them.
    fn modified(
        cx: &mut Cx<'_>,
        (var, old): (u32, ValueId),
        (at, width): (u32, u32),
        bit: Option<&BitSel>,
        value: ValueId,
        span: &Span,
    ) -> R<ValueId> {
        let Some(b) = bit else {
            return splice(cx, old, (at, width), value, span);
        };
        let total = b.region;
        let abs = offset_plus(cx, b.offset, i128::from(at), span)?;
        let plan = window_plan(
            cx,
            var,
            (at, at + total),
            (abs, width, &b.extents),
            value,
            span,
        )?;
        let mut parts: Vec<ValueId> = Vec::with_capacity(plan.len());
        for (k, (val, hit)) in (0u32..).zip(&plan) {
            let o = extract_value(cx, old, at + k, 1, span)?;
            parts.push(match hit {
                Cond::Always => *val,
                Cond::Never => o,
                Cond::Val(h) => emit_op(
                    cx,
                    OpSpec::Mux {
                        sel: *h,
                        t: *val,
                        f: o,
                    },
                    span,
                )?,
            });
        }
        parts.reverse();
        let window = match parts.as_slice() {
            [one] => *one,
            _ => emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                },
                span,
            )?,
        };
        splice(cx, old, (at, total), window, span)
    }

    /// A write of `width` bits at a computed offset: bit `b` of the variable takes bit `b - p`
    /// of the value when the offset is `p`, for every `p` that covers it, and the paths where
    /// no offset covers it do not write it.
    ///
    /// The bits written are those of the region `[lo, hi)` of the variable (the value that the
    /// select is taken from), and only on the paths where `extra` holds as well. Bit `j` of the
    /// value is written only when it is inside every value of `extents` (11.5.1).
    #[allow(clippy::too_many_arguments, reason = "a write has these parts")]
    fn write_dynamic(
        &mut self,
        cx: &mut Cx<'_>,
        (var, (rlo, rhi)): (u32, (u32, u32)),
        (offset, width, extents): (ValueId, u32, &[Extent]),
        value: ValueId,
        (nonblocking, extra): (bool, Cond),
        span: &Span,
    ) -> R<()> {
        let total = rhi - rlo;
        // The offsets that put a bit of the window into the region run from `lo + 1 - width`
        // to `hi - 1`; the offset is a signed number.
        let ow = value_width(cx, offset);
        let first_p = i128::from(rlo) + 1 - i128::from(width);
        let n_pos = total + width - 1;
        let rows = reachable(cx, offset, (first_p, i128::from(rhi) - 1), n_pos);
        let cands_per_bit = rows.as_ref().map_or(u64::from(width), |r| {
            u64::try_from(r.len())
                .unwrap_or(u64::MAX)
                .min(u64::from(width))
        });
        let ops = u64::from(total) * cands_per_bit;
        if ops > MAX_DYNAMIC_OPS {
            return Err(error(
                cx,
                RTL0237,
                span,
                format!(
                    "a write to `{}` with a computed index needs {ops} ops, above the limit of {MAX_DYNAMIC_OPS}",
                    var_at(cx, var)?.name
                ),
            ));
        }
        let eq = candidates(cx, (offset, ow), rows.as_deref(), (first_p, n_pos), span)?;
        if let Some(rows) = &rows
            && extents.is_empty()
        {
            return self.write_rows(
                cx,
                (var, (rlo, rhi)),
                (rows, &eq, first_p, width),
                value,
                (nonblocking, extra),
                span,
            );
        }
        let per_bit = bit_plan(cx, &eq, (width, total), extents, value, span)?;
        let guard = self.st.live.and(extra, cx, span)?;
        let map = if nonblocking {
            &mut self.st.nba
        } else {
            &mut self.st.cur
        };
        write_bits(cx, map, var, rlo, &per_bit, guard, span)?;
        if self.order.as_ref().is_some_and(|o| o.tracks(var)) {
            for (b, (_, hit)) in (rlo..).zip(&per_bit) {
                if *hit != Cond::Never {
                    self.note_write(cx, var, (b, b + 1), guard, nonblocking, span);
                }
            }
        }
        if !nonblocking {
            self.st.ctl.remove(var);
        }
        Ok(())
    }

    /// A write of `width` bits at a computed offset whose values are known ([`reachable`]):
    /// for each offset `p` that it can reach, the bits of the window at `p` that are inside the
    /// region take the value on the paths where the offset is `p`. The offsets are exclusive,
    /// so overlapping windows (a stride below the width) still write each bit from the one
    /// offset that holds. An offset that puts no bit inside the region is no row ([`reachable`]
    /// leaves it out): the write does nothing there (IEEE 1800-2023 11.5.1).
    #[allow(clippy::too_many_arguments, reason = "a write has these parts")]
    fn write_rows(
        &mut self,
        cx: &mut Cx<'_>,
        (var, (rlo, rhi)): (u32, (u32, u32)),
        (rows, eq, first_p, width): (&[Row], &[Option<ValueId>], i128, u32),
        value: ValueId,
        (nonblocking, extra): (bool, Cond),
        span: &Span,
    ) -> R<()> {
        let base = self.st.live.and(extra, cx, span)?;
        for r in rows {
            let k = usize::try_from(r.p - first_p).unwrap_or(usize::MAX);
            let Some(Some(hit)) = eq.get(k) else {
                continue;
            };
            let lo = r.p.max(i128::from(rlo));
            // `reachable` keeps only offsets in `[rlo + 1 - width, rhi - 1]`, so the window
            // has at least one bit inside the region.
            let hi = (r.p + i128::from(width)).min(i128::from(rhi));
            let skip = u32::try_from(lo - r.p).unwrap_or(0);
            let (lo, hi) = (
                u32::try_from(lo).unwrap_or(0),
                u32::try_from(hi).unwrap_or(0),
            );
            let sub = extract_value(cx, value, skip, hi - lo, span)?;
            let guard = base.and(Cond::Val(*hit), cx, span)?;
            let map = if nonblocking {
                &mut self.st.nba
            } else {
                &mut self.st.cur
            };
            write_map(cx, map, var, (lo, hi), sub, guard, span)?;
            self.note_write(cx, var, (lo, hi), guard, nonblocking, span);
        }
        if !nonblocking {
            self.st.ctl.remove(var);
        }
        Ok(())
    }

    // ----- one step -----

    #[allow(clippy::too_many_lines, reason = "one arm per task")]
    fn step(&mut self, cx: &mut Cx<'_>, t: Task) -> R<()> {
        match t {
            Task::Stmt(s) => self.stmt(cx, s),
            Task::Fx(n) => self.fx(cx, n),
            Task::Sink(sink, roots) => self.sink(cx, sink, &roots),
            Task::CallExit => self.call_exit(cx),
            Task::SelNext => {
                let Some(f) = self.sels.last_mut() else {
                    return Ok(());
                };
                if f.next >= f.entries.len() {
                    return Ok(());
                }
                let k = f.next;
                f.next += 1;
                let body = f.entries[k].1;
                self.st = f.base.fork();
                // The path condition of the entry: the paths that hit it. A chain takes the first
                // entry that hits and the last one as the else; a one-hot selection has a hit
                // for each entry. The running condition keeps the work linear in the entries.
                let hit = f.entries[k].0;
                let last = k + 1 == f.entries.len();
                if f.merge == Merge::OneHot {
                    self.st.pc = f.base.pc.and(hit, cx, &f.span)?;
                } else {
                    self.st.pc = if last {
                        f.rest
                    } else {
                        f.rest.and(hit, cx, &f.span)?
                    };
                    if !last {
                        let miss = hit.not(cx, &f.span)?;
                        f.rest = f.rest.and(miss, cx, &f.span)?;
                    }
                }
                if let (Some(o), Some(at)) = (&mut self.order, &f.at) {
                    let hit = f.entries[k].0;
                    let before = if hit == Cond::Always { k } else { 0 };
                    o.enter(at, k, hit, f.entries[..before].iter().map(|e| e.0));
                }
                self.tasks.push(Task::SelNext);
                self.tasks.push(Task::SelDone);
                if let Some(b) = body {
                    self.tasks.push(Task::Stmt(b));
                }
                Ok(())
            }
            Task::SelDone => {
                let st = std::mem::replace(&mut self.st, State::new());
                if let Some(f) = self.sels.last_mut() {
                    f.results.push(st);
                }
                Ok(())
            }
            Task::SelMerge => self.sel_merge(cx),
            Task::LoopTop => self.loop_top(cx),
            Task::LoopIterEnd => self.loop_iter_end(cx),
            Task::LoopExit => {
                let Some(c) = self.loops.pop() else {
                    return Ok(());
                };
                let span = cx.md.span;
                // Every path that was live at the start and did not return comes out: the
                // paths that left through a `break` and those that ran the loop to its end.
                let returned = self.st.ret;
                self.st.live = if returned == Cond::Never {
                    c.live_entry
                } else {
                    let not = returned.not(cx, &span)?;
                    c.live_entry.and(not, cx, &span)?
                };
                self.st.ret = c.saved_ret.or(returned, cx, &span)?;
                if let Some(b) = self.st.brk_ctl.take() {
                    self.st.ctl = self.st.ctl.meet(&b);
                }
                self.st.brk = c.saved_brk;
                self.st.brk_ctl = c.saved_brk_ctl;
                self.st.cont_ctl = c.saved_cont_ctl;
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per statement")]
    fn stmt(&mut self, cx: &mut Cx<'_>, s: u32) -> R<()> {
        if self.st.live == Cond::Never {
            return Ok(());
        }
        let node = stmt_at(cx, s)?;
        let span = stmt_span(node);
        match node {
            Stmt::Empty { .. } | Stmt::Unsupported { .. } => Ok(()),
            Stmt::Block { items, .. } => {
                self.tasks
                    .extend(items.iter().rev().map(|i| Task::Stmt(*i)));
                Ok(())
            }
            Stmt::Expr { e, .. } => self.eval(cx, vec![*e], Sink::Discard),
            Stmt::Local { var, init, .. } => {
                self.forget(*var);
                match init {
                    Some(i) => self.eval(cx, vec![*i], Sink::Local(s)),
                    None => Ok(()),
                }
            }
            Stmt::If { cond, check, .. } => match check {
                Check::Unique | Check::Unique0 => {
                    let (conds, ..) = chain(cx, s)?;
                    self.eval(cx, conds, Sink::UniqueIf(s))
                }
                Check::None | Check::Priority => self.eval(cx, vec![*cond], Sink::If(s)),
            },
            Stmt::Case { sel, items, .. } => {
                let mut roots = vec![*sel];
                for it in items {
                    roots.extend(it.matches.iter().copied());
                    for r in &it.ranges {
                        roots.extend(r.lo);
                        roots.extend(r.hi);
                    }
                }
                self.eval(cx, roots, Sink::Case(s))
            }
            Stmt::For { init, .. } => {
                self.begin_loop(s, LoopKind::For);
                self.tasks.push(Task::LoopTop);
                self.tasks.extend(init.iter().rev().map(|i| Task::Stmt(*i)));
                Ok(())
            }
            Stmt::While { .. } => {
                self.begin_loop(s, LoopKind::While);
                self.tasks.push(Task::LoopTop);
                Ok(())
            }
            Stmt::DoWhile { .. } => {
                self.begin_loop(s, LoopKind::DoWhile);
                self.tasks.push(Task::LoopTop);
                Ok(())
            }
            Stmt::Repeat { count, .. } => self.eval(cx, vec![*count], Sink::Repeat(s)),
            Stmt::Foreach { array, vars, .. } => {
                let (dims, total) = Self::foreach_dims(cx, *array, vars.len(), &span)?;
                self.check_iterations(cx, total, &span, "`foreach` loop")?;
                self.begin_loop(
                    s,
                    LoopKind::Foreach {
                        dims,
                        vars: vars.clone(),
                        total: u64::try_from(total).unwrap_or(u64::MAX),
                        k: 0,
                    },
                );
                self.tasks.push(Task::LoopTop);
                Ok(())
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {
                let is_break = matches!(node, Stmt::Break { .. });
                if self
                    .loops
                    .last()
                    .is_none_or(|l| l.depth != self.frames.len())
                {
                    return Err(error(
                        cx,
                        JUMP_OUTSIDE,
                        &span,
                        format!(
                            "`{}` is not inside a loop",
                            if is_break { "break" } else { "continue" }
                        ),
                    ));
                }
                let live = self.st.live;
                let snap = Some(self.st.ctl.fork());
                if is_break {
                    self.st.brk = self.st.brk.or(live, cx, &span)?;
                    self.st.brk_ctl = meet_opt(self.st.brk_ctl.take(), snap);
                } else {
                    self.st.cont_ctl = meet_opt(self.st.cont_ctl.take(), snap);
                }
                self.st.live = Cond::Never;
                Ok(())
            }
            Stmt::Return { e, .. } => {
                if self.frames.is_empty() {
                    return Err(error(
                        cx,
                        JUMP_OUTSIDE,
                        &span,
                        "`return` is not inside a subroutine",
                    ));
                }
                if let Some(e) = e {
                    self.eval(cx, vec![*e], Sink::Return(s))
                } else {
                    self.st.ret_ctl = meet_opt(self.st.ret_ctl.take(), Some(self.st.ctl.fork()));
                    self.st.ret = self.st.ret.or(self.st.live, cx, &span)?;
                    self.st.live = Cond::Never;
                    Ok(())
                }
            }
        }
    }

    // ----- the effects of expressions: assignments and calls -----

    fn fx(&mut self, cx: &mut Cx<'_>, n: u32) -> R<()> {
        // Dead paths run nothing.
        if self.st.live == Cond::Never {
            return Ok(());
        }
        match expr_node(cx, n)? {
            Expr::Assign {
                lhs,
                rhs,
                nonblocking,
                op,
                span,
                ..
            } => {
                // An assignment of the continuous context itself is not a value.
                if self.value_mode && self.frames.is_empty() {
                    return Err(error(
                        cx,
                        RTL0223,
                        span,
                        "an assignment is not a value here",
                    ));
                }
                self.assign(cx, n, (*lhs, *rhs), (*nonblocking, *op), span)
            }
            Expr::Call {
                sub, args, span, ..
            } => self.call(cx, n, *sub, args, span),
            _ => Ok(()),
        }
    }

    fn assign(
        &mut self,
        cx: &mut Cx<'_>,
        n: u32,
        (lhs, rhs): (u32, u32),
        (nonblocking, op): (bool, Option<BinOp>),
        span: &Span,
    ) -> R<()> {
        let constant = match op {
            None => assigned_constant(cx, (lhs, rhs), span)?,
            Some(_) => None,
        };
        let r = match constant {
            Some(v) => v,
            None => self.lower_value(cx, rhs)?,
        };
        let value = match op {
            None => r,
            Some(bop) => {
                let cur = self.lower_value(cx, lhs)?;
                let lt = packed_type(cx, lhs)?;
                let rs = packed_type(cx, rhs)?.signed;
                compound(cx, bop, (cur, lt), (r, rs), span)?
            }
        };
        self.store(cx, lhs, value, nonblocking, span)?;
        self.fx.insert(n, value);
        Ok(())
    }

    fn call(&mut self, cx: &mut Cx<'_>, n: u32, sub: u32, args: &[u32], span: &Span) -> R<()> {
        let md = cx.md;
        let sd = md.subs.get(sub as usize).ok_or_else(|| {
            Diagnostic::new(RTL0252, format!("subroutine {sub} is not in the module"))
        })?;
        if self.frames.iter().any(|f| f.sub == sub) {
            return Err(error(
                cx,
                RTL0211,
                span,
                format!(
                    "subroutine `{}` calls itself, directly or through others",
                    sd.name
                ),
            ));
        }
        self.calls += 1;
        if self.calls > self.limit {
            return Err(error(
                cx,
                RTL0238,
                span,
                format!(
                    "the procedure inlines more than {} subroutine calls (`frontend.unroll_limit`)",
                    self.limit
                ),
            ));
        }
        // The input values come from the state of the caller, before the scope of the callee
        // starts.
        let mut ins: Vec<(u32, ValueId)> = Vec::new();
        let mut outs: Vec<(u32, u32)> = Vec::new();
        for (a, actual) in sd.args.iter().zip(args) {
            if a.dir != PortDir::Out {
                let v = self.lower_value(cx, *actual)?;
                let want = self.var_width(cx, a.var)?;
                if value_width(cx, v) != want {
                    return Err(error(
                        cx,
                        WIDTH_RULE,
                        span,
                        format!(
                            "an argument of `{}` has {} bits and its formal has {want}",
                            sd.name,
                            value_width(cx, v)
                        ),
                    ));
                }
                ins.push((a.var, v));
            }
            if a.dir != PortDir::In {
                outs.push((a.var, *actual));
            }
        }
        for a in &sd.args {
            self.forget(a.var);
        }
        if let Some(r) = sd.ret {
            self.forget(r);
        }
        for (var, v) in ins {
            let w = self.var_width(cx, var)?;
            self.write(cx, false, var, (0, w), v, Cond::Always, span)?;
        }
        self.frames.push(CallFrame {
            node: n,
            sub,
            live: self.st.live,
            brk: self.st.brk,
            ret_live: self.st.ret,
            brk_ctl: self.st.brk_ctl.take(),
            cont_ctl: self.st.cont_ctl.take(),
            ret: sd.ret,
            outs,
            span: *span,
        });
        self.st.brk = Cond::Never;
        self.st.ret = Cond::Never;
        self.st.ret_ctl = None;
        self.tasks.push(Task::CallExit);
        self.tasks.push(Task::Stmt(sd.body));
        Ok(())
    }

    fn call_exit(&mut self, cx: &mut Cx<'_>) -> R<()> {
        let Some(f) = self.frames.pop() else {
            return Ok(());
        };
        // The paths that returned come back: only what was known on them too is still known.
        // When no path reached the end of the body, every path returned a value, which the
        // `return` statements assigned.
        let all_returned = self.st.live == Cond::Never && self.st.ret_ctl.is_some();
        if let Some(r) = self.st.ret_ctl.take() {
            self.st.ctl = self.st.ctl.meet(&r);
        }
        self.st.live = f.live;
        self.st.brk = f.brk;
        self.st.ret = f.ret_live;
        self.st.brk_ctl = f.brk_ctl;
        self.st.cont_ctl = f.cont_ctl;
        for (var, actual) in &f.outs {
            let w = self.var_width(cx, *var)?;
            let v = self.read_var(cx, *var, 0, w, &f.span)?;
            self.store(cx, *actual, v, false, &f.span)?;
        }
        if let Some(r) = f.ret {
            let w = self.var_width(cx, r)?;
            let v = {
                let mut env = self.env();
                env.assumed = all_returned.then_some(r);
                env.read(cx, r, 0, w, &f.span)?
            };
            self.fx.insert(f.node, v);
        }
        Ok(())
    }

    // ----- what consumes the values -----

    #[allow(clippy::too_many_lines, reason = "one arm per sink")]
    fn sink(&mut self, cx: &mut Cx<'_>, sink: Sink, roots: &[u32]) -> R<()> {
        match sink {
            Sink::Discard => Ok(()),
            Sink::Value => {
                let v = self.lower_expr(cx, roots[0])?;
                self.out = Some(v);
                Ok(())
            }
            Sink::Local(s) => {
                if self.st.live == Cond::Never {
                    return Ok(());
                }
                let Stmt::Local { var, span, .. } = stmt_at(cx, s)? else {
                    return Ok(());
                };
                let v = self.lower_value(cx, roots[0])?;
                let w = self.var_width(cx, *var)?;
                if value_width(cx, v) != w {
                    return Err(error(
                        cx,
                        WIDTH_RULE,
                        span,
                        format!(
                            "an initial value of {} bits for a variable of {w} bits",
                            value_width(cx, v)
                        ),
                    ));
                }
                self.write(cx, false, *var, (0, w), v, Cond::Always, span)
            }
            Sink::If(s) => {
                let Stmt::If {
                    then_, else_, span, ..
                } = stmt_at(cx, s)?
                else {
                    return Ok(());
                };
                let c = self.cond_of(cx, roots[0])?;
                match c {
                    Cond::Always => self.tasks.push(Task::Stmt(*then_)),
                    Cond::Never => {
                        if let Some(e) = else_ {
                            self.tasks.push(Task::Stmt(*e));
                        }
                    }
                    Cond::Val(_) => {
                        self.start_selection(
                            vec![(c, Some(*then_)), (Cond::Always, *else_)],
                            Merge::Chain,
                            *span,
                        );
                    }
                }
                Ok(())
            }
            Sink::UniqueIf(s) => {
                let (_, bodies, tail, check, span) = chain(cx, s)?;
                let mut hits = Vec::with_capacity(roots.len());
                for r in roots {
                    hits.push(self.cond_of(cx, *r)?);
                }
                self.select(cx, hits, bodies, tail, check, &span, (false, false))
            }
            Sink::Case(s) => self.sink_case(cx, s, roots),
            Sink::LoopCond => {
                let go = self.loop_condition(cx, roots[0])?;
                let Some(ctx) = self.loops.last() else {
                    return Ok(());
                };
                if go {
                    let body = match stmt_at(cx, ctx.stmt)? {
                        Stmt::For { body, span, .. } | Stmt::While { body, span, .. } => {
                            (*body, *span)
                        }
                        _ => return Ok(()),
                    };
                    self.iterate(cx, body.0, &body.1)
                } else {
                    self.tasks.push(Task::LoopExit);
                    Ok(())
                }
            }
            Sink::DoCond => {
                if self.loop_condition(cx, roots[0])? {
                    self.tasks.push(Task::LoopTop);
                } else {
                    self.tasks.push(Task::LoopExit);
                }
                Ok(())
            }
            Sink::Repeat(s) => {
                let Stmt::Repeat { span, .. } = stmt_at(cx, s)? else {
                    return Ok(());
                };
                self.set_known(cx, &[roots[0]])?;
                self.set_known_fields(cx, &[roots[0]])?;
                let k = kval(cx, roots[0]);
                cx.known.clear();
                cx.known_expr.clear();
                let Some(k) = k? else {
                    return Err(error(
                        cx,
                        RTL0210,
                        span,
                        "the count of this `repeat` loop is not a constant after constant propagation",
                    ));
                };
                // A negative count runs no iteration (IEEE 1800-2023 12.7.2).
                let n = u64::try_from(k.as_int().max(0)).unwrap_or(u64::MAX);
                self.check_iterations(cx, u128::from(n), span, "`repeat` loop")?;
                self.begin_loop(s, LoopKind::Repeat(n));
                self.tasks.push(Task::LoopTop);
                Ok(())
            }
            Sink::Return(s) => {
                let Stmt::Return { span, .. } = stmt_at(cx, s)? else {
                    return Ok(());
                };
                let ret = self.frames.last().and_then(|f| f.ret);
                let Some(r) = ret else {
                    return Err(error(
                        cx,
                        JUMP_OUTSIDE,
                        span,
                        "`return` with a value is not inside a function that returns one",
                    ));
                };
                let v = self.lower_value(cx, roots[0])?;
                let w = self.var_width(cx, r)?;
                if value_width(cx, v) != w {
                    return Err(error(
                        cx,
                        WIDTH_RULE,
                        span,
                        format!(
                            "a return value of {} bits for a function of {w} bits",
                            value_width(cx, v)
                        ),
                    ));
                }
                let guard = self.st.live;
                self.write(cx, false, r, (0, w), v, guard, span)?;
                self.st.ret_ctl = meet_opt(self.st.ret_ctl.take(), Some(self.st.ctl.fork()));
                self.st.ret = self.st.ret.or(guard, cx, span)?;
                self.st.live = Cond::Never;
                Ok(())
            }
        }
    }

    fn sink_case(&mut self, cx: &mut Cx<'_>, s: u32, roots: &[u32]) -> R<()> {
        let Stmt::Case {
            kind,
            check,
            sel,
            items,
            default,
            span,
        } = stmt_at(cx, s)?
        else {
            return Ok(());
        };
        let keys = disjoint_keys(cx, (*kind, *check), *sel, items)?;
        let mut seen: BTreeSet<&[u32]> = BTreeSet::new();
        let mut sel_value: Option<ValueId> = None;
        let mut hits: Vec<Cond> = Vec::with_capacity(items.len());
        let mut bodies: Vec<u32> = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            let mut item_hit = Cond::Never;
            for (j, m) in it.matches.iter().enumerate() {
                // A constant that an earlier item has matches nothing here: the first item
                // that matches wins (IEEE 1800-2023 12.5).
                if let Some(Some(k)) = keys.as_ref().map(|ks| ks[i][j].as_deref())
                    && !seen.insert(k)
                {
                    continue;
                }
                self.set_known(cx, &[*sel, *m])?;
                let st = static_hit(cx, *kind, *sel, *m);
                cx.known.clear();
                let hit = match st? {
                    Some(true) => Cond::Always,
                    Some(false) => Cond::Never,
                    None => {
                        let sv = if let Some(v) = sel_value {
                            v
                        } else {
                            let v = self.lower_expr(cx, roots[0])?;
                            sel_value = Some(v);
                            v
                        };
                        self.set_known(cx, &[*m])?;
                        let r = {
                            let mut env = self.env();
                            case_hit(cx, &mut env, *kind, (sv, *sel), *m, span)
                        };
                        cx.known.clear();
                        Cond::of(cx, r?)
                    }
                };
                item_hit = item_hit.or(hit, cx, span)?;
            }
            for rg in &it.ranges {
                let bounds = (rg.lo, rg.hi);
                let known: Vec<u32> = std::iter::once(*sel).chain(rg.lo).chain(rg.hi).collect();
                self.set_known(cx, &known)?;
                let st = static_range_hit(cx, *sel, bounds);
                cx.known.clear();
                let hit = match st? {
                    Some(true) => Cond::Always,
                    Some(false) => Cond::Never,
                    None => {
                        let sv = if let Some(v) = sel_value {
                            v
                        } else {
                            let v = self.lower_expr(cx, roots[0])?;
                            sel_value = Some(v);
                            v
                        };
                        let edge: Vec<u32> = rg.lo.into_iter().chain(rg.hi).collect();
                        self.set_known(cx, &edge)?;
                        let r = {
                            let mut env = self.env();
                            case_range_hit(cx, &mut env, (sv, *sel), bounds, span)
                        };
                        cx.known.clear();
                        Cond::of(cx, r?)
                    }
                };
                item_hit = item_hit.or(hit, cx, span)?;
            }
            hits.push(item_hit);
            bodies.push(it.body);
        }
        // Items that match every two-state value leave no path that matches none (IEEE
        // 1800-2023 12.5): a four-state selector would take it only when it is x or z, and the
        // lowering carries no x or z, which reads as a don't care (6.8, Table 6-7), so the
        // selector holds a two-state value that an item matches.
        let all: Vec<u32> = items
            .iter()
            .flat_map(|it| it.matches.iter().copied())
            .collect();
        let all_ranges: Vec<InsideItem> = items
            .iter()
            .flat_map(|it| it.ranges.iter().cloned())
            .collect();
        let covered = covers_all(cx, *kind, *sel, (&all, &all_ranges))?;
        let flags = (covered, keys.is_some());
        self.select(cx, hits, bodies, *default, *check, span, flags)
    }

    /// Sets up the run of a selection with the conditions `hits` of its items: prunes what the
    /// constants decide, then runs the bodies and merges. `full` says that some item always
    /// matches, so there is no path that matches none; `disjoint` that no two items can
    /// match together (the labels are distinct constants), so a selection that is not
    /// one-hot merges by the hit of each entry.
    #[allow(
        clippy::too_many_arguments,
        reason = "the parts of one selection statement, as the case and if chains give them"
    )]
    fn select(
        &mut self,
        cx: &mut Cx<'_>,
        hits: Vec<Cond>,
        bodies: Vec<u32>,
        default: Option<u32>,
        check: Check,
        span: &Span,
        (full, disjoint): (bool, bool),
    ) -> R<()> {
        let onehot = matches!(check, Check::Unique | Check::Unique0);
        let mut kept: Vec<(Cond, u32)> = Vec::new();
        let mut decided: Option<u32> = None;
        for (h, b) in hits.into_iter().zip(bodies) {
            match h {
                Cond::Never => {}
                Cond::Always => {
                    // The first item that always matches wins; a one-hot selection has no
                    // other item then.
                    if onehot {
                        kept.clear();
                    }
                    kept.push((h, b));
                    decided = Some(b);
                    break;
                }
                Cond::Val(_) => kept.push((h, b)),
            }
        }
        if let Some(b) = decided
            && kept.len() == 1
        {
            self.tasks.push(Task::Stmt(b));
            return Ok(());
        }
        if kept.is_empty() {
            if let Some(d) = default {
                self.tasks.push(Task::Stmt(d));
            }
            return Ok(());
        }
        let mut entries: Vec<(Cond, Option<u32>)> =
            kept.iter().map(|(h, b)| (*h, Some(*b))).collect();
        if decided.is_none() {
            if onehot {
                // The paths that match no item: the default, or, for `unique0`, no body. A
                // `unique` selection without a default has no such path.
                if !full && (default.is_some() || check == Check::Unique0) {
                    let mut any = Cond::Never;
                    for (h, _) in &kept {
                        any = any.or(*h, cx, span)?;
                    }
                    entries.push((any.not(cx, span)?, default));
                }
                if entries.len() == 1 {
                    if let Some(b) = entries[0].1 {
                        self.tasks.push(Task::Stmt(b));
                    }
                    return Ok(());
                }
            } else if full {
                // The last item matches whenever the others do not.
                if let Some(last) = entries.last_mut() {
                    last.0 = Cond::Always;
                }
            } else {
                entries.push((Cond::Always, default));
            }
        }
        let merge = if onehot {
            Merge::OneHot
        } else if disjoint {
            Merge::Exclusive
        } else {
            Merge::Chain
        };
        self.start_selection(entries, merge, *span);
        Ok(())
    }

    fn start_selection(&mut self, entries: Vec<(Cond, Option<u32>)>, merge: Merge, span: Span) {
        let base = std::mem::replace(&mut self.st, State::new());
        self.sels.push(SelFrame {
            rest: base.pc,
            base,
            entries,
            results: Vec::new(),
            next: 0,
            merge,
            at: self.order.as_mut().map(Order::selection),
            span,
        });
        self.tasks.push(Task::SelMerge);
        self.tasks.push(Task::SelNext);
    }

    fn sel_merge(&mut self, cx: &mut Cx<'_>) -> R<()> {
        let Some(f) = self.sels.pop() else {
            return Ok(());
        };
        let SelFrame {
            base,
            entries,
            mut results,
            merge,
            at,
            span,
            ..
        } = f;
        if let (Some(o), Some(at)) = (&mut self.order, at) {
            o.leave(at);
        }
        if results.is_empty() {
            self.st = base;
            return Ok(());
        }
        // One entry has no hit to build.
        let merge = if merge == Merge::Exclusive && entries.len() < 2 {
            Merge::Chain
        } else {
            merge
        };
        let merged = match merge {
            Merge::OneHot => {
                let mut hits = Vec::with_capacity(entries.len());
                for (c, _) in &entries {
                    hits.push(c.value(cx, &span)?);
                }
                onehot(cx, &hits, &results, &span)?
            }
            Merge::Chain => {
                let from = results.first().map_or(0, |s| s.ports_from);
                let ports = join_ports(&results);
                let mut acc = results.pop().unwrap_or_else(State::new);
                while let Some(st) = results.pop() {
                    let c = entries[results.len()].0;
                    acc = merge2(cx, c, st, acc, &span)?;
                }
                acc.ports = ports;
                acc.ports_from = from;
                acc
            }
            Merge::Exclusive => {
                // The labels are distinct constants, so the hits of the entries are exclusive;
                // the last entry is the else, the paths where no other entry hits. Each
                // variable takes the value of the entry that hits, as one `onehot_mux`
                // (`state::exclusive`).
                let n = entries.len();
                let mut hits = Vec::with_capacity(n);
                for (c, _) in &entries[..n - 1] {
                    hits.push(c.value(cx, &span)?);
                }
                let any = match hits.as_slice() {
                    [one] => *one,
                    _ => emit_op(
                        cx,
                        OpSpec::Nary {
                            kind: OpKind::Or,
                            args: &hits,
                        },
                        &span,
                    )?,
                };
                let last = Cond::Val(any).not(cx, &span)?;
                hits.push(last.value(cx, &span)?);
                exclusive(cx, &hits, &results, &span)?
            }
        };
        self.st = merged.rebase(base);
        Ok(())
    }

    // ----- loops -----

    fn begin_loop(&mut self, stmt: u32, kind: LoopKind) {
        self.loops.push(LoopCtx {
            stmt,
            kind,
            saved_brk: self.st.brk,
            saved_ret: self.st.ret,
            saved_brk_ctl: self.st.brk_ctl.take(),
            saved_cont_ctl: self.st.cont_ctl.take(),
            live_entry: self.st.live,
            iter_live: self.st.live,
            depth: self.frames.len(),
        });
        self.st.brk = Cond::Never;
        self.st.ret = Cond::Never;
    }

    /// Fails when `n` more iterations would pass the limit.
    fn check_iterations(&self, cx: &Cx<'_>, n: u128, span: &Span, what: &str) -> R<()> {
        if u128::from(self.iters) + n > u128::from(self.limit) {
            return Err(error(
                cx,
                RTL0209,
                span,
                format!(
                    "the procedure unrolls more than {} loop iterations (`frontend.unroll_limit`); this {what} adds {n} to {}",
                    self.limit, self.iters
                ),
            ));
        }
        Ok(())
    }

    fn iterate(&mut self, cx: &Cx<'_>, body: u32, span: &Span) -> R<()> {
        self.check_iterations(cx, 1, span, "iteration")?;
        self.iters += 1;
        let live = self.st.live;
        if let Some(ctx) = self.loops.last_mut() {
            ctx.iter_live = live;
        }
        self.tasks.push(Task::LoopIterEnd);
        self.tasks.push(Task::Stmt(body));
        Ok(())
    }

    /// The truth of the condition `e` of a loop as ops that are not a constant. With `subst`
    /// (a bounded loop) the known constants stand for the reads of their variables: the value
    /// only matters on the live paths, where the constants hold, because the result is
    /// combined with `live` by `and`.
    fn lowered_cond(&mut self, cx: &mut Cx<'_>, e: u32, subst: bool) -> R<Cond> {
        self.set_known(cx, &[e])?;
        let v = {
            let mut env = self.env();
            env.subst = subst;
            expr(cx, &mut env, e)
        };
        cx.known.clear();
        let v = v?;
        let span = expr_span(expr_node(cx, e)?);
        let t = truth_value(cx, v, &span)?;
        Ok(Cond::of(cx, t))
    }

    /// Whether the loop goes on, from its condition `e`. A constant condition decides. A
    /// condition that is not constant but has a static bound (see [`loop_bound`]) is a break
    /// at the top of the iteration: the paths where it is false leave the loop with the
    /// constants they have, the others go on, and the loop ends where the static part of the
    /// condition is false (IEEE 1800-2023 12.7.1; the iterations past the dynamic end do
    /// nothing, also not to the loop variables). A loop with no static bound is `RTL0210`.
    fn loop_condition(&mut self, cx: &mut Cx<'_>, e: u32) -> R<bool> {
        self.set_known(cx, &[e])?;
        self.set_known_fields(cx, &[e])?;
        let known = kval(cx, e);
        let bound = match &known {
            Ok(None) => loop_bound(cx, e),
            _ => Ok(LoopBound::Bounded),
        };
        cx.known.clear();
        cx.known_expr.clear();
        if let Some(k) = known? {
            return Ok(k.bits != 0);
        }
        let bound = bound?;
        if bound == LoopBound::Over {
            return Ok(false);
        }
        let c = self.lowered_cond(cx, e, bound == LoopBound::Bounded)?;
        match c {
            Cond::Always => Ok(true),
            Cond::Never => Ok(false),
            Cond::Val(_) if bound == LoopBound::Bounded => {
                // The paths where the condition is false leave the loop: they are in `live`
                // before this and not after it, so `brk` (the paths of `break`) needs no
                // change and only their constants are kept.
                let span = expr_span(expr_node(cx, e)?);
                let live = self.st.live;
                let snap = Some(self.st.ctl.fork());
                self.st.brk_ctl = meet_opt(self.st.brk_ctl.take(), snap);
                self.st.live = live.and(c, cx, &span)?;
                Ok(true)
            }
            Cond::Val(_) => {
                let span = expr_span(expr_node(cx, e)?);
                let which = self
                    .loops
                    .last()
                    .and_then(|l| stmt_at(cx, l.stmt).ok())
                    .map_or("loop", |s| match s {
                        Stmt::For { .. } => "`for` loop",
                        Stmt::While { .. } => "`while` loop",
                        _ => "`do while` loop",
                    });
                Err(error(
                    cx,
                    RTL0210,
                    &span,
                    format!(
                        "the condition of this {which} is not a constant after constant propagation"
                    ),
                ))
            }
        }
    }

    fn loop_top(&mut self, cx: &mut Cx<'_>) -> R<()> {
        if self.st.live == Cond::Never {
            self.tasks.push(Task::LoopExit);
            return Ok(());
        }
        let Some(ctx) = self.loops.last_mut() else {
            return Ok(());
        };
        let stmt = ctx.stmt;
        let node = stmt_at(cx, stmt)?;
        let span = stmt_span(node);
        match (&mut ctx.kind, node) {
            (LoopKind::For, Stmt::For { cond, body, .. }) => match cond {
                None => self.iterate(cx, *body, &span),
                Some(c) => self.eval(cx, vec![*c], Sink::LoopCond),
            },
            (LoopKind::While, Stmt::While { cond, .. }) => {
                self.eval(cx, vec![*cond], Sink::LoopCond)
            }
            (LoopKind::DoWhile, Stmt::DoWhile { body, .. }) => self.iterate(cx, *body, &span),
            (LoopKind::Repeat(n), Stmt::Repeat { body, .. }) => {
                if *n == 0 {
                    self.tasks.push(Task::LoopExit);
                    Ok(())
                } else {
                    *n -= 1;
                    self.iterate(cx, *body, &span)
                }
            }
            (
                LoopKind::Foreach {
                    dims,
                    vars,
                    total,
                    k,
                },
                Stmt::Foreach { body, .. },
            ) => {
                if *k >= *total {
                    self.tasks.push(Task::LoopExit);
                    return Ok(());
                }
                // The last dimension runs fastest.
                let mut rest = *k;
                *k += 1;
                let mut idx: Vec<i64> = vec![0; dims.len()];
                for j in (0..dims.len()).rev() {
                    let (l, r) = dims[j];
                    let count = (i64::from(l) - i64::from(r)).unsigned_abs() + 1;
                    let at = i64::try_from(rest % count).unwrap_or(0);
                    rest /= count;
                    let step = if l <= r { 1 } else { -1 };
                    idx[j] = i64::from(l) + step * at;
                }
                let vars = vars.clone();
                let body = *body;
                for (j, v) in vars.iter().enumerate() {
                    if let Some(var) = v {
                        let w = self.var_width(cx, *var)?;
                        let c = const_value(cx, w, i128::from(idx[j]).cast_unsigned(), &span)?;
                        self.write(cx, false, *var, (0, w), c, Cond::Always, &span)?;
                    }
                }
                self.iterate(cx, body, &span)
            }
            _ => Ok(()),
        }
    }

    fn loop_iter_end(&mut self, cx: &mut Cx<'_>) -> R<()> {
        let span = cx.md.span;
        let Some(ctx) = self.loops.last() else {
            return Ok(());
        };
        // The paths of the next iteration: those that began this one, less the ones that
        // broke or returned. The paths that went to the end through a `continue` are among
        // them.
        let mut live = ctx.iter_live;
        for gone in [self.st.brk, self.st.ret] {
            if gone != Cond::Never {
                let not = gone.not(cx, &span)?;
                live = live.and(not, cx, &span)?;
            }
        }
        self.st.live = live;
        if let Some(c) = self.st.cont_ctl.take() {
            self.st.ctl = self.st.ctl.meet(&c);
        }
        let Some(ctx) = self.loops.last() else {
            return Ok(());
        };
        match (&ctx.kind, stmt_at(cx, ctx.stmt)?) {
            (LoopKind::For, Stmt::For { step, .. }) => {
                self.tasks.push(Task::LoopTop);
                for e in step.iter().rev() {
                    self.eval(cx, vec![*e], Sink::Discard)?;
                }
                Ok(())
            }
            (LoopKind::DoWhile, Stmt::DoWhile { cond, .. }) => {
                if self.st.live == Cond::Never {
                    self.tasks.push(Task::LoopExit);
                    Ok(())
                } else {
                    self.eval(cx, vec![*cond], Sink::DoCond)
                }
            }
            _ => {
                self.tasks.push(Task::LoopTop);
                Ok(())
            }
        }
    }

    /// The dimensions that a `foreach` iterates (unpacked outermost first, then packed outermost
    /// first, IEEE 1800-2023 12.7.3), and the number of iterations.
    fn foreach_dims(
        cx: &Cx<'_>,
        array: u32,
        vars: usize,
        span: &Span,
    ) -> R<(Vec<(i32, i32)>, u128)> {
        let mut dims: Vec<(i32, i32)> = Vec::new();
        let mut t = expr_ty(expr_node(cx, array)?);
        while let Some(Type::Array { elem, left, right }) = cx.ex.types.get(t as usize) {
            dims.push((*left, *right));
            t = *elem;
        }
        if let Some(Type::Bits { packed, .. }) = cx.ex.types.get(t as usize) {
            for &[left, right] in packed {
                dims.push((left, right));
            }
        }
        if dims.is_empty() || vars > dims.len() {
            return Err(error(
                cx,
                RTL0236,
                span,
                format!(
                    "this `foreach` has {vars} loop variables and its array has {} dimensions",
                    dims.len()
                ),
            ));
        }
        dims.truncate(vars);
        let total = dims.iter().fold(1u128, |p, (l, r)| {
            p.saturating_mul(u128::from(
                (i64::from(*l) - i64::from(*r)).unsigned_abs() + 1,
            ))
        });
        Ok((dims, total))
    }
}

/// An `if` chain: the conditions, the bodies, the last else, the check and the span.
type Chain = (Vec<u32>, Vec<u32>, Option<u32>, Check, Span);

/// The `if` chain that starts at `s`: `else if` with no check of its own joins the chain.
fn chain(cx: &Cx<'_>, s: u32) -> R<Chain> {
    let Stmt::If {
        cond,
        then_,
        else_,
        check,
        span,
    } = stmt_at(cx, s)?
    else {
        return Err(Diagnostic::new(RTL0252, "the statement is not an if"));
    };
    let (mut conds, mut bodies) = (vec![*cond], vec![*then_]);
    let mut tail = *else_;
    while let Some(t) = tail {
        match stmt_at(cx, t)? {
            Stmt::If {
                cond,
                then_,
                else_,
                check: Check::None,
                ..
            } => {
                conds.push(*cond);
                bodies.push(*then_);
                tail = *else_;
            }
            _ => break,
        }
    }
    Ok((conds, bodies, tail, *check, *span))
}

/// The signed offset `offset` plus the constant `k`, in the width of `offset`.
fn offset_plus(cx: &mut Cx<'_>, offset: ValueId, k: i128, span: &Span) -> R<ValueId> {
    if k == 0 {
        return Ok(offset);
    }
    let ow = value_width(cx, offset);
    let mask = if ow >= 128 {
        u128::MAX
    } else {
        (1u128 << ow) - 1
    };
    let c = const_value(cx, ow, k.cast_unsigned() & mask, span)?;
    emit_op(
        cx,
        OpSpec::Nary {
            kind: OpKind::Add,
            args: &[offset, c],
        },
        span,
    )
}

/// A write of the `width` bits of `value` at the computed offset `offset` (signed, from the
/// start of the value that the bits `[rlo, rhi)` are of) into those bits: for each bit of the
/// region the bit of the value that it takes and the paths on which it is written. The cost is
/// the bits of the region times the offsets that can reach one of them; above
/// `MAX_DYNAMIC_OPS` it is `RTL0237`. The one plan of `Exec::modified` and of the write of a part
/// of a memory row.
fn window_plan(
    cx: &mut Cx<'_>,
    var: u32,
    (rlo, rhi): (u32, u32),
    (offset, width, extents): (ValueId, u32, &[Extent]),
    value: ValueId,
    span: &Span,
) -> R<Vec<(ValueId, Cond)>> {
    let total = rhi - rlo;
    let ow = value_width(cx, offset);
    let first_p = i128::from(rlo) + 1 - i128::from(width);
    let n_pos = total + width - 1;
    let rows = reachable(cx, offset, (first_p, i128::from(rhi) - 1), n_pos);
    let cands_per_bit = rows.as_ref().map_or(u64::from(width), |r| {
        u64::try_from(r.len())
            .unwrap_or(u64::MAX)
            .min(u64::from(width))
    });
    let ops = u64::from(total) * cands_per_bit;
    if ops > MAX_DYNAMIC_OPS {
        return Err(error(
            cx,
            RTL0237,
            span,
            format!(
                "a write to `{}` with a computed index needs {ops} ops, above the limit of {MAX_DYNAMIC_OPS}",
                var_at(cx, var)?.name
            ),
        ));
    }
    let eq = candidates(cx, (offset, ow), rows.as_deref(), (first_p, n_pos), span)?;
    bit_plan(cx, &eq, (width, total), extents, value, span)
}

/// Writes bit by bit: bit `b` of `var` takes `bits[b].0` on the paths where `base` and
/// `bits[b].1` hold. One pass over the segments that the variable has.
/// The value and the paths of each bit of the region of `total` bits that a write of `width` bits
/// at a computed offset covers (`eq` holds the compare of the offset with each candidate, `None`
/// for a candidate that cannot be reached): bit `b` takes bit `b - p` of the value where the
/// offset is `p`, and bit `j` of the value only where it is inside every extent.
///
/// # Errors
/// The errors of the ops.
fn bit_plan(
    cx: &mut Cx<'_>,
    eq: &[Option<ValueId>],
    (width, total): (u32, u32),
    extents: &[Extent],
    value: ValueId,
    span: &Span,
) -> R<Vec<(ValueId, Cond)>> {
    let mut vbit: Vec<ValueId> = Vec::with_capacity(width as usize);
    for j in 0..width {
        vbit.push(extract_value(cx, value, j, 1, span)?);
    }
    // Where bit `j` of the value is inside every value that the window is clipped at.
    let inside = window_inside(cx, extents, width, span)?;
    let mut per_bit: Vec<(ValueId, Cond)> = Vec::with_capacity(total as usize);
    for b in 0..total {
        // Bit `j` of the value goes to bit `b` when the offset is `b - j`; an offset that
        // cannot be reached is no candidate.
        let cands: Vec<(u32, ValueId)> = (0..width)
            .map(|j| b + width - 1 - j)
            .filter_map(|k| eq[k as usize].map(|e| (k, e)))
            .collect();
        let at = |k: u32| (b + width - 1 - k) as usize;
        let Some(&(k0, _)) = cands.last() else {
            per_bit.push((vbit[0], Cond::Never));
            continue;
        };
        let mut val = vbit[at(k0)];
        for (k, e) in cands.iter().rev().skip(1) {
            val = emit_op(
                cx,
                OpSpec::Mux {
                    sel: *e,
                    t: vbit[at(*k)],
                    f: val,
                },
                span,
            )?;
        }
        let hit = if inside.is_empty() {
            if let [(_, one)] = cands.as_slice() {
                Cond::Val(*one)
            } else {
                let terms: Vec<ValueId> = cands.iter().map(|(_, e)| *e).collect();
                Cond::Val(emit_op(
                    cx,
                    OpSpec::Nary {
                        kind: OpKind::Or,
                        args: &terms,
                    },
                    span,
                )?)
            }
        } else {
            // The offset is one of the candidates, and bit `j` counts only where it is
            // inside; the candidates are exclusive, so the terms are `or`ed.
            let mut hit = Cond::Never;
            for (k, e) in &cands {
                let term = Cond::Val(*e).and(inside[at(*k)], cx, span)?;
                hit = hit.or(term, cx, span)?;
            }
            hit
        };
        per_bit.push((val, hit));
    }
    Ok(per_bit)
}

/// A level of an element write with a computed position: the position, the number of elements and
/// the bits of one.
type Place = (ValueId, u32, u32);

/// `old` with bits `[at, at + len)` replaced by `new`.
fn splice(
    cx: &mut Cx<'_>,
    old: ValueId,
    (at, len): (u32, u32),
    new: ValueId,
    span: &Span,
) -> R<ValueId> {
    let w = value_width(cx, old);
    let mut parts: Vec<ValueId> = Vec::with_capacity(3);
    if at + len < w {
        parts.push(extract_value(cx, old, at + len, w - at - len, span)?);
    }
    parts.push(new);
    if at > 0 {
        parts.push(extract_value(cx, old, 0, at, span)?);
    }
    match parts.as_slice() {
        [one] => Ok(*one),
        _ => emit_op(
            cx,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &parts,
            },
            span,
        ),
    }
}

fn write_bits(
    cx: &mut Cx<'_>,
    map: &mut super::state::VarMap,
    var: u32,
    start: u32,
    bits: &[(ValueId, Cond)],
    base: Cond,
    span: &Span,
) -> R<()> {
    let old = map.segs(var);
    let mut out: Vec<Seg> = Vec::with_capacity(bits.len());
    // Bits below the ones written stay.
    for s in &old {
        if s.lo < start {
            let hi = s.hi.min(start);
            out.push(Seg {
                lo: s.lo,
                hi,
                value: extract_value(cx, s.value, 0, hi - s.lo, span)?,
                asg: s.asg,
            });
        }
    }
    let mut at = 0usize;
    for (b, (val, g)) in (start..).zip(bits) {
        while at < old.len() && old[at].hi <= b {
            at += 1;
        }
        let o = old.get(at).filter(|s| s.lo <= b);
        let guard = base.and(*g, cx, span)?;
        let keep = match o {
            Some(s) => Some(Seg {
                lo: b,
                hi: b + 1,
                value: extract_value(cx, s.value, b - s.lo, 1, span)?,
                asg: s.asg,
            }),
            None => None,
        };
        let seg = match (guard, keep) {
            (Cond::Never, k) => k,
            (Cond::Always, _) => Some(Seg {
                lo: b,
                hi: b + 1,
                value: *val,
                asg: Cond::Always,
            }),
            (Cond::Val(gv), Some(k)) => Some(Seg {
                lo: b,
                hi: b + 1,
                value: emit_op(
                    cx,
                    OpSpec::Mux {
                        sel: gv,
                        t: *val,
                        f: k.value,
                    },
                    span,
                )?,
                asg: k.asg.or(guard, cx, span)?,
            }),
            (Cond::Val(_), None) => Some(Seg {
                lo: b,
                hi: b + 1,
                value: *val,
                asg: guard,
            }),
        };
        if let Some(s) = seg {
            out.push(s);
        }
    }
    // Bits above the ones written stay.
    let width = start.saturating_add(u32::try_from(bits.len()).unwrap_or(u32::MAX));
    for s in &old {
        if s.hi > width {
            let lo = s.lo.max(width);
            out.push(Seg {
                lo,
                hi: s.hi,
                value: extract_value(cx, s.value, lo - s.lo, s.hi - lo, span)?,
                asg: s.asg,
            });
        }
    }
    let new = glue(cx, out, span)?;
    map.splice(var, &old, new);
    Ok(())
}

/// Joins adjacent segments that are assigned on the same paths into one segment with a
/// `concat`, so that a write of many bits is a few segments.
fn glue(cx: &mut Cx<'_>, segs: Vec<Seg>, span: &Span) -> R<Vec<Seg>> {
    let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
    let mut run: Vec<Seg> = Vec::new();
    let flush = |cx: &mut Cx<'_>, run: &mut Vec<Seg>, out: &mut Vec<Seg>| -> R<()> {
        match run.as_slice() {
            [] => {}
            [one] => out.push(*one),
            many => {
                let parts: Vec<ValueId> = many.iter().rev().map(|s| s.value).collect();
                let value = emit_op(
                    cx,
                    OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: &parts,
                    },
                    span,
                )?;
                out.push(Seg {
                    lo: many[0].lo,
                    hi: many[many.len() - 1].hi,
                    value,
                    asg: many[0].asg,
                });
            }
        }
        run.clear();
        Ok(())
    };
    for s in segs {
        let joins = run.last().is_some_and(|l| l.hi == s.lo && l.asg == s.asg);
        if !joins {
            flush(cx, &mut run, &mut out)?;
        }
        run.push(s);
    }
    flush(cx, &mut run, &mut out)?;
    Ok(out)
}

/// Lowers expression `e`, which may hold calls and assignments, as the value of a continuous
/// context: the subroutines that it calls may write their own variables only.
///
/// # Errors
/// The errors of the statements of the subroutines, `RTL0234` for a write to a variable that is
/// not the subroutine's own, and the errors of the expression.
pub(crate) fn value(cx: &mut Cx<'_>, ext: &mut dyn Reads, layouts: &Layouts, e: u32) -> R<ValueId> {
    let limit = cx.opts.unroll_limit;
    let mut ex = Exec::new(ext, layouts, limit, true);
    ex.eval(cx, vec![e], Sink::Value)?;
    ex.drain(cx)?;
    let v = ex.out.take();
    let done = ex.finish();
    cx.fold.peak_run(done.iters, done.calls);
    super::proc::undefined_reads(cx, &done.undef);
    super::proc::outside_writes(cx, &done.outside_writes, &done.partial_writes);
    v.ok_or_else(|| Diagnostic::new(RTL0252, "the expression gave no value"))
}
