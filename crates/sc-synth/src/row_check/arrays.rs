//! The row check of `flatten_array_reg` and `retype_array_reg`.
//!
//! Both passes give a register of the Word IR another type over the same bits: the rows of a
//! table are read as their slots (`flatten_array_reg`), or a flat register is read as an array
//! of elements (`retype_array_reg`). What they change outside the register is the reads of it.
//! The check decides, by the equivalence checker (SAT under `sat.inproc_conflicts`, the scratch
//! modules and the miter of the checks of `sroa` and `memory_map`), that nothing else changed:
//!
//! - for each register, its next state: for each row of the register before (or slice of the flat
//!   value), the value of the row against the value of the elements of the register after that
//!   are the bits of the row. The side before builds a row from the ops of the data one row at a
//!   time (`Side::build_row`, no model of the array); the side after does the same on the new
//!   array. The inputs are the same on both sides: the row before is the elements after
//!   joined (`Rows::regroup` and `Rows::flat_old`);
//! - for each register, the value of its reset, and its clock, enable and reset signal;
//! - for each value that the pass replaced (a read, a `bitcast` of the register to an integer,
//!   or the array that replaced a cast), the replaced value against the value that stands for it
//!   after the pass. An array is compared row by row.
//!
//! Every other op is the same op over the same operands, with the operand values of the pairs
//! above, so the result is the input as far as the pass changed it.
//!
//! Cost and memory: the rows of a register are cut into ranges by cost, and the pairs into
//! chunks, a fixed function of the evidence, so the answers do not depend on the threads. Each
//! range or chunk is one parallel task that builds its two scratch modules (the cones of its
//! rows or values, each op once) and decides its units one after the other with its own
//! solver, so the peak is the threads times the largest range.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_kernel::{Env, try_map_costed};
use craft_sat::{Budget, SatKnobs};
use craft_word::{OpId, OpKind, OpSpec, Ty, ValueId, WModuleId, WordIr};

use super::{Built, Demand, RowHooks, Rows, Side, Unit, Verdict, check_unit, miter_units};
use crate::codes::SYN1702;
use crate::sroa::Remap;

/// How the register after reads the bits of the register before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regroup {
    /// A row of the array before is `slots` elements after.
    Slots(u32),
    /// The flat register before is the elements after.
    Flat,
}

/// A register of the check.
#[derive(Clone, Debug)]
pub struct ArrayReg {
    /// The module.
    pub module: WModuleId,
    /// The name of the module.
    pub module_name: String,
    /// The register before and after.
    pub old: OpId,
    /// The register after.
    pub new: OpId,
    /// The name of the register before.
    pub name: String,
    /// The elements after and their width.
    pub n: u32,
    /// The width of an element after.
    pub w: u32,
    /// How the bits are regrouped.
    pub how: Regroup,
}

/// A value that the pass replaced, as it is before and after (the number after the reorder).
#[derive(Clone, Debug)]
pub struct ReplacedValue {
    /// The module.
    pub module: WModuleId,
    /// The value before.
    pub old: ValueId,
    /// The value after.
    pub new: ValueId,
}

/// What the check reads of a run of a pass on array registers.
#[derive(Clone, Debug, Default)]
pub struct ArrayEvidence {
    /// The registers that the pass changed.
    pub regs: Vec<ArrayReg>,
    /// The values that it replaced.
    pub pairs: Vec<ReplacedValue>,
    /// Where the values of each module went, by the number of the module.
    pub remaps: BTreeMap<u32, Remap>,
}

/// The state of a check: the warnings and counts of the last run.
#[derive(Debug, Default)]
pub struct ArrayCheck {
    rest: Mutex<Vec<Diagnostic>>,
    undecided: AtomicU32,
    hooks: RowHooks,
}

impl ArrayCheck {
    /// A check with the hooks `hooks` (tests only).
    #[must_use]
    pub fn with_hooks(hooks: RowHooks) -> ArrayCheck {
        ArrayCheck {
            hooks,
            ..ArrayCheck::default()
        }
    }

