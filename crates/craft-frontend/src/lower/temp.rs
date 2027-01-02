//! Temporaries that several plain `always` procedures share.
//!
//! A variable that two procedures write is `RTL0202`, because the lowering gives every bit one
//! driver. The standard allows several procedural writers of a variable (IEEE 1800-2023 6.5,
//! printed page 90), restricts them only for `always_comb` (9.2.2.2, page 222), `always_latch`
//! (9.2.2.3, page 223) and `always_ff` (9.2.2.4, pages 223 and 224), and says that `always @*`
//! lacks that restriction (9.2.2.2.2, page 223). The general purpose `always` (9.2.2.1,
//! page 221) has no such restriction either, so the rule below covers every plain `always`,
//! with or without an event list, and not only `always @*`.
//!
//! A procedure without time control may run to completion as one event: one schedule that
//! the standard allows (4.7, page 69), with the statements of a block in source order (4.6 a),
//! page 69). Under that schedule a variable that a procedure assigns completely before it
//! reads it is private to the procedure: no other procedure sees a value that it leaves
//! behind. The variable is a temporary of each writer (`integer i;` as a loop counter in
//! several `always` blocks) and no driver. The lowering picks that schedule.
//!
//! A variable is a temporary when all of these hold:
//!
//! - at least two procedures write it, and every writer is a plain `always` (not `always_comb`,
//!   `always_latch`, `always_ff`) that classifies without error;
//! - all its writes are blocking;
//! - on every path of every writer, each read comes after a write of the whole variable, in the
//!   statements and in the subroutines that they call, and the event list does not name it;
//! - nothing else names it, in the subroutines that they call either: no continuous
//!   assignment, port, instance connection or initial value expression, and no procedure that
//!   does not write it.
//!
//! A variable that fails any condition keeps its drivers, so the conflict is `RTL0202`. The
//! analysis is conservative: a write that is not a plain reference to the variable, a write
//! inside a subroutine and a write in a loop body do not count as the whole write for the
//! statements that follow. When it cannot finish (`RTL0251`) the variables that the procedure
//! names keep their drivers.

#![allow(
    clippy::many_single_char_names,
    reason = "a statement s, an item k and an expression e, as in the exchange"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;

use super::expr::support::{expr_kids, expr_node};
use super::proc::{ProcUnit, stmt_at};
use super::{Cx, file_path, location};
use crate::codes::RTL0251;
use crate::exchange::model::{Expr, Proc, Span, Stmt, Timing, VarKind};

type Def = BTreeSet<u32>;

/// The most steps that the analysis of one procedure takes (proposed). A step is a statement
/// or an expression node, and a call walks the body of the subroutine again. The lowering
/// inlines at most `frontend.unroll_limit` calls (65536) per procedure, so the bound lets each
/// inlined call cost 64 steps; the corpus has no procedure that comes near it.
const BUDGET: u32 = 1 << 22;

/// Why the analysis of a procedure stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// More than `BUDGET` steps.
    Budget,
    /// A subroutine calls itself, directly or through others.
    Recursion,
    /// A node of the exchange is missing.
    Malformed,
}

impl Stop {
    fn name(self) -> &'static str {
        match self {
            Stop::Budget => "budget",
            Stop::Recursion => "recursion",
            Stop::Malformed => "malformed",
        }
    }

    fn why(self) -> String {
        match self {
            Stop::Budget => format!("it needs more than {BUDGET} steps (proposed limit)"),
            Stop::Recursion => "a subroutine that it calls calls itself".to_owned(),
            Stop::Malformed => "a node of the exchange is missing".to_owned(),
        }
    }
}

