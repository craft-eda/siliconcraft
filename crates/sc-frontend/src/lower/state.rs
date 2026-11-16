//! The state of the symbolic execution of statements.
//!
//! A [`State`] holds, per variable, the segments of bits that the execution has written so far:
//! each segment has the value that the bits hold and the condition under which they were
//! assigned on the path ([`Cond`]). Bits with no segment, or with a condition that is not
//! always true, keep the value that they had outside the procedure. The value of a segment
//! means something only where its condition holds, so a merge of two paths takes the value of
//! the path that assigned the bits, with no `mux`, when the other path did not.
//!
//! Blocking assignments write `cur`; nonblocking assignments write `nba`, which is applied to
//! `cur` at the end of the procedure (IEEE 1800-2023 10.4.2). `live` is the condition under
//! which control is still flowing: a `break`, `continue` or `return` that is reached under a
//! condition clears it for that part of the paths, and `brk` and `ret` collect the paths that
//! left through a `break` or a `continue` of the innermost loop. Every write is guarded by
//! `live`.
//!
//! `ctl` holds the variables that are known constants on the paths where `live` holds. The
//! lowering of an expression uses them as constants, which is what lets a loop with a
//! conditional `break` still have a constant condition: the paths that left the loop do not
//! matter to it. When paths come back (the paths of a `break` after the loop, of a `continue`
//! at the end of the iteration, of a `return` after the call) the constants that differ on
//! them are dropped, so `brk_ctl`, `cont_ctl` and `ret_ctl` keep what was known on those paths.
//!
//! Branches run on copies of the state and merge with one `mux` per differing segment
//! (if-conversion, Allen, Kennedy, Porterfield and Warren, "Conversion of control dependence to
//! data dependence", POPL 1983), or with one `onehot_mux` for `unique` and `unique0`.

#![allow(
    clippy::many_single_char_names,
    reason = "bits a and b, a value v and a select c, as in the IR rules"
)]

mod map;

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{OpKind, OpSpec, ValueId};

use super::Cx;
use super::expr::support::{const_of, const_value, emit_op, slice_value, value_width};
use super::select_build::{Select, SelectKind, Signals, build};
use super::split::root_bit;
use crate::codes::RTL0252;
use crate::exchange::model::Span;

type R<T> = Result<T, Diagnostic>;

/// A condition on the paths of the execution: never, always, or a one-bit value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cond {
    /// On no path.
    Never,
    /// On every path.
    Always,
    /// On the paths where this one-bit value is 1.
    Val(ValueId),
}

/// The terms of a tree of ops of `kind` (`and` or `or`) above `root`, at most `LIMIT` ops deep
/// into the tree, the root itself included.
fn terms(cx: &Cx<'_>, root: ValueId, kind: OpKind) -> Vec<ValueId> {
    const LIMIT: usize = 256;
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = 0usize;
    while let Some(v) = stack.pop() {
        seen += 1;
        out.push(v);
        let op = cx.ir.value_op(v);
        if seen < LIMIT && cx.ir.op_kind(op) == kind {
            stack.extend(cx.ir.op_args(op));
        }
    }
    out
}

/// Whether every path where `live` holds is a path where `asg` holds: `asg` is `live`, a
/// factor of it (`live` is an `and` that has it), or an `or` that has such a term. A read under
/// `live` of bits assigned under `asg` then reads the assigned value.
pub(crate) fn implied(cx: &Cx<'_>, asg: ValueId, live: Cond) -> bool {
    let Cond::Val(l) = live else {
        return false;
    };
    let factors = terms(cx, l, OpKind::And);
    terms(cx, asg, OpKind::Or)
        .iter()
        .any(|t| factors.contains(t))
}

/// Whether one value is the `not` of the other.
fn complement(cx: &Cx<'_>, a: ValueId, b: ValueId) -> bool {
    let is_not_of = |n: ValueId, x: ValueId| {
        let op = cx.ir.value_op(n);
        cx.ir.op_kind(op) == OpKind::Not && cx.ir.op_args(op).first() == Some(&x)
    };
    is_not_of(a, b) || is_not_of(b, a)
}

impl Cond {
    /// The condition that a one-bit value is: a constant is `Always` or `Never`.
    pub(crate) fn of(cx: &Cx<'_>, v: ValueId) -> Cond {
        match const_of(cx, v) {
            Some((1, b)) => {
                if b == 1 {
                    Cond::Always
                } else {
                    Cond::Never
                }
            }
            _ => Cond::Val(v),
        }
    }