    /// The warnings of the last run (`SYN1702`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// The units of the last run that the budget did not decide.
    pub fn take_undecided(&self) -> u32 {
        self.undecided.swap(0, Ordering::SeqCst)
    }

    /// The most `rows * width` bits of one range of rows.
    const RANGE_BITS: u64 = 1 << 12;
    /// The most pairs of one task.
    const CHUNK: usize = 32;

    /// Decides the evidence: an error (`SYN1701` or `SYN1703`) for a difference, a warning
    /// (`SYN1702`) and a count for a unit that the budget leaves open.
    ///
    /// # Errors
    /// `SYN1701` or `SYN1703` for a unit that differs, and the errors of the scratch modules.
    pub fn run(
        &self,
        (before, after): (&WordIr, &WordIr),
        ev: &ArrayEvidence,
        env: &Env,
    ) -> Result<(), Diagnostic> {
        let sat = SatKnobs::from_values(&env.knobs)?;
        let budget = Budget::conflicts(
            self.hooks
                .conflicts
                .unwrap_or_else(|| u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        );
        let rows = rows_of(before, after, ev);
        let none = Remap::default();
        let mut tasks: Vec<Task> = Vec::new();
        for (ri, r) in ev.regs.iter().enumerate() {
            let per_row = u64::from(rows_width(before, r)).max(1);
            let rows_n = rows_count(before, r);
            let size = u32::try_from((Self::RANGE_BITS / per_row).max(1)).unwrap_or(u32::MAX);
            for c in 0..rows_n.div_ceil(size) {
                tasks.push(Task::Rows {
                    reg: ri,
                    range: c * size..((c + 1) * size).min(rows_n),
                    first: c == 0,
                });
            }
        }
        for c in 0..ev.pairs.len().div_ceil(Self::CHUNK) {
            tasks.push(Task::Pairs(
                c * Self::CHUNK..((c + 1) * Self::CHUNK).min(ev.pairs.len()),
            ));
        }
        let verdicts = try_map_costed(
            &tasks,
            |t| match t {
                Task::Rows { reg, range, .. } => {
                    u64::from(range.end - range.start)
                        * u64::from(rows_width(before, &ev.regs[*reg]))
                        + 1
                }
                Task::Pairs(r) => (r.end - r.start) as u64 + 1,
            },
            |_, t| {
                let remap = |m: WModuleId| ev.remaps.get(&m.raw()).unwrap_or(&none);
                let name = |m: &str| m.to_owned();
                match t {
                    Task::Rows { reg, range, first } => {
                        let r = &ev.regs[*reg];
                        run_rows(
                            (before, after),
                            &rows,
                            r,
                            (range.clone(), *first),
                            (remap(r.module), name(&r.module_name)),
                            (budget, env, self.hooks),
                        )
                    }
                    Task::Pairs(range) => {
                        let mut v = Verdict::default();
                        let mut by_module: BTreeMap<u32, Vec<&ReplacedValue>> = BTreeMap::new();
                        for p in &ev.pairs[range.clone()] {
                            by_module.entry(p.module.raw()).or_default().push(p);
                        }
                        for (m, ps) in by_module {
                            let module = WModuleId::new(m);
                            let got = run_pairs(
                                (before, after),
                                &rows,
                                &ps,
                                (remap(module), after.module_name(module).to_owned()),
                                (budget, env, self.hooks),
                            )?;
                            v.units += got.units;
                            v.undecided += got.undecided;
                            v.first = v.first.or(got.first);
                        }
                        Ok(v)
                    }
                }
            },
        )?;
        let mut open = 0;
        let mut rest = self
            .rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for v in verdicts {
            open += v.undecided;
            if let Some(f) = v.first {
                rest.push(Diagnostic::new(
                    SYN1702,
                    format!("{f}: the equivalence checker did not decide it within its budget"),
                ));
            }
        }
        self.undecided.fetch_add(open, Ordering::SeqCst);
        Ok(())
    }
}

/// One unit of work.
enum Task {
    Rows {
        reg: usize,
        range: std::ops::Range<u32>,
        first: bool,
    },
    Pairs(std::ops::Range<usize>),
}

/// The rows that the check compares: the rows before for a regrouped table, the elements for a
/// flat register.
fn rows_count(before: &WordIr, r: &ArrayReg) -> u32 {
    match (
        r.how,
        before.value_ty(ValueId::new(before.op_results(r.old).start)),
    ) {
        (Regroup::Slots(_), Ty::Array { len, .. }) => len,
        _ => r.n,
    }
}

/// The width of what is compared in one row.
fn rows_width(before: &WordIr, r: &ArrayReg) -> u32 {
    match r.how {
        Regroup::Slots(s) => r.w * s,
        Regroup::Flat => {
            let _ = before;
            r.w
        }
    }
}

/// The row tables of the evidence.
fn rows_of(before: &WordIr, after: &WordIr, ev: &ArrayEvidence) -> Rows {
    let mut t = Rows::default();
    for r in &ev.regs {
        let id = r.old.raw();
        let qb = ValueId::new(before.op_results(r.old).start);
        let qa = ValueId::new(after.op_results(r.new).start);
        match r.how {
            Regroup::Slots(s) => {
                let rows_n = rows_count(before, r);
                t.old.insert(qb.raw(), (id, rows_n, r.w * s));
                t.regroup.insert(id, s);
            }
            Regroup::Flat => {
                t.flat_old.insert(qb.raw(), (id, r.n, r.w));
            }
        }
        t.arr_after.insert(qa.raw(), (id, r.n, r.w));
    }
    t
}

/// The units of the rows `range` of one register (and, with `first`, its reset and controls).
fn run_rows(
    (before, after): (&WordIr, &WordIr),
    rows: &Rows,
    r: &ArrayReg,
    (range, first): (std::ops::Range<u32>, bool),
    (remap, name): (&Remap, String),
    (budget, env, hooks): (Budget, &Env, RowHooks),
) -> Result<Verdict, Diagnostic> {
    let limit = before.value_count();
    let mut b = Side::new(before, rows, false, &name, remap, limit)?;
    let mut a = Side::new(after, rows, true, &name, remap, limit)?;
    let (bargs, aargs) = (before.op_args(r.old), after.op_args(r.new));
    let shape = before.reg_shape(r.old);
    if shape != after.reg_shape(r.new) {
        return Err(b.refuse(&format!(
            "register {:?} has other controls after the pass",
            r.name
        )));
    }
    let mut units: Vec<Unit> = Vec::new();
    let mut cost: Vec<u64> = Vec::new();
    let mut parts: Vec<(usize, &str)> = vec![(1, "data")];
    if let Some(s) = shape
        && s.reset.is_some()
    {
        parts.push((2 + usize::from(s.enable) + 1, "reset value"));
    }
    for k in range {
        for (at, what) in &parts {
            let (bv, av) = row_pair((&mut b, &mut a), r, (bargs[*at], aargs[*at]), k)?;
            cost.push(u64::from(rows_width(before, r)) + 1);
            units.push(Unit {
                what: format!("{what} of row {k} of register {:?}", r.name),
                before: bv,
                after: av,
            });
        }
    }
    if first && let Some(s) = shape {
        let mut signals: Vec<(usize, &str)> = vec![(0, "clock")];
        if s.enable {
            signals.push((2, "enable"));
        }
        if s.reset.is_some() {
            signals.push((2 + usize::from(s.enable), "reset signal"));
        }
        for (at, what) in signals {
            let bv = b.value(bargs[at])?;
            let av = a.value(aargs[at])?;
            cost.push(2);
            units.push(Unit {
                what: format!("the {what} of register {:?}", r.name),
                before: bv,
                after: av,
            });
        }
    }
    decide(
        &miter_units(b, a, units, cost)?,
        &name,
        (budget, env, hooks),
    )
}

/// Row `k` of the array value `bv` of the side before and the elements of the array value `av`
/// of the side after that are its bits, as one scratch value each.
fn row_pair(
    (before_side, after_side): (&mut Side<'_>, &mut Side<'_>),
    reg: &ArrayReg,
    (old_val, new_val): (ValueId, ValueId),
    row: u32,
) -> Result<(ValueId, ValueId), Diagnostic> {
    match reg.how {
        Regroup::Slots(slots) => {
            let before = before_side.resolve(Demand::Row {
                arr: old_val,
                k: row,
                w: reg.w * slots,
            })?;
            let mut parts = Vec::with_capacity(slots as usize);
            for slot in (0..slots).rev() {
                parts.push(after_side.resolve(Demand::Row {
                    arr: new_val,
                    k: row * slots + slot,
                    w: reg.w,
                })?);
            }
            let after = join(after_side, &parts)?;
            Ok((before, after))
        }
        Regroup::Flat => {
            let before = before_side.resolve(Demand::Slice {
                val: old_val,
                lo: row * reg.w,
                w: reg.w,
            })?;
            let after = after_side.resolve(Demand::Row {
                arr: new_val,
                k: row,
                w: reg.w,
            })?;
            Ok((before, after))
        }
    }
}

/// The parts (the last the least significant) as one value.
fn join(side: &mut Side<'_>, parts: &[ValueId]) -> Result<ValueId, Diagnostic> {
    if parts.len() == 1 {
        return Ok(parts[0]);
    }
    side.add(OpSpec::Nary {
        kind: OpKind::Concat,
        args: parts,
    })
}

/// The units of some replaced values of one module.
fn run_pairs(
    (before, after): (&WordIr, &WordIr),
    rows: &Rows,
    pairs: &[&ReplacedValue],
    (remap, name): (&Remap, String),
    (budget, env, hooks): (Budget, &Env, RowHooks),
) -> Result<Verdict, Diagnostic> {
    let limit = before.value_count();
    let mut b = Side::new(before, rows, false, &name, remap, limit)?;
    let mut a = Side::new(after, rows, true, &name, remap, limit)?;
    let mut units: Vec<Unit> = Vec::new();
    let mut cost: Vec<u64> = Vec::new();
    for p in pairs {
        if before.value_ty(p.old) != after.value_ty(p.new) {
            return Err(b.refuse(&format!(
                "the replaced value {} has another type after the pass",
                p.old
            )));
        }
        match before.value_ty(p.old) {
            Ty::Int(w) => {
                let bv = b.value(p.old)?;
                let av = a.value(p.new)?;
                cost.push(u64::from(w) + 1);
                units.push(Unit {
                    what: format!("the replaced value {}", p.old),
                    before: bv,
                    after: av,
                });
            }
            Ty::Array { len, elem } => {
                for k in 0..len {
                    let bv = b.resolve(Demand::Row {
                        arr: p.old,
                        k,
                        w: elem,
                    })?;
                    let av = a.resolve(Demand::Row {
                        arr: p.new,
                        k,
                        w: elem,
                    })?;
                    cost.push(u64::from(elem) + 1);
                    units.push(Unit {
                        what: format!("row {k} of the replaced array {}", p.old),
                        before: bv,
                        after: av,
                    });
                }
            }
        }
    }
    decide(
        &miter_units(b, a, units, cost)?,
        &name,
        (budget, env, hooks),
    )
}

/// Decides every unit of a built miter, one solver call for each bit of a unit.
fn decide(
    built: &Built<'_>,
    name: &str,
    (budget, env, hooks): (Budget, &Env, RowHooks),
) -> Result<Verdict, Diagnostic> {
    let mut v = Verdict::default();
    for i in 0..built.units.len() {
        let got = check_unit(built, name, i, (budget, &env.job, hooks))?;
        v.units += got.units;
        v.undecided += got.undecided;
        v.first = v.first.or(got.first);
    }
    Ok(v)
}
