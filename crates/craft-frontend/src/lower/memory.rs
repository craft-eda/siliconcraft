//! Memories: an unpacked array that only clocked processes write, element by element.
//!
//! An array variable is a memory (a `memory` op with `write_port` and `read_port` ops) when the
//! whole module uses it the way a memory is used:
//!
//! - it is a variable with no initial value, of one unpacked dimension of packed elements, and
//!   no port;
//! - every use of its name is an element select (`mem[i]`): no whole-array read or write, no
//!   slice, no `foreach`;
//! - every write is a nonblocking assignment to an element, or to a select of one element, in a
//!   procedure with one clock event (no asynchronous reset), and outside subroutines, continuous
//!   assignments and instance outputs; the writing procedures share one clock edge.
//!
//! Anything else stays an array register, written through `array_inject` (see `proc::ff`). The
//! test is syntactic and per module ([`plan`]), so it is the same for every elaboration of a
//! module, and it costs one walk over the nodes of the module.
//!
//! A write that the execution of a procedure meets is logged with the paths it is on
//! ([`PortLog`]; its enable is the path condition of its statement,
//! `State::pc`, set by each branch of a selection from the running "no earlier hit", so the work
//! is linear in the branches) and the procedure ends in
//! one `write_port` for each logged write, in source order: the later port has the higher
//! priority, so the later write wins. A write of a part of a row is a port with a mask. A read
//! is a `read_port`. The pass `memory_map` turns the memory into the register of array type that
//! the frontend emits for every other array, with the name of the memory, which is the name of
//! that register (`mem[0:3][7:0]`, `craft_word::array_name_of_flat`).

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_word::{OpSpec, SrcSpan, ValueId};

use super::array::Geom;
use super::expr::support::{emit_op, expr_node, fill, operands};
use super::proc::{single_clock, var_name};
use super::state::{Cond, PortLog};
use super::{Cx, file_path};
use crate::exchange::model::{Edge, Expr, Proc, Span, Stmt, Timing, Type, VarKind};

type R<T> = Result<T, Diagnostic>;

/// The clock edge of the writers of a memory: the edge and the signal bit.
type Key = (Edge, (u32, u32));

/// A memory of the module.
#[derive(Clone, Debug)]
pub(crate) struct Mem {
    /// The value of the `memory` op, the handle that the port ops name.
    pub handle: ValueId,
    /// The dimension of the array.
    pub(super) geom: Geom,
    /// The number of rows.
    pub rows: u32,
    /// The clock of the write ports: the one value of the first port, shared by the others.
    clk: Option<ValueId>,
    /// The priority of the next write port.
    priority: u32,
}

/// The memories of the module that is lowered, by variable.
#[derive(Clone, Debug, Default)]
pub(crate) struct Mems {
    by_var: BTreeMap<u32, Mem>,
}

impl Mems {
    /// The memory that variable `var` is, if it is one.
    pub(crate) fn get(&self, var: u32) -> Option<&Mem> {
        self.by_var.get(&var)
    }

    /// Whether variable `var` is a memory.
    pub(crate) fn has(&self, var: u32) -> bool {
        self.by_var.contains_key(&var)
    }
}

/// The memory that expression `e` names when it is the bare name of one.
pub(super) fn of_ref<'a>(cx: &'a Cx<'_>, e: u32) -> Option<(u32, &'a Mem)> {
    match expr_node(cx, e).ok()? {
        Expr::Ref { var, .. } => cx.mems.get(*var).map(|m| (*var, m)),
        _ => None,
    }
}

