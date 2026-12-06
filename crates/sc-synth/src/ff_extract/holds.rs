//! Redundant holds: a register whose data already holds wherever an outer hold holds.
//!
//! A register can hold its value twice: once by an outer hold (its enable `en`, or a hold
//! multiplexer `mux(s, x, q)` on top of its data) and once inside the data, where every write
//! is guarded by a condition that the outer hold already contains. The common case is a memory
//! of rows: `if (push && !full) mem_n[wp] = data_i;` with `mem_q <= mem_n` under the load enable
//! `push && !full`. The data of a row is `mux(push && !full, mux(wp == i, data_i, q_i), q_i)`,
//! so it is `q` whenever the enable is 0, and the enable builds the hold a second time.
//!
//! The rule, for an outer hold that loads `x` when its select `s` is `l` and holds `q`
//! otherwise: when `s != l` implies that `x` is `q` on every bit, the hold is `x` itself:
//! where `s == l` it is `x` by definition, and where `s != l` it is `q`, which `x` equals there.
//! So `mux(s, x, q)` is replaced by `x`, and an enable `en` (a hold with `l = 1` on the data) is
//! dropped. A synchronous reset that wins over the enable (`rst sync`) stays as it is: it acts
//! the same on `en ? d : q` and on `d`, which are equal. A reset under the enable (`rst
//! sync_en`) acts only while the enable is 1, so that enable is never dropped. This is the
//! enable and feedback-multiplexer merging of the generic register passes of synthesis flows
//! (reference `yosys-dff` of `docs/references.toml`), restricted to a whole-register
//! implication that is proved exactly.
//!
//! The implication is proved, never assumed: the data is cut into runs of bits that no
//! `concat` splits (a row of a memory is one run), each run is walked through `extract`,
//! `concat` and the multiplexers of one-bit selects to the values it chooses from, and for
//! every value of the atoms of the selects (the values under `not`, `and`, `or`, `xor`,
//! one-bit `mux` and constants) with `s != l` the run must reach the bits of `q` it stands
//! for. Up to [`ProofBudget::enumerate`] atoms every value is tried; above, the SAT solver
//! proves it, as the check of the controls does. After the change the register is checked
//! again the same way against its operands before (`SYN0117` for a difference, a fault of the
//! pass; `SYN0119` for a model of the proof that the walk does not confirm). A proof that does
//! not finish within the [`ProofBudget`] leaves the register as it was, with the note
//! `SYN0118`.

#![allow(
    clippy::many_single_char_names,
    reason = "a and b are the two sides, q the register, s, t, f a select and its arms, as in the parent module"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver};
use sc_word::{OpId, OpKind, ResetKind, ValueId, WModuleId, WordIr};

use super::{Cnf, ControlFault, Limit, ProofBudget, reg_parts};
use crate::codes::{SYN0117, SYN0118, SYN0119};

/// `w` bits of value `v` from bit `lo` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Slot {
    pub(super) v: ValueId,
    pub(super) lo: u32,
    pub(super) w: u32,
}

/// What [`resolve`] finds.
pub(super) enum Res {
    /// The op that makes the bits, through `extract` and `concat`.
    At(Slot),
    /// A `concat` whose parts split the bits: the slot of the `concat` and the first cut,
    /// counted from the low bit of the slot.
    Cut(Slot, u32),
}

/// A `concat` with fewer parts than this is scanned; more are found by binary search.
const MIN_INDEXED: usize = 16;

/// The parts of the large `concat` ops of a module, for [`resolve`]: for each op its parts from
/// the low bits up, each as the bit where it starts and its value. A scan of a `concat` of `n`
/// parts costs `n` for each bit range that is looked up in it, which is quadratic for a memory
/// whose every row looks itself up in the `concat` of all rows; with the table a lookup is a
/// binary search. The table is made once for a module (8 bytes for each part of a large
/// `concat`) and only read after, so tasks share it.
#[derive(Default)]
pub(super) struct Concats {
    parts: BTreeMap<OpId, Vec<(u32, ValueId)>>,
}

impl Concats {
    /// The table of module `m`.
    pub(super) fn of_module(ir: &WordIr, m: WModuleId) -> Concats {
        let mut parts = BTreeMap::new();
        for op in ir.ops_of(m) {
            if ir.op_kind(op) != OpKind::Concat {
                continue;
            }
            let args = ir.op_args(op);
            if args.len() < MIN_INDEXED {
                continue;
            }
            // The last operand holds the low bits.
            let mut at = 0;
            let table = args
                .iter()
                .rev()
                .map(|p| {
                    let start = at;
                    at += ir.value_width(*p);
                    (start, *p)
                })
                .collect();
            parts.insert(op, table);
        }
        Concats { parts }
    }
}