/// Takes the temporaries out of the writes of the procedures `units` (one per procedure of
/// `procs`), so that they are no drivers.
pub(crate) fn share(cx: &mut Cx<'_>, procs: &[Proc], units: &mut [ProcUnit]) {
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
    let mut cands: BTreeSet<u32> = writers
        .iter()
        .filter(|(var, ws)| {
            ws.len() >= 2
                && cx
                    .md
                    .vars
                    .get(**var as usize)
                    .is_some_and(|v| v.kind == VarKind::Variable)
                && ws.iter().all(|i| units.get(*i).is_some_and(|u| u.plain))
        })
        .map(|(var, _)| *var)
        .collect();
    if cands.is_empty() {
        return;
    }
    match outside(cx) {
        Ok(out) => cands.retain(|v| !out.contains(v)),
        Err(_) => return,
    }
    let mut notes: Vec<(u32, Span, Stop)> = Vec::new();
    for (i, p) in procs.iter().enumerate() {
        if cands.is_empty() {
            break;
        }
        let events: Vec<u32> = match &p.timing {
            Timing::Events { events } => events.iter().map(|e| e.expr).collect(),
            _ => Vec::new(),
        };
        let (Ok(named), Ok(in_events)) = (names(cx, &[], &[p.body]), names(cx, &events, &[]))
        else {
            cands.clear();
            break;
        };
        for v in named.iter().chain(&in_events) {
            let is_writer = writers.get(v).is_some_and(|ws| ws.contains(&i));
            if in_events.contains(v) || !is_writer {
                // An event list is a read before any write, and a procedure that does not write
                // the variable is another user of it.
                cands.remove(v);
            }
        }
        let mine: BTreeSet<u32> = named.intersection(&cands).copied().collect();
        if mine.is_empty() {
            continue;
        }
        let mut flow = Flow::new(cx, &mine);
        match flow.run(p.body) {
            Ok(()) => {
                for v in &flow.bad {
                    cands.remove(v);
                }
            }
            Err(stop) => {
                for v in mine {
                    cands.remove(&v);
                    notes.push((v, p.span, stop));
                }
            }
        }
    }
    tell(cx, notes);
    if cands.is_empty() {
        return;
    }
    for u in units.iter_mut() {
        if let Ok(list) = &mut u.written {
            list.retain(|w| !cands.contains(&w.var));
        }
    }
}

/// One note `RTL0251` per variable whose check stopped.
fn tell(cx: &mut Cx<'_>, notes: Vec<(u32, Span, Stop)>) {
    let mut told: BTreeSet<u32> = BTreeSet::new();
    for (var, span, stop) in notes {
        if !told.insert(var) {
            continue;
        }
        let name = cx
            .md
            .vars
            .get(var as usize)
            .map_or("?", |v| v.name.as_str())
            .to_owned();
        let d = Diagnostic::new(
            RTL0251,
            format!(
                "`{name}` is written by several plain `always` procedures and keeps its drivers: the check that each assigns it before it reads it stopped in the procedure at {}:{}..{}, because {}",
                file_path(cx.ex, &span),
                span.start,
                span.end,
                stop.why()
            ),
        )
        .at(location(cx.ex, &span))
        .with_payload(serde_json::json!({ "variable": name, "reason": stop.name() }));
        cx.diags.push(d);
    }
}

/// The variables that something other than a procedure names, in the subroutines that it calls
/// as well: continuous assignments, ports, instance connections and initial values.
fn outside(cx: &Cx<'_>) -> Result<BTreeSet<u32>, Stop> {
    let mut roots: Vec<u32> = Vec::new();
    for a in &cx.md.assigns {
        roots.extend([a.lhs, a.rhs]);
    }
    for i in &cx.md.insts {
        roots.extend(i.conns.iter().flatten().copied());
    }
    roots.extend(cx.md.vars.iter().filter_map(|v| v.init));
    let mut out = names(cx, &roots, &[])?;
    out.extend(cx.md.ports.iter().map(|p| p.var));
    Ok(out)
}

/// Every variable that the expressions `exprs` and the statements `stmts` name, in the
/// subroutines that they call as well. Each statement and each subroutine is walked once.
fn names(cx: &Cx<'_>, exprs: &[u32], stmts: &[u32]) -> Result<BTreeSet<u32>, Stop> {
    let mut out = BTreeSet::new();
    let mut es: Vec<u32> = exprs.to_vec();
    let mut ss: Vec<u32> = stmts.to_vec();
    let mut seen_stmts: BTreeSet<u32> = BTreeSet::new();
    let mut seen_subs: BTreeSet<u32> = BTreeSet::new();
    loop {
        if let Some(i) = es.pop() {
            let e = expr_node(cx, i).map_err(|_| Stop::Malformed)?;
            match e {
                Expr::Ref { var, .. } => {
                    out.insert(*var);
                }
                Expr::Call { sub, .. } => {
                    if seen_subs.insert(*sub)
                        && let Some(sd) = cx.md.subs.get(*sub as usize)
                    {
                        ss.push(sd.body);
                    }
                }
                _ => {}
            }
            es.extend(expr_kids(cx, e));
            continue;
        }
        let Some(s) = ss.pop() else { break };
        if !seen_stmts.insert(s) {
            continue;
        }
        match stmt_at(cx, s).map_err(|_| Stop::Malformed)? {
            Stmt::Empty { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Unsupported { .. } => {}
            Stmt::Block { items, .. } => ss.extend(items),
            Stmt::Expr { e, .. } => es.push(*e),
            Stmt::Local { init, .. } => es.extend(init),
            Stmt::Return { e, .. } => es.extend(e),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                es.push(*cond);
                ss.push(*then_);
                ss.extend(else_);
            }
            Stmt::Case {
                sel,
                items,
                default,
                ..
            } => {
                es.push(*sel);
                for it in items {
                    es.extend(it.matches.iter().copied());
                    for r in &it.ranges {
                        es.extend(r.lo);
                        es.extend(r.hi);
                    }
                    ss.push(it.body);
                }
                ss.extend(default);
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                ss.extend(init);
                es.extend(cond);
                es.extend(step);
                ss.push(*body);
            }
            Stmt::Repeat { count, body, .. } => {
                es.push(*count);
                ss.push(*body);
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                es.push(*cond);
                ss.push(*body);
            }
            Stmt::Foreach { array, body, .. } => {
                es.push(*array);
                ss.push(*body);
            }
        }
    }
    Ok(out)
}

