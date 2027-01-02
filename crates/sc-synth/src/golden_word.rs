//! The frozen Word IR as the golden side of `synth.check` lowers it.
//!
//! The frozen copy holds the ops that the frontend gives the passes of the stage `lower` to take
//! apart: `memory` with its ports, values of array type, `array_get`, `array_inject` and the
//! extract at a computed start (`shiftx`). `lower` refuses them, so the golden side takes them
//! apart first, through the mechanical forms that the netlist side starts from:
//!
//! 1. `memory_map`, `retype_array_reg`, `flatten_array_reg` and `sroa`, run through
//!    `craft_pass::run_pass` with their evidence and their row checks (`MemoryMapRefinement`,
//!    `RetypeRefinement`, `FlattenRefinement`, `SroaRefinement`: SAT against `craft-word-model`).
//!    `retype_array_reg` and `flatten_array_reg` run only if the stage `lower` ran them
//!    (`Tops::arrays`), so the reads that the netlist side no longer has are gone here too, and
//!    a stage that did not run them leaves no record without a free value;
//! 2. `expand_array_get` and `expand_shiftx` in their golden configuration
//!    ([`ExpandCfg::for_golden`], [`ShiftxCfg::for_golden`]): every op is its `mech` form (a
//!    constant index through the `TermBuilder` fold, the same constructor the netlist side
//!    uses, so both sides hold the same free value for the same index), with no decoded form,
//!    no tree and no record, through `run_pass` with [`GoldenExpandRefinement`]: each form is
//!    compared with the op as the Word IR defines it by a miter of `craft-word-model`.
//!
//! The checks run whatever `run.self_check` says: the golden side is the reference of the
//! sign-off of the flow, and shared code (`mech`, the row builders) is no check of itself. They
//! run on the job of the check (cancel, and the work of the passes), with the budget
//! `sat.inproc_conflicts` of the default knobs.
//!
//! What is left of the free values (`undef`) after that is refined by the records of the netlist
//! side (option C of the plan): every refinement a pass of `synthesize` made is a record (the
//! anchor of the free value, a constant or "the other arm of its one `mux`", or an alias to the
//! anchor that it was merged into, which is followed to the record of its representative), the
//! golden side applies them, and the comparison stays two-valued. A constant replaces the `undef` op
//! (one `const` for each value and module); the other arm is one `set_arg` of its `mux`. A record is a claim
//! the comparison tests: a wrong one makes the check fail. A record that no free value of the
//! golden side reaches is [`SYN1717`]. A free value that is read and that no record refines is [`SYN1715`]: `lower` refuses
//! `undef` and `freeze`, so none is left, and none is a free input. A free value that nothing
//! reads needs no record. `SYN1715` is about `undef` ops only: a division by a value that is zero and a
//! `onehot_mux` whose select is not one-hot are free values of the op, the same on both sides, and
//! need no record. A `freeze` is its operand once the free values are refined.
//!
//! Cost: one parallel scan of the op kinds, one parallel scan of each module
//! (`try_map_costed`, results in module order), then the edits, which are one `set_arg` for each
//! record that takes the other arm and one table entry for each constant: linear in the records.
//! Nothing is sized by the design except the scans, which hold no array per op. The passes are
//! the parallel ones of the flow; the cost of their checks is stated in `golden_check.rs` and
//! the row checks.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use craft_db::Design;
use craft_kernel::{Job, try_map_costed};
use craft_pass::run_pass;
use craft_word::{
    Anchor, Bits, OpId, OpKind, OpSpec, UNDEF_RECORDS, UndefRecords, ValueId, WModuleId, WordIr,
    undef::Value,
};

use crate::codes::{SYN1715, SYN1716, SYN1717, SYN1720};
use crate::expand_array_get::{ExpandArrayGet, ExpandCfg, ExpandFault};
use crate::expand_shiftx::{ExpandShiftx, ShiftxCfg};
use crate::flatten_array_reg::{FlattenArrayReg, FlattenFault, FlattenRefinement};
use crate::golden_check::GoldenExpandRefinement;
use crate::host::host_env;
use crate::memory_map::{MemoryMap, MemoryMapCfg, MemoryMapFault};
use crate::retype_array_reg::{RetypeArrayReg, RetypeFault, RetypeRefinement};
use crate::row_check::{MemoryMapRefinement, SroaRefinement};
use crate::sroa::{Sroa, SroaCfg};
use crate::word::WordSubject;