/// The part of the `concat` `op` that holds bit `lo`: its first bit, its value and its width.
pub(super) fn part_at(
    ir: &WordIr,
    idx: &Concats,
    op: OpId,
    lo: u32,
) -> Option<(u32, ValueId, u32)> {
    if let Some(table) = idx.parts.get(&op) {
        let j = table
            .partition_point(|(start, _)| *start <= lo)
            .checked_sub(1)?;
        let (start, p) = table[j];
        let w = ir.value_width(p);
        return (lo < start + w).then_some((start, p, w));
    }
    // The last operand holds the low bits.
    let mut off = 0;
    for p in ir.op_args(op).iter().rev() {
        let pw = ir.value_width(*p);
        if lo < off + pw {
            return Some((off, *p, pw));
        }
        off += pw;
    }
    None
}

/// Follows `s` through `extract` and `concat` to the op that makes its bits.
pub(super) fn resolve(ir: &WordIr, idx: &Concats, mut s: Slot) -> Res {
    loop {
        let op = ir.value_op(s.v);
        match ir.op_kind(op) {
            OpKind::Extract => {
                s.lo += ir.op_attr(op)[0];
                s.v = ir.op_args(op)[0];
            }
            OpKind::Concat => {
                let Some((off, p, pw)) = part_at(ir, idx, op, s.lo) else {
                    return Res::At(s);
                };
                if s.lo + s.w > off + pw {
                    return Res::Cut(s, off + pw - s.lo);
                }
                s = Slot {
                    v: p,
                    lo: s.lo - off,
                    w: s.w,
                };
            }
            _ => return Res::At(s),
        }
    }
}

/// The multiplexer that makes `s`, if it has a one-bit select: (select, true arm, false arm),
/// the arms taken at the bits of `s`.
fn mux_of(ir: &WordIr, s: Slot) -> Option<(ValueId, Slot, Slot)> {
    let op = ir.value_op(s.v);
    if ir.op_kind(op) != OpKind::Mux {
        return None;
    }
    let a = ir.op_args(op);
    (ir.value_width(a[0]) == 1).then_some((a[0], Slot { v: a[1], ..s }, Slot { v: a[2], ..s }))
}

/// The ops a one-bit control is made of: their operands are controls too.
fn is_control_op(ir: &WordIr, v: ValueId) -> bool {
    ir.value_width(v) == 1
        && matches!(
            ir.op_kind(ir.value_op(v)),
            OpKind::Not | OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Mux | OpKind::Const
        )
}

/// Adds the atoms of the one-bit control `v` to `out`: the values under its control ops.
/// Returns the number of values visited.
fn atoms(ir: &WordIr, v: ValueId, out: &mut BTreeSet<ValueId>) -> usize {
    let mut seen = BTreeSet::new();
    let mut stack = vec![v];
    while let Some(x) = stack.pop() {
        if !seen.insert(x) {
            continue;
        }
        if is_control_op(ir, x) {
            stack.extend(ir.op_args(ir.value_op(x)));
        } else {
            out.insert(x);
        }
    }
    seen.len()
}

/// The value of the one-bit control `v` under `assign` (one value per atom, in the order of
/// `vars`).
fn bit(
    ir: &WordIr,
    v: ValueId,
    vars: &[ValueId],
    assign: &[bool],
    memo: &mut BTreeMap<ValueId, bool>,
) -> bool {
    if let Ok(i) = vars.binary_search(&v) {
        return assign[i];
    }
    if let Some(b) = memo.get(&v) {
        return *b;
    }
    let op = ir.value_op(v);
    let a = ir.op_args(op);
    let b = match ir.op_kind(op) {
        OpKind::Const => ir.const_bits(op).bit(0),
        OpKind::Not => !bit(ir, a[0], vars, assign, memo),
        OpKind::Or => a.iter().any(|x| bit(ir, *x, vars, assign, memo)),
        OpKind::Xor => a
            .iter()
            .fold(false, |p, x| p ^ bit(ir, *x, vars, assign, memo)),
        OpKind::Mux => {
            if bit(ir, a[0], vars, assign, memo) {
                bit(ir, a[1], vars, assign, memo)
            } else {
                bit(ir, a[2], vars, assign, memo)
            }
        }
        _ => a.iter().all(|x| bit(ir, *x, vars, assign, memo)),
    };
    memo.insert(v, b);
    b
}