    /// The condition as a one-bit value.
    pub(crate) fn value(self, cx: &mut Cx<'_>, span: &Span) -> R<ValueId> {
        match self {
            Cond::Never => const_value(cx, 1, 0, span),
            Cond::Always => const_value(cx, 1, 1, span),
            Cond::Val(v) => Ok(v),
        }
    }

    /// The complement.
    pub(crate) fn not(self, cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        Ok(match self {
            Cond::Never => Cond::Always,
            Cond::Always => Cond::Never,
            Cond::Val(v) => Cond::Val(emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                },
                span,
            )?),
        })
    }

    /// Both conditions.
    pub(crate) fn and(self, other: Cond, cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        Ok(match (self, other) {
            (Cond::Never, _) | (_, Cond::Never) => Cond::Never,
            (Cond::Always, x) | (x, Cond::Always) => x,
            (Cond::Val(a), Cond::Val(b)) if a == b => Cond::Val(a),
            (Cond::Val(a), Cond::Val(b)) if complement(cx, a, b) => Cond::Never,
            (Cond::Val(a), Cond::Val(b)) => Cond::Val(emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::And,
                    args: &[a, b],
                },
                span,
            )?),
        })
    }

    /// Either condition.
    pub(crate) fn or(self, other: Cond, cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        Ok(match (self, other) {
            (Cond::Always, _) | (_, Cond::Always) => Cond::Always,
            (Cond::Never, x) | (x, Cond::Never) => x,
            (Cond::Val(a), Cond::Val(b)) if a == b => Cond::Val(a),
            (Cond::Val(a), Cond::Val(b)) if complement(cx, a, b) => Cond::Always,
            (Cond::Val(a), Cond::Val(b)) => Cond::Val(emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Or,
                    args: &[a, b],
                },
                span,
            )?),
        })
    }

    /// `sel ? t : f`.
    pub(crate) fn mux(sel: ValueId, t: Cond, f: Cond, cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        if t == f {
            return Ok(t);
        }
        let s = Cond::Val(sel);
        Ok(match (t, f) {
            (Cond::Always, Cond::Never) => s,
            (Cond::Never, Cond::Always) => s.not(cx, span)?,
            (Cond::Always, x) => s.or(x, cx, span)?,
            (x, Cond::Never) => s.and(x, cx, span)?,
            (Cond::Never, x) => s.not(cx, span)?.and(x, cx, span)?,
            (x, Cond::Always) => s.not(cx, span)?.or(x, cx, span)?,
            (Cond::Val(a), Cond::Val(b)) => {
                Cond::Val(emit_op(cx, OpSpec::Mux { sel, t: a, f: b }, span)?)
            }
        })
    }

    /// One of the conditions, picked by a one-hot select.
    fn onehot(pick: Pick<'_>, conds: &[Cond], cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        if conds.iter().all(|c| *c == conds[0]) {
            return Ok(conds[0]);
        }
        if let Pick::Exact(hits) = pick {
            return Cond::exclusive(hits, conds, cx, span);
        }
        let mut data = Vec::with_capacity(conds.len());
        for c in conds {
            data.push(c.value(cx, span)?);
        }
        Ok(Cond::Val(pick_value(cx, pick, &data, span)?))
    }

    /// One of the conditions, picked by exclusive and exhaustive `hits`, in the algebra of
    /// conditions so that the result stays simple: where every condition is `Always` or
    /// `Never` it is the `or` of the hits of the `Always` ones or the `not` of the `or` of the
    /// hits of the `Never` ones, whichever has fewer (one hit gives the hit or its `not`, which
    /// a later `or` with its complement folds to `Always`); else the `or` of each hit `and` its
    /// condition.
    fn exclusive(hits: &[ValueId], conds: &[Cond], cx: &mut Cx<'_>, span: &Span) -> R<Cond> {
        let any = |cx: &mut Cx<'_>, vs: &[ValueId]| -> R<Cond> {
            match vs {
                [one] => Ok(Cond::Val(*one)),
                _ => Ok(Cond::Val(emit_op(
                    cx,
                    OpSpec::Nary {
                        kind: OpKind::Or,
                        args: vs,
                    },
                    span,
                )?)),
            }
        };
        if conds
            .iter()
            .all(|c| matches!(c, Cond::Always | Cond::Never))
        {
            let on: Vec<ValueId> = hits
                .iter()
                .zip(conds)
                .filter(|(_, c)| **c == Cond::Always)
                .map(|(h, _)| *h)
                .collect();
            let off: Vec<ValueId> = hits
                .iter()
                .zip(conds)
                .filter(|(_, c)| **c == Cond::Never)
                .map(|(h, _)| *h)
                .collect();
            return if on.len() <= off.len() {
                any(cx, &on)
            } else {
                any(cx, &off)?.not(cx, span)
            };
        }
        let mut acc = Cond::Never;
        for (h, c) in hits.iter().zip(conds) {
            let term = Cond::Val(*h).and(*c, cx, span)?;
            acc = acc.or(term, cx, span)?;
        }
        Ok(acc)
    }
}