/// One step of the walk. The walk keeps its own stack: the nesting of the statements and of the
/// calls never reaches the call stack.
enum Task {
    Stmt(u32),
    /// Reads of an expression are checked against the variables written so far.
    Expr(u32),
    /// The whole writes of an expression join the written variables.
    Adds(Vec<u32>),
    /// The body of a subroutine, with the written variables of the call.
    Call(u32),
    EndCall,
    /// After the condition of an `if`: the `then` and the `else` statements.
    IfThen(u32, Option<u32>),
    IfElse(Option<u32>),
    IfEnd,
    /// After the selector of case statement `s`.
    CaseBegin(u32),
    /// Item `k` of case statement `s`, and the default as item `items.len()`.
    CaseItem(u32, usize),
    CaseAfter(u32, usize),
    CaseEnd,
    /// A loop body that may run zero times, and the expressions that follow each iteration
    /// (the step of a `for`, the condition of a `do while`).
    Loop(u32, Vec<u32>),
    LoopPost(Vec<u32>),
    /// Back to the variables written before a loop or a call.
    Restore,
}

/// The state of a `case` statement being walked.
struct CaseFrame {
    /// The variables written before the branches.
    pre: Def,
    /// The variables written on every branch so far.
    acc: Option<Def>,
}

/// The walk of one procedure: which candidates are read before they are written, or written by
/// a nonblocking assignment.
struct Flow<'a, 'm> {
    cx: &'a Cx<'m>,
    cands: &'a BTreeSet<u32>,
    /// Candidates that fail.
    bad: BTreeSet<u32>,
    budget: u32,
    /// The variables that are written on every path to the statement being walked.
    def: Def,
    tasks: Vec<Task>,
    /// The variables written before an `if`, a loop or a call, and the then branch of an `if`
    /// that waits for its else branch.
    saved: Vec<Def>,
    /// The variables written at each `continue` of the loops being walked.
    loops: Vec<Option<Def>>,
    cases: Vec<CaseFrame>,
    /// The subroutines that are being walked, to stop at a recursion.
    active: Vec<u32>,
}

fn meet(a: &Def, b: &Def) -> Def {
    a.intersection(b).copied().collect()
}

impl<'a, 'm> Flow<'a, 'm> {
    fn new(cx: &'a Cx<'m>, cands: &'a BTreeSet<u32>) -> Flow<'a, 'm> {
        Flow {
            cx,
            cands,
            bad: BTreeSet::new(),
            budget: BUDGET,
            def: Def::new(),
            tasks: Vec::new(),
            saved: Vec::new(),
            loops: Vec::new(),
            cases: Vec::new(),
            active: Vec::new(),
        }
    }

    fn spend(&mut self) -> Result<(), Stop> {
        self.budget = self.budget.checked_sub(1).ok_or(Stop::Budget)?;
        Ok(())
    }

    fn pop_saved(&mut self) -> Result<Def, Stop> {
        self.saved.pop().ok_or(Stop::Malformed)
    }

    /// Walks the statements under `body`.
    fn run(&mut self, body: u32) -> Result<(), Stop> {
        self.tasks.push(Task::Stmt(body));
        while let Some(t) = self.tasks.pop() {
            self.spend()?;
            self.step(t)?;
        }
        Ok(())
    }