/// Faults of the tests: a pass of the golden side with a bug in code that the netlist side
/// shares.
#[derive(Copy, Clone, Debug, Default)]
pub struct GoldenFaults {
    /// A fault of `memory_map`.
    pub memory_map: Option<MemoryMapFault>,
    /// A fault of `retype_array_reg`.
    pub retype: Option<RetypeFault>,
    /// A fault of `flatten_array_reg`.
    pub flatten: Option<FlattenFault>,
    /// A fault of `expand_array_get`.
    pub expand: Option<ExpandFault>,
    /// The conflict budget of the checks of the passes (`sat.inproc_conflicts`); the default
    /// budget of the knob when `None`. A test gives 0 to leave every proof open.
    pub conflicts: Option<u64>,
    /// A test hook: a free value with no record is left in the Word IR, not `SYN1715`. The
    /// result is not lowerable.
    pub free_ok: bool,
}

/// The golden Word IR ready for the lowering.
#[derive(Debug)]
pub struct GoldenWord {
    /// The Word IR with the mechanical forms and the records of the other arm applied.
    pub ir: WordIr,
    /// The warnings of the checks of the passes (budgets that left an op open).
    pub notes: Vec<Diagnostic>,
    /// The proofs of the checks that the budget did not decide (`SYN1719`, `SYN1720`). The netlist
    /// side is built by the same code, so each leaves the verdict of `synth.check` open: the
    /// caller counts them into the outputs reported as not proved.
    pub open: u64,
}

/// Whether `ir` holds an op that the golden passes take apart.
fn holds_new_ops(ir: &WordIr) -> Result<bool, Diagnostic> {
    let modules: Vec<WModuleId> = ir
        .modules()
        .into_iter()
        .filter(|m| !ir.is_library(*m))
        .collect();
    let found = try_map_costed(
        &modules,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| {
            Ok(ir.ops_of(*m).into_iter().any(|op| {
                matches!(
                    ir.op_kind(op),
                    OpKind::Memory
                        | OpKind::ReadPort
                        | OpKind::WritePort
                        | OpKind::ArrayGet
                        | OpKind::Shiftx
                ) || ir
                    .op_results(op)
                    .any(|v| ir.value_ty(ValueId::new(v)).is_array())
            }))
        },
    )?;
    Ok(found.into_iter().any(|b| b))
}

/// The frozen Word IR with the mechanical forms of the new ops taken apart and the records of
/// the netlist side applied, or `None` when there is nothing to do (no new op, no record and no
/// strictness), so the lowering reads the frozen copy itself.
///
/// # Errors
/// The first error of a mechanical pass or of its check ([`SYN1718`](crate::codes::SYN1718) for a
/// form that differs from its op), [`SYN1716`] for a record that cannot be applied, [`SYN1717`]
/// for a record no free value reaches and [`SYN1715`] for a free value that is read and has no record.
pub fn golden_word(
    golden: &WordIr,
    design: &Design,
    job: &Job,
) -> Result<Option<GoldenWord>, Vec<Diagnostic>> {
    golden_word_with(golden, design, job, GoldenFaults::default())
}

/// [`golden_word`] with the faults of the tests.
///
/// # Errors
/// As [`golden_word`].
pub fn golden_word_with(
    golden: &WordIr,
    design: &Design,
    job: &Job,
    faults: GoldenFaults,
) -> Result<Option<GoldenWord>, Vec<Diagnostic>> {
    let records = design.ext::<UndefRecords>(&UNDEF_RECORDS);
    let new_ops = holds_new_ops(golden).map_err(|d| vec![d])?;
    let mut notes = Vec::new();
    let mut open = 0u64;
    let expanded = if new_ops {
        Some(expand(golden, design, job, faults, &mut notes, &mut open)?)
    } else {
        None
    };
    let rows = records.map(by_module).unwrap_or_default();
    let ir_ref = expanded.as_ref().map_or(golden, |s| &s.ir);
    // One read-only scan of each module, in parallel.
    let modules: Vec<WModuleId> = ir_ref
        .modules()
        .into_iter()
        .filter(|m| !ir_ref.is_library(*m))
        .collect();
    let plans = try_map_costed(
        &modules,
        |m| ir_ref.ops_of(*m).len() as u64,
        |_, m| plan_module(ir_ref, *m, rows.get(ir_ref.module_name(*m))),
    )
    .map_err(|d| vec![d])?;
    unmatched(ir_ref, &rows, &modules, &plans)?;
    let total: usize = plans.iter().map(|p| p.left.len()).sum();
    if !faults.free_ok
        && let Some((m, p)) = modules.iter().zip(&plans).find(|(_, p)| !p.left.is_empty())
    {
        return Err(vec![Diagnostic::new(
            SYN1715,
            format!(
                "module {}: the free value of anchor {} has no record of its refinement{}",
                ir_ref.module_name(*m),
                p.left[0],
                if total == 1 {
                    String::new()
                } else {
                    format!(" ({} more)", total - 1)
                }
            ),
        )]);
    }
    if plans.iter().all(Plan::is_empty) && expanded.is_none() {
        return Ok(None);
    }
    let mut ir = match expanded {
        Some(s) => s.ir,
        None => golden.thawed(),
    };
    for (m, p) in modules.iter().zip(plans) {
        apply_plan(&mut ir, *m, &p).map_err(|d| vec![d])?;
    }
    Ok(Some(GoldenWord { ir, notes, open }))
}