/// How a merge of paths picks the value of the path that is taken.
#[derive(Clone, Copy, Debug)]
enum Pick<'a> {
    /// A `onehot_mux` whose select has one bit per path (`unique`: the select is taken as
    /// one-hot, and where it is not the value is a don't-care).
    Mux(ValueId),
    /// The hit of each path, which are exclusive and cover every case by construction (labels
    /// that are distinct constants, the last path being the one where no other hits): the
    /// select builder's AND-OR form, with no don't-care.
    Exact(&'a [ValueId]),
}

/// The value of the path that is taken, `data[k]` being the value of path `k`.
fn pick_value(cx: &mut Cx<'_>, pick: Pick<'_>, data: &[ValueId], span: &Span) -> R<ValueId> {
    match pick {
        Pick::Mux(sel) => by_runs(cx, data, span, &mut |cx, cut, _| {
            emit_op(cx, OpSpec::OnehotMux { sel, data: cut }, span)
        }),
        Pick::Exact(hits) => exact_pick(cx, hits, data, span),
    }
}

/// The select of exclusive and exhaustive `hits` over `data`. Paths with the same value are one
/// entry whose hit is the OR of theirs. With `d` distinct values the AND-OR form has `2d - 1`
/// AND nodes a bit and the tree of `mux` ops `3 (d - 1)`: one value is the value, two are one
/// `mux` (the other hit is its complement), and from three the AND-OR form is smaller, so it is
/// built by the select builder.
fn exact_pick(cx: &mut Cx<'_>, hits: &[ValueId], data: &[ValueId], span: &Span) -> R<ValueId> {
    // The entries with one value, found by the value or, for a constant, by its bits; the
    // groups keep the order of their first entry.
    let mut groups: Vec<(ValueId, Vec<ValueId>)> = Vec::new();
    let mut by_value: BTreeMap<ValueId, usize> = BTreeMap::new();
    let mut by_const: BTreeMap<(u32, u128), usize> = BTreeMap::new();
    for (h, v) in hits.iter().zip(data) {
        let at = match const_of(cx, *v) {
            Some(k) => by_const.get(&k).copied(),
            None => by_value.get(v).copied(),
        };
        if let Some(i) = at {
            groups[i].1.push(*h);
            continue;
        }
        match const_of(cx, *v) {
            Some(k) => by_const.insert(k, groups.len()),
            None => by_value.insert(*v, groups.len()),
        };
        groups.push((*v, vec![*h]));
    }
    let any = |cx: &mut Cx<'_>, hs: &[ValueId]| -> R<ValueId> {
        match hs {
            [one] => Ok(*one),
            _ => emit_op(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Or,
                    args: hs,
                },
                span,
            ),
        }
    };
    match groups.as_slice() {
        [] => Err(Diagnostic::new(RTL0252, "a merge of no paths")),
        [(v, _)] => Ok(*v),
        [(a, ha), (b, _)] => {
            let sel = any(cx, ha)?;
            emit_op(cx, OpSpec::Mux { sel, t: *a, f: *b }, span)
        }
        _ => {
            let mut conds = Vec::with_capacity(groups.len());
            let mut entries = Vec::with_capacity(groups.len());
            for (v, hs) in &groups {
                conds.push(any(cx, hs)?);
                entries.push(*v);
            }
            let sels = Signals::Conditions(&conds);
            by_runs(cx, &entries, span, &mut |cx, cut, len| {
                let sel = Select {
                    kind: SelectKind::OneHot,
                    entries: cut,
                    signals: sels,
                    default: None,
                };
                build(
                    cx,
                    &sel,
                    len,
                    &|_| Diagnostic::new(RTL0252, "a merge of paths did not build"),
                    span,
                )
            })
        }
    }
}