/// One side of a comparison: the next state of a register with output `q`, data `d`, enable
/// `en` and synchronous reset `reset` (kind, signal, value) in the priority of the Word IR:
/// `rst sync` is `rst ? v : (en ? d : q)`, `rst sync_en` is `en ? (rst ? v : d) : q`. An
/// asynchronous reset is compared as an operand and is not part of the side. `assume` is a
/// control of this side and the value it is held to.
#[derive(Clone, Copy)]
struct Side<'a> {
    ir: &'a WordIr,
    idx: &'a Concats,
    d: ValueId,
    en: Option<ValueId>,
    reset: Option<(ResetKind, ValueId, ValueId)>,
    assume: Option<(ValueId, bool)>,
}

impl<'a> Side<'a> {
    /// The data `d` alone, under `assume`.
    fn data(
        ir: &'a WordIr,
        idx: &'a Concats,
        d: ValueId,
        assume: Option<(ValueId, bool)>,
    ) -> Side<'a> {
        Side {
            ir,
            idx,
            d,
            en: None,
            reset: None,
            assume,
        }
    }

    /// The next state of a register with these operands; an asynchronous reset is left out.
    fn next(
        ir: &'a WordIr,
        idx: &'a Concats,
        d: ValueId,
        en: Option<ValueId>,
        reset: Option<(ResetKind, ValueId, ValueId)>,
    ) -> Side<'a> {
        Side {
            ir,
            idx,
            d,
            en,
            reset: reset.filter(|r| r.0 != ResetKind::Async),
            assume: None,
        }
    }
}

/// The multiplexers of one side over one run of bits, by slot, in `order` (each after the
/// ones it reads), and its root slot.
#[derive(Default)]
struct Walk {
    root: Option<Slot>,
    order: Vec<Slot>,
    muxes: BTreeMap<Slot, (ValueId, Slot, Slot)>,
}

/// The result of [`compare`].
enum Verdict {
    /// Both sides choose the same bits for every value of the atoms.
    Same,
    /// They differ for these atom values.
    Differs(String),
    /// The comparison did not finish: the number of atoms and the bound.
    Unfinished(usize, Limit),
}

/// Ops visited, against the bound of the [`ProofBudget`].
struct Count {
    n: usize,
    limit: usize,
}

impl Count {
    fn add(&mut self, k: usize) -> bool {
        self.n += k;
        self.n <= self.limit
    }
}