/// The statements of a body and the expressions they hold, without the bodies of subroutines.
fn roots_of(cx: &Cx<'_>, p: &Proc) -> R<Vec<u32>> {
    let mut out: Vec<u32> = Vec::new();
    if let Timing::Events { events } = &p.timing {
        out.extend(events.iter().map(|e| e.expr));
    }
    let mut stmts = vec![p.body];
    while let Some(s) = stmts.pop() {
        match super::proc::stmt_at(cx, s)? {
            Stmt::Empty { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Unsupported { .. } => {}
            Stmt::Block { items, .. } => stmts.extend(items),
            Stmt::Expr { e, .. } => out.push(*e),
            Stmt::Local { init, .. } => out.extend(init),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                out.push(*cond);
                stmts.push(*then_);
                stmts.extend(else_);
            }
            Stmt::Case {
                sel,
                items,
                default,
                ..
            } => {
                out.push(*sel);
                for it in items {
                    out.extend(it.matches.iter().copied());
                    for r in &it.ranges {
                        out.extend(r.lo);
                        out.extend(r.hi);
                    }
                    stmts.push(it.body);
                }
                stmts.extend(default);
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                stmts.extend(init);
                out.extend(cond);
                out.extend(step.iter().copied());
                stmts.push(*body);
            }
            Stmt::Repeat { count, body, .. } => {
                out.push(*count);
                stmts.push(*body);
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                out.push(*cond);
                stmts.push(*body);
            }
            Stmt::Foreach { array, body, .. } => {
                out.push(*array);
                stmts.push(*body);
            }
            Stmt::Return { e, .. } => out.extend(e),
        }
    }
    Ok(out)
}

/// The variables that the left side `lhs` writes through an element select, with whether each
/// select chain has the shape of a memory write: an element select of the bare name, then at
/// most one more select of the element. A left side that is a concatenation is its items. Every
/// other shape that names an array variable (the bare name, a slice) is a write of the whole
/// array, which the test of the bare names has refused already.
fn lvalue_vars(md: &crate::exchange::model::Module, lhs: u32) -> Vec<(u32, bool)> {
    let mut out = Vec::new();
    let mut stack = vec![lhs];
    while let Some(i) = stack.pop() {
        let Some(e) = usize::try_from(i).ok().and_then(|k| md.exprs.get(k)) else {
            continue;
        };
        if let Expr::Concat { items, .. } = e {
            stack.extend(items);
            continue;
        }
        // Walk down the selects to the name.
        let mut at = i;
        let mut depth = 0usize;
        let mut first: Option<&Expr> = None;
        // The select at the top of the chain: a select of whole elements of a packed array
        // (`mem[a][b]` with rows of several elements) is a second row level, which a memory
        // write has no port for.
        let mut wide_top = false;
        while let Some(n) = usize::try_from(at).ok().and_then(|k| md.exprs.get(k)) {
            match n {
                Expr::Index { base, elem, .. }
                | Expr::Range { base, elem, .. }
                | Expr::Part { base, elem, .. } => {
                    if depth == 0 {
                        wide_top = *elem > 1;
                    }
                    depth += 1;
                    first = Some(n);
                    at = *base;
                }
                Expr::Member { base, .. } | Expr::Field { base, .. } => {
                    depth += 3;
                    at = *base;
                }
                Expr::Ref { var, .. } => {
                    // `first` is the select next to the name: it must be the element select.
                    let shaped = depth <= 2
                        && matches!(first, Some(Expr::Index { .. }))
                        && !(depth == 2 && wide_top);
                    out.push((*var, shaped));
                    break;
                }
                _ => break,
            }
        }
    }
    out
}

/// The array variables that may be memories by their declaration: a variable with no initial
/// value and no port, of one unpacked dimension of packed elements that the Word IR holds.
fn candidates(cx: &Cx<'_>) -> BTreeSet<u32> {
    let md = cx.md;
    let ports: BTreeSet<u32> = md.ports.iter().map(|p| p.var).collect();
    let mut cand: BTreeSet<u32> = BTreeSet::new();
    for (i, v) in md.vars.iter().enumerate() {
        let var = u32::try_from(i).unwrap_or(u32::MAX);
        let Some(Type::Array { elem, left, right }) = cx.ex.types.get(v.ty as usize) else {
            continue;
        };
        let rows = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
        let fits = matches!(cx.ex.types.get(*elem as usize), Some(Type::Bits { .. }))
            && cx
                .layouts
                .storage(*elem)
                .and_then(|b| u32::try_from(b).ok())
                .zip(u32::try_from(rows).ok())
                .is_some_and(|(w, n)| w > 0 && craft_word::Ty::array(n, w).is_some());
        if v.kind == VarKind::Variable && v.init.is_none() && !ports.contains(&var) && fits {
            cand.insert(var);
        }
    }
    cand
}