    fn step(&mut self, t: Task) -> Result<(), Stop> {
        match t {
            Task::Stmt(s) => self.stmt(s)?,
            Task::Expr(e) => {
                let (adds, calls) = self.scan(e)?;
                if !adds.is_empty() {
                    self.tasks.push(Task::Adds(adds));
                }
                // The calls see the variables written before the expression.
                self.tasks.extend(calls.into_iter().rev().map(Task::Call));
            }
            Task::Adds(adds) => self.def.extend(adds),
            Task::Call(sub) => {
                if self.active.contains(&sub) {
                    return Err(Stop::Recursion);
                }
                if let Some(sd) = self.cx.md.subs.get(sub as usize) {
                    self.active.push(sub);
                    self.saved.push(self.def.clone());
                    self.tasks.push(Task::EndCall);
                    self.tasks.push(Task::Stmt(sd.body));
                }
            }
            Task::EndCall => {
                self.def = self.pop_saved()?;
                self.active.pop();
            }
            Task::IfThen(then_, else_) => {
                self.saved.push(self.def.clone());
                self.tasks.push(Task::IfElse(else_));
                self.tasks.push(Task::Stmt(then_));
            }
            Task::IfElse(else_) => {
                let before = self.pop_saved()?;
                let after_then = std::mem::replace(&mut self.def, before);
                self.saved.push(after_then);
                self.tasks.push(Task::IfEnd);
                self.tasks.extend(else_.map(Task::Stmt));
            }
            Task::IfEnd => {
                let after_then = self.pop_saved()?;
                self.def = meet(&self.def, &after_then);
            }
            Task::CaseBegin(s) => {
                self.cases.push(CaseFrame {
                    pre: self.def.clone(),
                    acc: None,
                });
                self.tasks.push(Task::CaseItem(s, 0));
            }
            Task::CaseItem(s, k) => self.case_item(s, k)?,
            Task::CaseAfter(s, k) => {
                let Some(f) = self.cases.last_mut() else {
                    return Err(Stop::Malformed);
                };
                f.acc = Some(match f.acc.take() {
                    Some(a) => meet(&a, &self.def),
                    None => self.def.clone(),
                });
                self.tasks.push(if k < self.items_of(s)? {
                    Task::CaseItem(s, k + 1)
                } else {
                    Task::CaseEnd
                });
            }
            Task::CaseEnd => {
                let f = self.cases.pop().ok_or(Stop::Malformed)?;
                self.def = f.acc.unwrap_or(f.pre);
            }
            Task::Loop(body, post) => {
                self.saved.push(self.def.clone());
                self.loops.push(None);
                self.tasks.push(Task::LoopPost(post));
                self.tasks.push(Task::Stmt(body));
            }
            Task::LoopPost(post) => {
                // The next iteration starts after the end of the body or after a `continue`.
                if let Some(Some(c)) = self.loops.pop() {
                    self.def = meet(&self.def, &c);
                }
                self.tasks.push(Task::Restore);
                self.tasks.extend(post.into_iter().rev().map(Task::Expr));
            }
            Task::Restore => self.def = self.pop_saved()?,
        }
        Ok(())
    }

    /// Checks the reads of expression `root` against the variables written so far. Returns the
    /// variables that it writes whole, and the subroutines that it calls.
    fn scan(&mut self, root: u32) -> Result<(Vec<u32>, Vec<u32>), Stop> {
        let mut adds: Vec<u32> = Vec::new();
        let mut calls: Vec<u32> = Vec::new();
        // The node, and for a write target whether it is still the whole variable.
        let mut stack: Vec<(u32, Option<bool>)> = vec![(root, None)];
        while let Some((i, target)) = stack.pop() {
            self.spend()?;
            let e = expr_node(self.cx, i).map_err(|_| Stop::Malformed)?;
            if let Some(whole) = target {
                // A target: a name is written, an index is read.
                match e {
                    Expr::Ref { var, .. } => {
                        if whole && self.cands.contains(var) {
                            adds.push(*var);
                        }
                    }
                    Expr::Conv { a, .. } => stack.push((*a, Some(whole))),
                    Expr::Concat { items, .. } => {
                        stack.extend(items.iter().map(|x| (*x, Some(whole))));
                    }
                    Expr::Index { base, index, .. }
                    | Expr::Part {
                        base, start: index, ..
                    } => {
                        stack.push((*index, None));
                        stack.push((*base, Some(false)));
                    }
                    Expr::Range { base, .. }
                    | Expr::Member { base, .. }
                    | Expr::Field { base, .. } => stack.push((*base, Some(false))),
                    _ => stack.push((i, None)),
                }
                continue;
            }
            match e {
                Expr::Ref { var, .. } => {
                    if self.cands.contains(var) && !self.def.contains(var) {
                        self.bad.insert(*var);
                    }
                }
                Expr::Assign {
                    lhs,
                    rhs,
                    nonblocking,
                    op,
                    ..
                } => {
                    stack.push((*rhs, None));
                    if *nonblocking {
                        // A nonblocking write is not a write before the reads that follow.
                        let named = names(self.cx, &[*lhs], &[])?;
                        self.bad.extend(named.intersection(self.cands));
                        stack.push((*lhs, Some(false)));
                    } else {
                        // A compound assignment reads its target.
                        stack.push((*lhs, if op.is_some() { None } else { Some(true) }));
                    }
                }
                Expr::Call { sub, args, .. } => {
                    stack.extend(args.iter().map(|a| (*a, None)));
                    calls.push(*sub);
                }
                other => stack.extend(expr_kids(self.cx, other).into_iter().map(|k| (k, None))),
            }
        }
        Ok((adds, calls))
    }