/// The cuts of the bits of a register of `width` bits that the data of each side needs: every
/// `concat` that splits a run on the way to the values the runs choose from. False when the
/// walk passes the bound.
fn cuts(sides: &[Side<'_>], width: u32, count: &mut Count, out: &mut BTreeSet<u32>) -> bool {
    for s in sides {
        // (slot, the register bit of its low bit)
        let mut seen: BTreeSet<(Slot, u32)> = BTreeSet::new();
        let mut stack = vec![(
            Slot {
                v: s.d,
                lo: 0,
                w: width,
            },
            0,
        )];
        while let Some((slot, at)) = stack.pop() {
            if !seen.insert((slot, at)) {
                continue;
            }
            if !count.add(1) {
                return false;
            }
            match resolve(s.ir, s.idx, slot) {
                Res::Cut(c, k) => {
                    out.insert(at + k);
                    stack.push((Slot { w: k, ..c }, at));
                    stack.push((
                        Slot {
                            v: c.v,
                            lo: c.lo + k,
                            w: c.w - k,
                        },
                        at + k,
                    ));
                }
                Res::At(r) => {
                    if let Some((_, t, f)) = mux_of(s.ir, r) {
                        stack.push((t, at));
                        stack.push((f, at));
                    }
                }
            }
        }
    }
    true
}

/// Walks one side over the run `[lo, lo + w)` of the register into `walk`, and adds the atoms
/// of its selects to `vars`. False when the walk passes the bound.
fn walk_side(
    s: &Side<'_>,
    lo: u32,
    w: u32,
    walk: &mut Walk,
    vars: &mut BTreeSet<ValueId>,
    count: &mut Count,
) -> bool {
    let at = |slot: Slot| match resolve(s.ir, s.idx, slot) {
        Res::At(r) => r,
        // The cuts are taken before the walk, so no run is split here; a split run would be
        // an opaque value, which is still exact.
        Res::Cut(c, _) => c,
    };
    let root = at(Slot { v: s.d, lo, w });
    walk.root = Some(root);
    let mut seen = BTreeSet::new();
    let mut selects = BTreeSet::new();
    let mut stack = vec![(root, false)];
    while let Some((slot, done)) = stack.pop() {
        if done {
            walk.order.push(slot);
            continue;
        }
        if !seen.insert(slot) {
            continue;
        }
        if !count.add(1) {
            return false;
        }
        if let Some((sel, t, f)) = mux_of(s.ir, slot) {
            let (t, f) = (at(t), at(f));
            walk.muxes.insert(slot, (sel, t, f));
            if selects.insert(sel) && !count.add(atoms(s.ir, sel, vars)) {
                return false;
            }
            stack.extend([(slot, true), (t, false), (f, false)]);
        }
    }
    let controls = s.en.into_iter().chain(s.reset.map(|r| r.1));
    for c in controls.chain(s.assume.map(|a| a.0)) {
        if !count.add(atoms(s.ir, c, vars)) {
            return false;
        }
    }
    true
}

/// The bits a side chooses under `assign`, or `None` when its assumption does not hold.
fn pick(s: &Side<'_>, walk: &Walk, q: Slot, vars: &[ValueId], assign: &[bool]) -> Option<Slot> {
    let mut memo = BTreeMap::new();
    if let Some((c, want)) = s.assume
        && bit(s.ir, c, vars, assign, &mut memo) != want
    {
        return None;
    }
    let loads = s.en.is_none_or(|e| bit(s.ir, e, vars, assign, &mut memo));
    let reset = s
        .reset
        .map(|(k, r, v)| (k, bit(s.ir, r, vars, assign, &mut memo), v));
    match reset {
        Some((ResetKind::Sync, true, v)) => return Some(Slot { v, ..q }),
        Some((ResetKind::SyncEn, true, v)) if loads => return Some(Slot { v, ..q }),
        _ if !loads => return Some(q),
        _ => {}
    }
    let mut at = walk.root?;
    while let Some((sel, t, f)) = walk.muxes.get(&at) {
        at = if bit(s.ir, *sel, vars, assign, &mut memo) {
            *t
        } else {
            *f
        };
    }
    Some(at)
}

impl Cnf {
    /// The literal of a one-bit control, as [`bit`] reads it.
    fn control_ext(&mut self, ir: &WordIr, v: ValueId, vars: &[ValueId]) -> Lit {
        if let Ok(i) = vars.binary_search(&v) {
            return self.vars[i];
        }
        if let Some(l) = self.controls.get(&v) {
            return *l;
        }
        let op = ir.value_op(v);
        let a = ir.op_args(op);
        let o = match ir.op_kind(op) {
            OpKind::Const => {
                if ir.const_bits(op).bit(0) {
                    self.t
                } else {
                    !self.t
                }
            }
            OpKind::Not => !self.control_ext(ir, a[0], vars),
            OpKind::Mux => {
                let s = self.control_ext(ir, a[0], vars);
                let x = self.control_ext(ir, a[1], vars);
                let y = self.control_ext(ir, a[2], vars);
                self.mux(s, x, y)
            }
            OpKind::Xor => {
                let mut acc = !self.t;
                for x in &a {
                    let l = self.control_ext(ir, *x, vars);
                    // acc ^ l is acc ? !l : l.
                    acc = self.mux(acc, !l, l);
                }
                acc
            }
            kind => {
                let or = kind == OpKind::Or;
                let xs: Vec<Lit> = a
                    .iter()
                    .map(|x| {
                        let l = self.control_ext(ir, *x, vars);
                        if or { !l } else { l }
                    })
                    .collect();
                // An OR is the complement of the AND of the complements.
                let o = self.fresh();
                let mut all = vec![o];
                for x in xs {
                    self.s.add_clause(&[!o, x]);
                    all.push(!x);
                }
                self.s.add_clause(&all);
                if or { !o } else { o }
            }
        };
        self.controls.insert(v, o);
        o
    }

    /// The code of the bits a side chooses, as [`pick`] does, and the literal of its
    /// assumption holding.
    fn side(
        &mut self,
        s: &Side<'_>,
        walk: &Walk,
        q: Slot,
        vars: &[ValueId],
        code: &BTreeMap<Slot, Vec<Lit>>,
    ) -> Vec<Lit> {
        self.controls.clear();
        if let Some((c, want)) = s.assume {
            let l = self.control_ext(s.ir, c, vars);
            self.s.add_clause(&[if want { l } else { !l }]);
        }
        let mut val: BTreeMap<Slot, Vec<Lit>> = BTreeMap::new();
        for slot in &walk.order {
            let Some((sel, t, f)) = walk.muxes.get(slot) else {
                continue;
            };
            let sel = self.control_ext(s.ir, *sel, vars);
            let get = |x: &Slot| val.get(x).unwrap_or_else(|| &code[x]).clone();
            let (t, f) = (get(t), get(f));
            let c = t
                .iter()
                .zip(&f)
                .map(|(a, b)| self.mux(sel, *a, *b))
                .collect();
            val.insert(*slot, c);
        }
        let root = walk.root.unwrap_or(q);
        let d = val.remove(&root).unwrap_or_else(|| code[&root].clone());
        let pick = |me: &mut Cnf, s: Lit, a: &[Lit], b: &[Lit]| -> Vec<Lit> {
            a.iter().zip(b).map(|(x, y)| me.mux(s, *x, *y)).collect()
        };
        let held = |me: &mut Cnf, x: &[Lit]| match s.en {
            Some(e) => {
                let e = me.control_ext(s.ir, e, vars);
                pick(me, e, x, &code[&q])
            }
            None => x.to_vec(),
        };
        match s.reset {
            Some((ResetKind::SyncEn, r, v)) => {
                let r = self.control_ext(s.ir, r, vars);
                let inner = pick(self, r, &code[&Slot { v, ..q }], &d);
                held(self, &inner)
            }
            Some((ResetKind::Sync, r, v)) => {
                let r = self.control_ext(s.ir, r, vars);
                let below = held(self, &d);
                pick(self, r, &code[&Slot { v, ..q }], &below)
            }
            _ => held(self, &d),
        }
    }
}

/// Compares the next state of the register with output `q` on side `a` and side `b`, run by
/// run, for every value of the atoms of their selects and controls.
#[allow(
    clippy::too_many_lines,
    reason = "the runs, the enumeration and the proof of one comparison"
)]
fn compare(
    a: &Side<'_>,
    b: &Side<'_>,
    q: ValueId,
    what: &str,
    budget: ProofBudget,
    job: &Job,
) -> Result<Verdict, Diagnostic> {
    let width = a.ir.value_width(q);
    let mut count = Count {
        n: 0,
        limit: budget.ops,
    };
    let mut cut = BTreeSet::new();
    if !cuts(&[*a, *b], width, &mut count, &mut cut) {
        return Ok(Verdict::Unfinished(0, Limit::Ops(budget.ops)));
    }
    let mut bounds: Vec<u32> = vec![0];
    bounds.extend(cut.into_iter().filter(|c| *c > 0 && *c < width));
    bounds.push(width);
    for run in bounds.windows(2) {
        let (lo, w) = (run[0], run[1] - run[0]);
        let qs = Slot { v: q, lo, w };
        let mut vars = BTreeSet::new();
        let (mut wa, mut wb) = (Walk::default(), Walk::default());
        if !walk_side(a, lo, w, &mut wa, &mut vars, &mut count)
            || !walk_side(b, lo, w, &mut wb, &mut vars, &mut count)
        {
            return Ok(Verdict::Unfinished(vars.len(), Limit::Ops(budget.ops)));
        }
        let vars: Vec<ValueId> = vars.into_iter().collect();
        let differs = |assign: &[bool]| -> Option<String> {
            let x = pick(a, &wa, qs, &vars, assign)?;
            let y = pick(b, &wb, qs, &vars, assign)?;
            (x != y).then(|| {
                let values: Vec<String> = vars
                    .iter()
                    .zip(assign)
                    .map(|(v, b)| format!("{v}={}", u8::from(*b)))
                    .collect();
                format!(
                    "bits {lo} to {} with {} take {}[{}] where they took {}[{}]",
                    lo + w - 1,
                    values.join(" "),
                    y.v,
                    y.lo,
                    x.v,
                    x.lo
                )
            })
        };
        if vars.len() <= budget.enumerate.min(31) {
            let mut assign = vec![false; vars.len()];
            for n in 0..1u32 << vars.len() {
                for (i, x) in assign.iter_mut().enumerate() {
                    *x = n >> i & 1 == 1;
                }
                if let Some(e) = differs(&assign) {
                    return Ok(Verdict::Differs(e));
                }
            }
            continue;
        }
        let mut leaves: BTreeSet<Slot> = BTreeSet::from([qs]);
        for side in [a, b] {
            if let Some((_, _, v)) = side.reset {
                leaves.insert(Slot { v, ..qs });
            }
        }
        for wk in [&wa, &wb] {
            for (t, f) in wk.muxes.values().map(|m| (m.1, m.2)) {
                for x in [t, f] {
                    if !wk.muxes.contains_key(&x) {
                        leaves.insert(x);
                    }
                }
            }
            if let Some(r) = wk.root
                && !wk.muxes.contains_key(&r)
            {
                leaves.insert(r);
            }
        }
        let mut cnf = Cnf::new(vars.len());
        let bits = (leaves.len() - 1).bit_width().max(1) as usize;
        let t = cnf.t;
        let code: BTreeMap<Slot, Vec<Lit>> = leaves
            .iter()
            .enumerate()
            .map(|(i, s)| {
                (
                    *s,
                    (0..bits)
                        .map(|j| if i >> j & 1 == 1 { t } else { !t })
                        .collect(),
                )
            })
            .collect();
        let x = cnf.side(a, &wa, qs, &vars, &code);
        let y = cnf.side(b, &wb, qs, &vars, &code);
        let mut any = Vec::with_capacity(bits);
        for (p, r) in x.iter().zip(&y) {
            let d = cnf.fresh();
            cnf.s.add_clause(&[!d, *p, *r]);
            cnf.s.add_clause(&[!d, !*p, !*r]);
            any.push(d);
        }
        cnf.s.add_clause(&any);
        match cnf.s.solve(&[], Budget::conflicts(budget.conflicts), job)? {
            SatResult::Unsat(_) => {}
            SatResult::Exhausted => {
                return Ok(Verdict::Unfinished(
                    vars.len(),
                    Limit::Conflicts(budget.conflicts),
                ));
            }
            SatResult::Sat(model) => {
                let assign: Vec<bool> = cnf.vars.iter().map(|l| model.lit_value(*l)).collect();
                return match differs(&assign) {
                    Some(e) => Ok(Verdict::Differs(e)),
                    None => Err(Diagnostic::new(
                        SYN0119,
                        format!(
                            "{what}: the SAT model of the proof of a redundant hold is not a difference of the walk"
                        ),
                    )),
                };
            }
        }
    }
    Ok(Verdict::Same)
}