/// The edits of one module: the free values become constants (one `const` for each value), the
/// `mux` that takes the other arm reads it, every `freeze` is its operand, and the free values and
/// the `freeze` ops go.
fn apply_plan(ir: &mut WordIr, m: WModuleId, p: &Plan) -> Result<(), Diagnostic> {
    let mut made: BTreeMap<Vec<u32>, ValueId> = BTreeMap::new();
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    for (op, bits) in &p.consts {
        let key: Vec<u32> = std::iter::once(bits.width())
            .chain(bits.words().iter().copied())
            .collect();
        let c = if let Some(c) = made.get(&key) {
            *c
        } else {
            let c = ir.add_op(m, OpSpec::Const(bits), None, None)?;
            let v = ValueId::new(ir.op_results(c).start);
            made.insert(key, v);
            v
        };
        map.insert(ValueId::new(ir.op_results(*op).start), c);
    }
    ir.replace_uses_map(&map)?;
    for (user, i, other) in &p.arms {
        ir.set_arg(*user, *i, *other)?;
    }
    let mut fmap: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    for f in &p.freezes {
        let mut t = ir.op_args(*f)[0];
        while ir.op_kind(ir.value_op(t)) == OpKind::Freeze {
            t = ir.op_args(ir.value_op(t))[0];
        }
        fmap.insert(ValueId::new(ir.op_results(*f).start), t);
    }
    ir.replace_uses_map(&fmap)?;
    let dead: Vec<OpId> = p
        .consts
        .iter()
        .map(|(o, _)| *o)
        .chain(p.dead.iter().copied())
        .chain(p.freezes.iter().copied())
        .collect();
    ir.kill_ops(&dead)?;
    if !made.is_empty() {
        let order = ir.topological_order(m);
        ir.reorder_module(m, &order)?;
    }
    Ok(())
}

/// The passes, through the runner with their checks always on.
fn expand(
    golden: &WordIr,
    design: &Design,
    job: &Job,
    faults: GoldenFaults,
    notes: &mut Vec<Diagnostic>,
    open: &mut u64,
) -> Result<WordSubject, Vec<Diagnostic>> {
    let mut env = host_env("synth.check");
    env.knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    if let Some(n) = faults.conflicts {
        env.knobs.insert(
            "sat.inproc_conflicts".to_owned(),
            KnobValue::Int(i64::try_from(n).unwrap_or(i64::MAX)),
        );
    }
    env.job = job.child(None);
    let mut subject = WordSubject {
        ir: golden.thawed(),
        regions: design.dp_regions.clone(),
        onehot_conflicts: 0,
    };
    let one = |d: Diagnostic| vec![d];
    let check = MemoryMapRefinement::default();
    let mut pass = MemoryMap::with(MemoryMapCfg {
        fault: faults.memory_map,
        evidence: true,
    });
    let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
    *open += u64::from(check.take_undecided());
    notes.extend(row_open(check.take_rest()));
    ran.map_err(one)?;
    // The passes on the array registers that the stage `lower` ran (`Tops::arrays`), so the reads
    // that the netlist side no longer has are gone on this side too and leave no free value
    // without a record. A design the stage did not lower ran none.
    let ran = design
        .ext::<crate::Tops>(&crate::TOPS)
        .and_then(crate::Tops::arrays)
        .unwrap_or_default();
    if ran.retype {
        let mut pass = RetypeArrayReg {
            fault: faults.retype,
            ..RetypeArrayReg::default()
        };
        let check = RetypeRefinement::default();
        let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
        *open += u64::from(check.take_undecided());
        notes.extend(row_open(check.take_rest()));
        ran.map_err(one)?;
    }
    if ran.flatten {
        let mut pass = FlattenArrayReg {
            fault: faults.flatten,
            ..FlattenArrayReg::default()
        };
        let check = FlattenRefinement::default();
        let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
        *open += u64::from(check.take_undecided());
        notes.extend(row_open(check.take_rest()));
        ran.map_err(one)?;
    }
    let check = SroaRefinement::default();
    let mut pass = Sroa::with(SroaCfg {
        fault: None,
        evidence: true,
    });
    let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
    *open += u64::from(check.take_undecided());
    notes.extend(row_open(check.take_rest()));
    ran.map_err(one)?;
    let check = GoldenExpandRefinement::default();
    let mut cfg = ExpandCfg::for_golden();
    cfg.fault = faults.expand;
    let mut pass = ExpandArrayGet::with(cfg);
    let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
    *open += u64::from(check.take_open());
    notes.extend(check.take_rest());
    ran.map_err(one)?;
    let check = GoldenExpandRefinement::default();
    let mut pass = ExpandShiftx::with(ShiftxCfg::for_golden());
    let ran = run_pass(&mut env, &mut pass, &mut subject, &check);
    *open += u64::from(check.take_open());
    notes.extend(check.take_rest());
    ran.map_err(one)?;
    notes.extend(env.events.take_sorted().0.into_iter().map(|(_, _, d)| d));
    Ok(subject)
}