    fn items_of(&self, s: u32) -> Result<usize, Stop> {
        match stmt_at(self.cx, s).map_err(|_| Stop::Malformed)? {
            Stmt::Case { items, .. } => Ok(items.len()),
            _ => Err(Stop::Malformed),
        }
    }

    /// Starts branch `k` of case statement `s` from the variables written before the branches.
    fn case_item(&mut self, s: u32, k: usize) -> Result<(), Stop> {
        let Stmt::Case { items, default, .. } = stmt_at(self.cx, s).map_err(|_| Stop::Malformed)?
        else {
            return Err(Stop::Malformed);
        };
        let Some(f) = self.cases.last_mut() else {
            return Err(Stop::Malformed);
        };
        if let Some(it) = items.get(k) {
            self.def = f.pre.clone();
            self.tasks.push(Task::CaseAfter(s, k));
            self.tasks.push(Task::Stmt(it.body));
            let bounds = it.ranges.iter().flat_map(|r| r.lo.into_iter().chain(r.hi));
            self.tasks.extend(
                it.matches
                    .iter()
                    .copied()
                    .chain(bounds)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(Task::Expr),
            );
        } else if let Some(b) = default {
            self.def = f.pre.clone();
            self.tasks.push(Task::CaseAfter(s, k));
            self.tasks.push(Task::Stmt(*b));
        } else {
            // No branch matches: nothing is written.
            f.acc = Some(match f.acc.take() {
                Some(a) => meet(&a, &f.pre),
                None => f.pre.clone(),
            });
            self.tasks.push(Task::CaseEnd);
        }
        Ok(())
    }

    /// Schedules statement `s`. A statement that is ignored with a note (`$display`, `#delay`)
    /// does nothing here, as in the lowering; one that is an error construct fails the
    /// lowering before this runs.
    fn stmt(&mut self, s: u32) -> Result<(), Stop> {
        match stmt_at(self.cx, s).map_err(|_| Stop::Malformed)? {
            Stmt::Empty { .. } | Stmt::Break { .. } | Stmt::Unsupported { .. } => {}
            Stmt::Continue { .. } => {
                if let Some(top) = self.loops.last_mut() {
                    *top = Some(match top.take() {
                        Some(c) => meet(&c, &self.def),
                        None => self.def.clone(),
                    });
                }
            }
            Stmt::Block { items, .. } => {
                self.tasks
                    .extend(items.iter().rev().map(|i| Task::Stmt(*i)));
            }
            Stmt::Expr { e, .. } => self.tasks.push(Task::Expr(*e)),
            Stmt::Local { init, .. } => self.tasks.extend(init.map(Task::Expr)),
            Stmt::Return { e, .. } => self.tasks.extend(e.map(Task::Expr)),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                self.tasks.push(Task::IfThen(*then_, *else_));
                self.tasks.push(Task::Expr(*cond));
            }
            Stmt::Case { sel, .. } => {
                self.tasks.push(Task::CaseBegin(s));
                self.tasks.push(Task::Expr(*sel));
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                self.tasks.push(Task::Loop(*body, step.clone()));
                self.tasks.extend(cond.map(Task::Expr));
                self.tasks.extend(init.iter().rev().map(|i| Task::Stmt(*i)));
            }
            Stmt::Repeat { count, body, .. } => {
                self.tasks.push(Task::Loop(*body, Vec::new()));
                self.tasks.push(Task::Expr(*count));
            }
            Stmt::While { cond, body, .. } => {
                self.tasks.push(Task::Loop(*body, Vec::new()));
                self.tasks.push(Task::Expr(*cond));
            }
            Stmt::DoWhile { body, cond, .. } => {
                self.tasks.push(Task::Loop(*body, vec![*cond]));
            }
            Stmt::Foreach { array, body, .. } => {
                self.tasks.push(Task::Loop(*body, Vec::new()));
                self.tasks.push(Task::Expr(*array));
            }
        }
        Ok(())
    }
}