/// `v` is the whole value `q`, through `extract` and `concat` only.
pub(super) fn is_whole(ir: &WordIr, idx: &Concats, v: ValueId, q: ValueId, limit: usize) -> bool {
    let mut stack = vec![(
        Slot {
            v,
            lo: 0,
            w: ir.value_width(q),
        },
        0,
    )];
    let mut n = 0;
    while let Some((s, at)) = stack.pop() {
        n += 1;
        if n > limit {
            return false;
        }
        match resolve(ir, idx, s) {
            Res::At(r) => {
                if (r.v, r.lo) != (q, at) {
                    return false;
                }
            }
            Res::Cut(c, k) => {
                stack.push((Slot { w: k, ..c }, at));
                stack.push((
                    Slot {
                        v: c.v,
                        lo: c.lo + k,
                        w: c.w - k,
                    },
                    at + k,
                ));
            }
        }
    }
    true
}

/// Some bits of `q` can reach `x` through `extract`, `concat` and the arms of multiplexers, or
/// the search passed `limit` values. When none can, `x` never equals `q` and there is nothing
/// to prove.
fn touches(ir: &WordIr, x: ValueId, q: ValueId, limit: usize) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![x];
    while let Some(v) = stack.pop() {
        if v == q || seen.len() > limit {
            return true;
        }
        if !seen.insert(v) {
            continue;
        }
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Extract | OpKind::Concat => stack.extend(ir.op_args(op)),
            OpKind::Mux => stack.extend(&ir.op_args(op)[1..]),
            _ => {}
        }
    }
    false
}