/// How the bits of a run are merged: the slices of the entries and their width.
type RunPick<'a> = dyn FnMut(&mut Cx<'_>, &[ValueId], u32) -> R<ValueId> + 'a;

/// One value of the merge of `entries` (one per path, of one width): the runs of bits, most
/// significant first, where every entry has the same signal (a field that no path writes) are
/// that signal, with no read of the select, as the `mux` of a two-way merge is for `split` (a
/// select may read the variable itself through a signal of the module, and that is no loop);
/// `pick` merges the other runs, given the slices of the entries and their width.
fn by_runs(
    cx: &mut Cx<'_>,
    entries: &[ValueId],
    span: &Span,
    pick: &mut RunPick<'_>,
) -> R<ValueId> {
    let w = value_width(cx, entries[0]);
    let runs = bit_runs(cx, entries, w);
    if let [(_, _, false)] = runs.as_slice() {
        return pick(cx, entries, w);
    }
    let mut parts = Vec::with_capacity(runs.len());
    for (lo, len, same) in runs.into_iter().rev() {
        if same {
            parts.push(slice_value(cx, entries[0], lo, len, span)?);
            continue;
        }
        let mut cut = Vec::with_capacity(entries.len());
        for e in entries {
            cut.push(slice_value(cx, *e, lo, len, span)?);
        }
        parts.push(pick(cx, &cut, len)?);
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

/// The runs of bits `(low, length, same)` of `w` bits, least significant first, where `same`
/// says that bit for bit every entry is the same signal (`split::root_bit`).
fn bit_runs(cx: &mut Cx<'_>, entries: &[ValueId], w: u32) -> Vec<(u32, u32, bool)> {
    let mut runs: Vec<(u32, u32, bool)> = Vec::new();
    for j in 0..w {
        let first = root_bit(cx.ir, &mut cx.roots, entries[0], j);
        let same = entries[1..]
            .iter()
            .all(|e| root_bit(cx.ir, &mut cx.roots, *e, j) == first);
        match runs.last_mut() {
            Some(r) if r.2 == same => r.1 += 1,
            _ => runs.push((j, 1, same)),
        }
    }
    runs
}

/// Bits `[lo, hi)` of a variable that were written, with the value they hold where `asg` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seg {
    /// The lowest bit.
    pub lo: u32,
    /// One past the highest bit.
    pub hi: u32,
    /// The value, of `hi - lo` bits.
    pub value: ValueId,
    /// The paths on which the bits were assigned.
    pub asg: Cond,
}

pub(crate) use map::{Ctl, VarMap};

/// What is known on the paths that `a` and `b` describe, where `None` is no path at all.
pub(crate) fn meet_opt(a: Option<Ctl>, b: Option<Ctl>) -> Option<Ctl> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.meet(&b)),
        (x, None) | (None, x) => x,
    }
}

/// The state of the execution at one point.
#[derive(Clone, Debug)]
pub(crate) struct State {
    /// The variables as blocking assignments left them.
    pub cur: VarMap,
    /// The nonblocking assignments that wait for the end of the procedure.
    pub nba: VarMap,
    /// The paths on which control is still flowing.
    pub live: Cond,
    /// The paths that left the innermost loop through a `break`.
    pub brk: Cond,
    /// The paths that returned from the subroutine or from the loop that is running.
    pub ret: Cond,
    /// The variables that are known constants on the live paths.
    pub ctl: Ctl,
    /// What was known where the paths of `brk` left, `None` while no path did.
    pub brk_ctl: Option<Ctl>,
    /// What was known where the paths of `cont` went on.
    pub cont_ctl: Option<Ctl>,
    /// What was known where a path returned from the subroutine that is running.
    pub ret_ctl: Option<Ctl>,
}

impl State {
    /// The state at the start of a procedure.
    pub(crate) fn new() -> State {
        State {
            cur: VarMap::new(),
            nba: VarMap::new(),
            live: Cond::Always,
            brk: Cond::Never,
            ret: Cond::Never,
            ctl: Ctl::new(),
            brk_ctl: None,
            cont_ctl: None,
            ret_ctl: None,
        }
    }
}