/// The expressions that each procedure holds, without the bodies of subroutines.
fn held_by_procs(cx: &Cx<'_>) -> R<Vec<BTreeSet<u32>>> {
    let mut per_proc = Vec::with_capacity(cx.md.procs.len());
    for p in &cx.md.procs {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack = roots_of(cx, p)?;
        while let Some(i) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            stack.extend(operands(cx, expr_node(cx, i)?, false));
        }
        per_proc.push(seen);
    }
    Ok(per_proc)
}

/// The clock edge that every procedure of `procs` has as its one clock event, if they share one.
fn common_clock(cx: &Cx<'_>, procs: &BTreeSet<usize>) -> Option<Key> {
    let mut key: Option<Key> = None;
    for &i in procs {
        let k = single_clock(cx, &cx.md.procs[i])?;
        if key.is_some_and(|q| q != k) {
            return None;
        }
        key = Some(k);
    }
    key
}

/// The module's memories: the array variables that only clocked processes write element by
/// element, with the clock edge of their writers. In variable order.
///
/// The cost is linear in the nodes of the module: one walk of the nodes of each procedure
/// (`held_by_procs`), one map from a node to the procedures that hold it, and one look-up in
/// it for each assignment.
///
/// # Errors
/// `RTL0252` for an expression that is not in the module.
pub(super) fn plan(cx: &Cx<'_>) -> R<Vec<(u32, Key)>> {
    let md = cx.md;
    let mut cand = candidates(cx);
    if cand.is_empty() {
        return Ok(Vec::new());
    }
    // The nodes that are the base of an element select: the only place a name may be.
    let mut indexed: BTreeSet<u32> = BTreeSet::new();
    for e in &md.exprs {
        if let Expr::Index { base, .. } = e {
            indexed.insert(*base);
        }
    }
    for (k, e) in (0u32..).zip(&md.exprs) {
        if let Expr::Ref { var, .. } = e
            && !indexed.contains(&k)
        {
            cand.remove(var);
        }
    }
    // Writes. The left sides of the continuous assignments and of the outputs of instances and
    // subroutines are no memory writes.
    let not_written = |cand: &mut BTreeSet<u32>, lhs: u32| {
        for (var, _) in lvalue_vars(md, lhs) {
            cand.remove(&var);
        }
    };
    for a in &md.assigns {
        not_written(&mut cand, a.lhs);
    }
    for inst in &md.insts {
        let dirs: Option<Vec<crate::exchange::model::PortDir>> = inst
            .module
            .and_then(|m| cx.ex.modules.get(m as usize))
            .map(|m| m.ports.iter().map(|p| p.dir).collect());
        for (k, c) in inst.conns.iter().enumerate() {
            let Some(c) = c else { continue };
            let input = dirs
                .as_ref()
                .and_then(|d| d.get(k))
                .is_some_and(|d| *d == crate::exchange::model::PortDir::In);
            if !input {
                not_written(&mut cand, *c);
            }
        }
    }
    let mut owner: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
    // The procedures that hold each expression node, made once.
    let mut procs_of: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, held) in held_by_procs(cx)?.iter().enumerate() {
        for k in held {
            procs_of.entry(*k).or_default().push(i);
        }
    }
    for (k, e) in (0u32..).zip(&md.exprs) {
        match e {
            Expr::Assign {
                lhs,
                nonblocking,
                op,
                ..
            } => {
                let vars = lvalue_vars(md, *lhs);
                let in_procs: &[usize] = procs_of.get(&k).map_or(&[], Vec::as_slice);
                for (var, shaped) in vars {
                    if !cand.contains(&var) {
                        continue;
                    }
                    if !nonblocking || op.is_some() || !shaped || in_procs.is_empty() {
                        cand.remove(&var);
                        continue;
                    }
                    owner
                        .entry(var)
                        .or_default()
                        .extend(in_procs.iter().copied());
                }
            }
            Expr::Call { sub, args, .. } => {
                // An output or inout argument is a write, and is no memory write.
                let dirs: Vec<crate::exchange::model::PortDir> = md
                    .subs
                    .get(*sub as usize)
                    .map(|s| s.args.iter().map(|a| a.dir).collect())
                    .unwrap_or_default();
                for (k, a) in args.iter().enumerate() {
                    if dirs
                        .get(k)
                        .is_none_or(|d| *d != crate::exchange::model::PortDir::In)
                    {
                        not_written(&mut cand, *a);
                    }
                }
            }
            _ => {}
        }
    }
    // The writers are procedures with one clock event, on one clock edge.
    // A write that is in no procedure (it is in a subroutine) took the variable out above.
    let out = cand
        .into_iter()
        .filter_map(|var| {
            let key = common_clock(cx, owner.get(&var)?)?;
            Some((var, key))
        })
        .collect();
    Ok(out)
}