/// The hold on top of `d`, if any: (select, the select value that loads, the data it loads).
fn top_hold(
    ir: &WordIr,
    idx: &Concats,
    d: ValueId,
    q: ValueId,
    limit: usize,
) -> Option<(ValueId, bool, ValueId)> {
    let op = ir.value_op(d);
    if ir.op_kind(op) != OpKind::Mux {
        return None;
    }
    let a = ir.op_args(op);
    if a[1] == a[2] {
        return None;
    }
    if is_whole(ir, idx, a[2], q, limit) {
        Some((a[0], true, a[1]))
    } else if is_whole(ir, idx, a[1], q, limit) {
        Some((a[0], false, a[2]))
    } else {
        None
    }
}

/// A register whose redundant hold was not removed because its proof did not finish.
fn unfinished_note(
    ir: &WordIr,
    m: WModuleId,
    op: OpId,
    selects: usize,
    limit: Limit,
) -> Diagnostic {
    let why = match limit {
        Limit::Conflicts(n) => format!("its proof did not finish within {n} conflicts"),
        Limit::Ops(n) => format!("it reads more than {n} multiplexers and control ops"),
    };
    Diagnostic::new(
        SYN0118,
        format!(
            "module {}: register {:?} keeps a hold that its data may already make: the proof over {selects} selects did not finish, {why}",
            ir.module_name(m),
            reg_name(ir, op)
        ),
    )
}