impl State {
    /// A copy for a branch: it shares the maps and records what the branch changes.
    pub(crate) fn fork(&self) -> State {
        State {
            cur: self.cur.fork(),
            nba: self.nba.fork(),
            live: self.live,
            brk: self.brk,
            ret: self.ret,
            ctl: self.ctl.fork(),
            brk_ctl: self.brk_ctl.clone(),
            cont_ctl: self.cont_ctl.clone(),
            ret_ctl: self.ret_ctl.clone(),
        }
    }

    /// The state after a merge of branches that were forked from `base`: the changes of the
    /// branches are changes since the fork of the enclosing branch too.
    pub(crate) fn rebase(mut self, base: State) -> State {
        self.cur = self.cur.rebase(base.cur);
        self.nba = self.nba.rebase(base.nba);
        self.ctl = self.ctl.rebase(base.ctl);
        self
    }
}

/// A segment cut to bits `[a, b)`.
fn cut(cx: &mut Cx<'_>, s: &Seg, a: u32, b: u32, span: &Span) -> R<ValueId> {
    slice_value(cx, s.value, a - s.lo, b - a, span)
}

/// Writes `value` to bits `[lo, hi)` of `var` on the paths where `guard` holds. Where the bits
/// were assigned before, the new value is `guard ? value : old`.
///
/// # Errors
/// The errors of the ops.
#[allow(clippy::too_many_arguments, reason = "a write has these parts")]
pub(crate) fn write_map(
    cx: &mut Cx<'_>,
    map: &mut VarMap,
    var: u32,
    (lo, hi): (u32, u32),
    value: ValueId,
    guard: Cond,
    span: &Span,
) -> R<()> {
    if guard == Cond::Never || lo >= hi {
        return Ok(());
    }
    let have = value_width(cx, value);
    if have != hi - lo {
        return Err(Diagnostic::new(
            crate::codes::WIDTH_RULE,
            format!("a value of {have} bits is written to {} bits", hi - lo),
        )
        .at(super::location(cx.ex, span)));
    }
    let old = map.overlap(var, lo, hi);
    let mut out: Vec<Seg> = Vec::with_capacity(old.len() + 2);
    let mut pos = lo;
    let new = |cx: &mut Cx<'_>, a: u32, b: u32| slice_value(cx, value, a - lo, b - a, span);
    // `old` holds only the segments that have bits in `[lo, hi)`; the others stay in the map.
    for &s in &old {
        if s.lo < lo {
            out.push(Seg {
                lo: s.lo,
                hi: lo,
                value: cut(cx, &s, s.lo, lo, span)?,
                asg: s.asg,
            });
        }
        let (a, b) = (s.lo.max(lo), s.hi.min(hi));
        if pos < a {
            out.push(Seg {
                lo: pos,
                hi: a,
                value: new(cx, pos, a)?,
                asg: guard,
            });
        }
        let nv = new(cx, a, b)?;
        let (v, asg) = match guard {
            Cond::Val(g) => {
                let ov = cut(cx, &s, a, b, span)?;
                (
                    emit_op(
                        cx,
                        OpSpec::Mux {
                            sel: g,
                            t: nv,
                            f: ov,
                        },
                        span,
                    )?,
                    s.asg.or(guard, cx, span)?,
                )
            }
            _ => (nv, Cond::Always),
        };
        out.push(Seg {
            lo: a,
            hi: b,
            value: v,
            asg,
        });
        pos = b;
        if s.hi > hi {
            out.push(Seg {
                lo: hi,
                hi: s.hi,
                value: cut(cx, &s, hi, s.hi, span)?,
                asg: s.asg,
            });
        }
    }
    if pos < hi {
        out.push(Seg {
            lo: pos,
            hi,
            value: new(cx, pos, hi)?,
            asg: guard,
        });
    }
    map.splice(var, &old, out);
    Ok(())
}

/// The elementary intervals of two segment lists: the ends of every segment, in order.
fn bounds(lists: &[&[Seg]]) -> Vec<u32> {
    let mut b: Vec<u32> = lists
        .iter()
        .flat_map(|l| l.iter().flat_map(|s| [s.lo, s.hi]))
        .collect();
    b.sort_unstable();
    b.dedup();
    b
}

/// The segment of `list` that holds `[a, b)`, an elementary interval; `at` is a cursor that
/// only moves forward.
fn holder<'s>(list: &'s [Seg], at: &mut usize, a: u32, b: u32) -> Option<&'s Seg> {
    while *at < list.len() && list[*at].hi <= a {
        *at += 1;
    }
    list.get(*at).filter(|s| s.lo <= a && s.hi >= b)
}