/// The warnings of a row check of a pass of the golden side under their own code: an open unit
/// leaves the verdict open there (`SYN1720`), which is not what `SYN1702` says of the stage.
fn row_open(rest: Vec<Diagnostic>) -> impl Iterator<Item = Diagnostic> {
    rest.into_iter()
        .map(|d| Diagnostic::new(SYN1720, d.message))
}

type Rows = BTreeMap<Anchor, Value>;

/// The rows of the records by module name and anchor, the first of an anchor winning.
fn by_module(records: &UndefRecords) -> BTreeMap<String, Rows> {
    let mut out: BTreeMap<String, Rows> = BTreeMap::new();
    for r in records.rows() {
        out.entry(r.module)
            .or_default()
            .entry(r.anchor)
            .or_insert(r.value);
    }
    out
}

/// The record of `a`, following aliases to the representative: its anchor and value. `None` when
/// the chain ends at no record (or loops). The alias of a source op (`gvn` merged the op into
/// another) is the alias of its padding too: a padding of the merged op, with no row of its own,
/// is the padding of the same place of the representative.
fn resolve(rows: &Rows, mut a: Anchor) -> Option<(Anchor, &Value)> {
    for _ in 0..=rows.len() {
        match rows.get(&a) {
            Some(Value::Alias(next)) => a = *next,
            Some(v) => return Some((a, v)),
            None => {
                let leaf = a.leaf?;
                match rows.get(&Anchor::source(a.base))? {
                    // Only the alias of a source op is the alias of its paddings.
                    Value::Alias(next) if next.leaf.is_none() => {
                        a = Anchor {
                            base: next.base,
                            leaf: Some(leaf),
                        };
                    }
                    _ => return None,
                }
            }
        }
    }
    None
}

/// What one module needs, read from the module alone.
#[derive(Debug, Default)]
struct Plan {
    /// The free values refined to a constant.
    consts: Vec<(OpId, Bits)>,
    /// The `mux` that takes the other arm: the op, the operand and the value to put there.
    arms: Vec<(OpId, u32, ValueId)>,
    /// The anchors of the records that a free value reached.
    used: BTreeSet<Anchor>,
    /// The free values with no record, by anchor.
    left: Vec<String>,
    /// The `freeze` ops.
    freezes: Vec<OpId>,
    /// The free values that go with no constant: the ones that take the other arm or that
    /// nothing reads.
    dead: Vec<OpId>,
}

impl Plan {
    fn is_empty(&self) -> bool {
        self.consts.is_empty()
            && self.arms.is_empty()
            && self.freezes.is_empty()
            && self.dead.is_empty()
    }
}