fn reg_name(ir: &WordIr, op: OpId) -> &str {
    ir.str(sc_word::StrId::new(ir.op_attr(op)[1]))
}

/// What [`fold`] did to one register.
#[derive(Default)]
pub(super) struct Folded {
    /// Hold multiplexers and enables removed.
    pub holds: u32,
    /// The hold multiplexers removed from the data.
    pub removed: Vec<OpId>,
    /// The note `SYN0118` when a proof did not finish.
    pub note: Option<Diagnostic>,
}

/// Removes the redundant holds of register `op` of module `m`, as the module documentation
/// says, and checks the register after the change against its operands before.
///
/// # Errors
/// `SYN0117` when the check finds a difference, `SYN0119` for a model that the walk does not
/// confirm, `KRN0002` or `KRN0003` from `job`, a diagnostic of the Word IR builder.
pub(super) fn fold(
    ir: &mut WordIr,
    idx: &Concats,
    m: WModuleId,
    op: OpId,
    budget: ProofBudget,
    job: &Job,
    fault: ControlFault,
) -> Result<Folded, Diagnostic> {
    let mut out = Folded::default();
    let Some((d0, en0, reset)) = reg_parts(ir, op) else {
        return Ok(out);
    };
    let q = ValueId::new(ir.op_results(op).start);
    let (mut d, mut en) = (d0, en0);
    let what = format!(
        "module {}: register {:?}",
        ir.module_name(m),
        reg_name(ir, op)
    );
    let holds = |x: ValueId, c: ValueId, want: bool, ir: &WordIr, enable: bool| {
        let unproved = if enable {
            fault == ControlFault::EnableUnproved
        } else {
            fault == ControlFault::HoldUnproved
        };
        if unproved {
            return Ok(Verdict::Same);
        }
        if !touches(ir, x, q, budget.ops) {
            return Ok(Verdict::Differs(String::new()));
        }
        let a = Side::data(ir, idx, x, Some((c, want)));
        let b = Side::data(ir, idx, q, None);
        compare(&a, &b, q, &what, budget, job)
    };
    // The holds on top of the data, outermost first.
    while let Some((s, loads, x)) = top_hold(ir, idx, d, q, budget.ops) {
        match holds(x, s, !loads, ir, false)? {
            Verdict::Same => {
                out.removed.push(ir.value_op(d));
                out.holds += 1;
                d = x;
            }
            Verdict::Differs(_) => break,
            Verdict::Unfinished(n, limit) => {
                out.note = Some(unfinished_note(ir, m, op, n, limit));
                break;
            }
        }
    }
    // The enable, unless a reset acts under it.
    if let Some(e) = en
        && (fault == ControlFault::EnableUnderResetDropped
            || !matches!(reset, Some((ResetKind::SyncEn, _, _))))
        && out.note.is_none()
    {
        match holds(d, e, false, ir, true)? {
            Verdict::Same => {
                en = None;
                out.holds += 1;
            }
            Verdict::Differs(_) => {}
            Verdict::Unfinished(n, limit) => {
                out.note = Some(unfinished_note(ir, m, op, n, limit));
            }
        }
    }
    if out.holds == 0 {
        return Ok(out);
    }
    let reset_of = |r: Option<(ResetKind, ValueId, ValueId)>| {
        r.map(|(kind, signal, value)| sc_word::Reset {
            kind,
            signal,
            value,
        })
    };
    ir.set_reg_controls(op, d, en, reset_of(reset))?;
    let before = Side::next(ir, idx, d0, en0, reset);
    let after = Side::next(ir, idx, d, en, reset);
    match compare(&before, &after, q, &what, budget, job)? {
        Verdict::Same => Ok(out),
        Verdict::Differs(why) => Err(Diagnostic::new(
            SYN0117,
            format!(
                "module {}: the redundant holds removed from register {:?} were not redundant: {why}",
                ir.module_name(m),
                reg_name(ir, op)
            ),
        )),
        Verdict::Unfinished(n, limit) => {
            ir.set_reg_controls(op, d0, en0, reset_of(reset))?;
            Ok(Folded {
                holds: 0,
                removed: Vec::new(),
                note: Some(unfinished_note(ir, m, op, n, limit)),
            })
        }
    }
}