/// The `memory` op of each variable of `planned`.
///
/// # Errors
/// `RTL0222` for an array that the Word IR cannot hold, and the errors of the ops.
pub(super) fn declare(cx: &mut Cx<'_>, planned: &[(u32, Key)]) -> R<()> {
    for (var, _) in planned {
        let v = &cx.md.vars[*var as usize];
        let Some(Type::Array { elem, left, right }) = cx.ex.types.get(v.ty as usize) else {
            continue;
        };
        let ew = cx
            .layouts
            .storage(*elem)
            .and_then(|b| u32::try_from(b).ok())
            .unwrap_or(0);
        let rows = u32::try_from((i64::from(*left) - i64::from(*right)).unsigned_abs() + 1)
            .unwrap_or(u32::MAX);
        let span = v.span;
        let base = var_name(cx, *var);
        let name = cx
            .layouts
            .array_seq_name(cx.ex, &base, v.ty)
            .ok_or_else(|| {
                Diagnostic::new(
                    crate::codes::RTL0252,
                    format!("the name of the memory `{base}` is not in the layout"),
                )
            })?;
        let handle = emit_op(
            cx,
            OpSpec::Memory {
                name: &name,
                rows,
                width: ew,
            },
            &span,
        )?;
        super::proc::mark_keep(cx, *var, handle)?;
        let geom = Geom {
            elem_ty: *elem,
            ew,
            left: *left,
            right: *right,
        };
        cx.mems.by_var.insert(
            *var,
            Mem {
                handle,
                geom,
                rows,
                clk: None,
                priority: 0,
            },
        );
    }
    Ok(())
}

/// The write ports of the writes of `log` (`clk` is the clock of the procedure), in the order
/// of the log.
///
/// # Errors
/// The errors of the ops.
pub(super) fn emit_ports(cx: &mut Cx<'_>, clk: ValueId, log: &PortLog, span: &Span) -> R<()> {
    for w in log.since(0) {
        let en = match w.en {
            Cond::Never => continue,
            c => c.value(cx, span)?,
        };
        let Some(mem) = cx.mems.by_var.get_mut(&w.var) else {
            continue;
        };
        let clk = *mem.clk.get_or_insert(clk);
        let priority = mem.priority;
        mem.priority += 1;
        let (handle, ew) = (mem.handle, mem.geom.ew);
        let mask = match w.mask {
            Some(m) => m,
            None => fill(cx, ew, true, span)?,
        };
        let src = SrcSpan {
            file: file_path(cx.ex, span),
            start: span.start,
            end: span.end,
        };
        cx.ir.add_op(
            cx.m,
            OpSpec::WritePort {
                mem: handle,
                clk,
                addr: w.addr,
                en,
                data: w.data,
                mask,
                priority,
            },
            None,
            Some(src),
        )?;
    }
    Ok(())
}

/// The error of a write to a variable that is no memory, or of a form that cannot reach the
/// memory writes: a fault of the tool.
pub(super) fn internal(cx: &Cx<'_>, var: u32, span: &Span) -> Diagnostic {
    Diagnostic::new(
        crate::codes::RTL0252,
        format!(
            "the write to `{}` reached the memory writes and is not one of them",
            var_name(cx, var)
        ),
    )
    .at(super::location(cx.ex, span))
}