fn plan_module(ir: &WordIr, m: WModuleId, rows: Option<&Rows>) -> Result<Plan, Diagnostic> {
    let name = ir.module_name(m);
    let bad = |anchor: Anchor, why: &str| {
        Diagnostic::new(
            SYN1716,
            format!("module {name}: the record of anchor {anchor} {why}"),
        )
    };
    let mut plan = Plan::default();
    let ops = ir.ops_of(m);
    let mut arm_ops: Vec<(OpId, Anchor)> = Vec::new();
    let free: BTreeSet<ValueId> = ops
        .iter()
        .filter(|o| ir.op_kind(**o) == OpKind::Undef)
        .map(|o| ValueId::new(ir.op_results(*o).start))
        .collect();
    let mut read: BTreeSet<ValueId> = BTreeSet::new();
    if !free.is_empty() {
        for &op in &ops {
            read.extend(ir.op_args(op).into_iter().filter(|v| free.contains(v)));
        }
    }
    for &op in &ops {
        if ir.op_kind(op) == OpKind::Freeze {
            plan.freezes.push(op);
        }
        if ir.op_kind(op) != OpKind::Undef {
            continue;
        }
        let record = ir
            .op_anchor(op)
            .and_then(|a| rows.and_then(|r| resolve(r, a)).map(|(rep, v)| (a, rep, v)));
        let Some((anchor, rep, value)) = record else {
            if !read.contains(&ValueId::new(ir.op_results(op).start)) {
                plan.dead.push(op);
                continue;
            }
            plan.left.push(
                ir.op_anchor(op)
                    .map_or_else(|| format!("(op {op})"), |a| a.to_string()),
            );
            continue;
        };
        plan.used.insert(rep);
        match value {
            Value::Const(bits) => {
                let v = ValueId::new(ir.op_results(op).start);
                if bits.width() != ir.value_width(v) {
                    return Err(bad(anchor, "has another width than the free value"));
                }
                plan.consts.push((op, bits.clone()));
            }
            Value::OtherArm => arm_ops.push((op, anchor)),
            Value::Alias(_) => {}
        }
    }
    if arm_ops.is_empty() {
        return Ok(plan);
    }
    // The readers of the values that take the other arm: one scan of the module.
    let arms: BTreeSet<ValueId> = arm_ops
        .iter()
        .map(|(op, _)| ValueId::new(ir.op_results(*op).start))
        .collect();
    let mut readers: BTreeMap<ValueId, Vec<(OpId, usize)>> = BTreeMap::new();
    for &op in &ops {
        for (i, v) in ir.op_args(op).into_iter().enumerate() {
            if arms.contains(&v) {
                readers.entry(v).or_default().push((op, i));
            }
        }
    }
    for (op, anchor) in arm_ops {
        let v = ValueId::new(ir.op_results(op).start);
        let found = readers.get(&v).map_or(&[][..], Vec::as_slice);
        let [(user, i)] = found else {
            return Err(bad(
                anchor,
                "says the other arm, and the free value is not read by exactly one op",
            ));
        };
        if ir.op_kind(*user) != OpKind::Mux || !(*i == 1 || *i == 2) {
            return Err(bad(
                anchor,
                "says the other arm, and the free value is not an arm of a `mux`",
            ));
        }
        let other = ir.op_args(*user)[3 - *i];
        if other == v || arms.contains(&other) || ir.op_kind(ir.value_op(other)) == OpKind::Undef {
            return Err(bad(
                anchor,
                "says the other arm of a `mux` whose other arm is a free value (refined or not)",
            ));
        }
        plan.arms
            .push((*user, u32::try_from(*i).unwrap_or(1), other));
        plan.dead.push(op);
    }
    Ok(plan)
}

/// [`SYN1717`] for a record (not an alias) that no free value reached.
fn unmatched(
    ir: &WordIr,
    rows: &BTreeMap<String, Rows>,
    modules: &[WModuleId],
    plans: &[Plan],
) -> Result<(), Vec<Diagnostic>> {
    let mut first: Option<(String, Anchor)> = None;
    let mut count = 0usize;
    let scanned: BTreeMap<&str, &Plan> = modules
        .iter()
        .zip(plans)
        .map(|(m, p)| (ir.module_name(*m), p))
        .collect();
    for (module, rs) in rows {
        let used = scanned.get(module.as_str()).map(|p| &p.used);
        for (anchor, value) in rs {
            if matches!(value, Value::Alias(_)) {
                continue;
            }
            if used.is_some_and(|u| u.contains(anchor)) {
                continue;
            }
            count += 1;
            first.get_or_insert_with(|| (module.clone(), *anchor));
        }
    }
    match first {
        None => Ok(()),
        Some((module, anchor)) => Err(vec![Diagnostic::new(
            SYN1717,
            format!(
                "module {module}: the record of anchor {anchor} names no free value of the golden side{}",
                if count == 1 {
                    String::new()
                } else {
                    format!(" ({} more records)", count - 1)
                }
            ),
        )]),
    }
}