/// Checks exactly that every register of `after` whose operands differ from `before` has the
/// same next state, run by run over the bits it chooses from, for every value of the atoms of
/// its selects and controls, with the same clock and reset. This is the check that the pass
/// makes after each change, on two whole Word IRs whose ops are paired by ID. Returns the
/// number of registers whose check did not finish within `budget`.
///
/// # Errors
/// `SYN0117` for the first register that differs, or whose clock or asynchronous reset changed; `SYN0119`;
/// `KRN0002` or `KRN0003` from `job`.
pub fn verify_holds(
    before: &WordIr,
    after: &WordIr,
    budget: ProofBudget,
    job: &Job,
) -> Result<usize, Diagnostic> {
    let mut unfinished = 0;
    for m in before.modules() {
        if before.is_library(m) {
            continue;
        }
        let (bi, ai) = (Concats::of_module(before, m), Concats::of_module(after, m));
        for op in before.ops_of(m) {
            if before.op_kind(op) != OpKind::Reg
                || (before.op_args(op) == after.op_args(op)
                    && before.op_attr(op) == after.op_attr(op))
            {
                continue;
            }
            let fail = |why: String| {
                Diagnostic::new(
                    SYN0117,
                    format!(
                        "module {}: the redundant holds removed from register {:?} were not redundant: {why}",
                        before.module_name(m),
                        reg_name(before, op)
                    ),
                )
            };
            let (Some((da, ea, ra)), Some((db, eb, rb))) =
                (reg_parts(before, op), reg_parts(after, op))
            else {
                return Err(fail("it is not a valid register on both sides".into()));
            };
            let asynchronous =
                |r: Option<(ResetKind, ValueId, ValueId)>| r.filter(|r| r.0 == ResetKind::Async);
            if before.op_args(op)[0] != after.op_args(op)[0] || asynchronous(ra) != asynchronous(rb)
            {
                return Err(fail("its clock or its asynchronous reset changed".into()));
            }
            let q = ValueId::new(before.op_results(op).start);
            let a = Side::next(before, &bi, da, ea, ra);
            let b = Side::next(after, &ai, db, eb, rb);
            let what = format!(
                "module {}: register {:?}",
                before.module_name(m),
                reg_name(before, op)
            );
            match compare(&a, &b, q, &what, budget, job)? {
                Verdict::Same => {}
                Verdict::Differs(why) => return Err(fail(why)),
                Verdict::Unfinished(..) => unfinished += 1,
            }
        }
    }
    Ok(unfinished)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_word::OpSpec;

    /// A `concat` of 40 inputs of 1 to 3 bits, so that the table is used.
    fn wide() -> (WordIr, WModuleId, ValueId) {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let parts: Vec<ValueId> = (0..40u32)
            .map(|i| {
                let op = ir
                    .add_op(
                        m,
                        OpSpec::Input {
                            name: &format!("i{i}"),
                            width: 1 + i % 3,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                ValueId::new(ir.op_results(op).start)
            })
            .collect();
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                },
                None,
                None,
            )
            .unwrap();
        let v = ValueId::new(ir.op_results(op).start);
        (ir, m, v)
    }

    fn same(a: &Res, b: &Res) -> bool {
        match (a, b) {
            (Res::At(x), Res::At(y)) => x == y,
            (Res::Cut(x, i), Res::Cut(y, j)) => x == y && i == j,
            _ => false,
        }
    }

    #[test]
    fn the_table_finds_what_the_scan_finds() {
        let (ir, m, v) = wide();
        let idx = Concats::of_module(&ir, m);
        assert!(!idx.parts.is_empty(), "the concat is indexed");
        let none = Concats::default();
        let total = ir.value_width(v);
        for lo in 0..total {
            for w in 1..=total - lo {
                let s = Slot { v, lo, w };
                assert!(
                    same(&resolve(&ir, &idx, s), &resolve(&ir, &none, s)),
                    "lo {lo} w {w}"
                );
            }
        }
    }
}