/// The paths of one variable merged by `sel`: `t` where `sel` is 1, `f` where it is 0.
fn merge_segs(cx: &mut Cx<'_>, sel: ValueId, t: &[Seg], f: &[Seg], span: &Span) -> R<Vec<Seg>> {
    let bs = bounds(&[t, f]);
    let (mut ti, mut fi) = (0usize, 0usize);
    let mut out = Vec::new();
    for w in bs.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (ts, fs) = (holder(t, &mut ti, a, b), holder(f, &mut fi, a, b));
        let seg = match (ts, fs) {
            (None, None) => continue,
            (Some(s), None) => (
                cut(cx, s, a, b, span)?,
                Cond::Val(sel).and(s.asg, cx, span)?,
            ),
            (None, Some(s)) => {
                let not = Cond::Val(sel).not(cx, span)?;
                (cut(cx, s, a, b, span)?, not.and(s.asg, cx, span)?)
            }
            (Some(x), Some(y)) => {
                let (xv, yv) = (cut(cx, x, a, b, span)?, cut(cx, y, a, b, span)?);
                let asg = Cond::mux(sel, x.asg, y.asg, cx, span)?;
                let v = if xv == yv {
                    xv
                } else {
                    emit_op(cx, OpSpec::Mux { sel, t: xv, f: yv }, span)?
                };
                (v, asg)
            }
        };
        if seg.1 != Cond::Never {
            out.push(Seg {
                lo: a,
                hi: b,
                value: seg.0,
                asg: seg.1,
            });
        }
    }
    Ok(out)
}

fn merge_maps(cx: &mut Cx<'_>, sel: ValueId, t: &VarMap, f: &VarMap, span: &Span) -> R<VarMap> {
    VarMap::combine(&[t, f], |_, lists| {
        merge_segs(cx, sel, &lists[0], &lists[1], span)
    })
}

/// The state after `if c then t else f`: the state of the branch that the paths take.
///
/// # Errors
/// The errors of the ops.
pub(crate) fn merge2(cx: &mut Cx<'_>, c: Cond, t: State, f: State, span: &Span) -> R<State> {
    let sel = match c {
        Cond::Always => return Ok(t),
        Cond::Never => return Ok(f),
        Cond::Val(v) => v,
    };
    Ok(State {
        live: Cond::mux(sel, t.live, f.live, cx, span)?,
        brk: Cond::mux(sel, t.brk, f.brk, cx, span)?,
        ret: Cond::mux(sel, t.ret, f.ret, cx, span)?,
        cur: merge_maps(cx, sel, &t.cur, &f.cur, span)?,
        nba: merge_maps(cx, sel, &t.nba, &f.nba, span)?,
        ctl: Ctl::meet_forks(&[&t.ctl, &f.ctl]),
        brk_ctl: meet_opt(t.brk_ctl, f.brk_ctl),
        cont_ctl: meet_opt(t.cont_ctl, f.cont_ctl),
        ret_ctl: meet_opt(t.ret_ctl, f.ret_ctl),
    })
}

/// One variable merged by a one-hot select over `lists`, one list per path.
fn onehot_segs(cx: &mut Cx<'_>, pick: Pick<'_>, lists: &[&[Seg]], span: &Span) -> R<Vec<Seg>> {
    let bs = bounds(lists);
    let mut at = vec![0usize; lists.len()];
    let mut out = Vec::new();
    for w in bs.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut parts: Vec<Option<(ValueId, Cond)>> = Vec::with_capacity(lists.len());
        for (k, l) in lists.iter().enumerate() {
            parts.push(match holder(l, &mut at[k], a, b) {
                Some(s) => Some((cut(cx, s, a, b, span)?, s.asg)),
                None => None,
            });
        }
        let Some(first) = parts.iter().flatten().next().map(|p| p.0) else {
            continue;
        };
        // A path that did not assign the bits has no value; any value will do there.
        let values: Vec<ValueId> = parts.iter().map(|p| p.map_or(first, |p| p.0)).collect();
        let conds: Vec<Cond> = parts
            .iter()
            .map(|p| p.map_or(Cond::Never, |p| p.1))
            .collect();
        let asg = Cond::onehot(pick, &conds, cx, span)?;
        if asg == Cond::Never {
            continue;
        }
        let value = if values.iter().all(|v| *v == values[0]) {
            values[0]
        } else {
            pick_value(cx, pick, &values, span)?
        };
        out.push(Seg {
            lo: a,
            hi: b,
            value,
            asg,
        });
    }
    Ok(out)
}

fn onehot_maps(cx: &mut Cx<'_>, pick: Pick<'_>, maps: &[&VarMap], span: &Span) -> R<VarMap> {
    VarMap::combine(maps, |_, lists| {
        let refs: Vec<&[Seg]> = lists.iter().map(Vec::as_slice).collect();
        onehot_segs(cx, pick, &refs, span)
    })
}

/// The state after a `unique` selection: the paths take the state of the one item that
/// matches, `hits[k]` being the one-bit match of `states[k]`. At least two states.
///
/// # Errors
/// The errors of the ops.
pub(crate) fn onehot(cx: &mut Cx<'_>, hits: &[ValueId], states: &[State], span: &Span) -> R<State> {
    // The first hit is bit 0 of the select, and `concat` takes its operands most significant
    // first.
    let rev: Vec<ValueId> = hits.iter().rev().copied().collect();
    let sels = emit_op(
        cx,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &rev,
        },
        span,
    )?;
    merge_states(cx, Pick::Mux(sels), states, span)
}

/// The state after a selection whose `hits` are exclusive and exhaustive by construction (the
/// labels of a `case` are distinct constants, the last path is the one that no other hits):
/// each variable takes the value of the path that hits, as the AND-OR form of the select
/// builder, with no don't-care.
///
/// # Errors
/// The errors of the ops.
pub(crate) fn exclusive(
    cx: &mut Cx<'_>,
    hits: &[ValueId],
    states: &[State],
    span: &Span,
) -> R<State> {
    merge_states(cx, Pick::Exact(hits), states, span)
}

fn merge_states(cx: &mut Cx<'_>, pick: Pick<'_>, states: &[State], span: &Span) -> R<State> {
    let conds = |f: fn(&State) -> Cond| states.iter().map(f).collect::<Vec<Cond>>();
    let live = Cond::onehot(pick, &conds(|s| s.live), cx, span)?;
    let brk = Cond::onehot(pick, &conds(|s| s.brk), cx, span)?;
    let ret = Cond::onehot(pick, &conds(|s| s.ret), cx, span)?;
    let cur_maps: Vec<&VarMap> = states.iter().map(|s| &s.cur).collect();
    let nba_maps: Vec<&VarMap> = states.iter().map(|s| &s.nba).collect();
    let ctls: Vec<&Ctl> = states.iter().map(|s| &s.ctl).collect();
    let ctl = Ctl::meet_forks(&ctls);
    let opt = |f: fn(&State) -> &Option<Ctl>| {
        states
            .iter()
            .fold(None, |acc, s| meet_opt(acc, f(s).clone()))
    };
    Ok(State {
        cur: onehot_maps(cx, pick, &cur_maps, span)?,
        nba: onehot_maps(cx, pick, &nba_maps, span)?,
        live,
        brk,
        ret,
        ctl,
        brk_ctl: opt(|s| &s.brk_ctl),
        cont_ctl: opt(|s| &s.cont_ctl),
        ret_ctl: opt(|s| &s.ret_ctl),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(lo: u32, hi: u32, v: u32, asg: Cond) -> Seg {
        Seg {
            lo,
            hi,
            value: ValueId::new(v),
            asg,
        }
    }

    #[test]
    fn bounds_are_the_sorted_ends() {
        let a = [seg(0, 4, 0, Cond::Always), seg(6, 8, 1, Cond::Always)];
        let b = [seg(2, 6, 2, Cond::Always)];
        assert_eq!(bounds(&[&a, &b]), [0, 2, 4, 6, 8]);
    }

    #[test]
    fn holder_finds_the_segment_of_an_interval() {
        let list = [seg(0, 4, 0, Cond::Always), seg(6, 8, 1, Cond::Always)];
        let mut at = 0;
        assert_eq!(holder(&list, &mut at, 0, 2).map(|s| s.lo), Some(0));
        assert_eq!(holder(&list, &mut at, 4, 6), None);
        assert_eq!(holder(&list, &mut at, 6, 8).map(|s| s.lo), Some(6));
        assert_eq!(holder(&list, &mut at, 8, 9), None);
    }
}
