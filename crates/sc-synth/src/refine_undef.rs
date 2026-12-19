//! `refine_undef`: every free value (`undef`) gets a value, and every `freeze` goes.
//!
//! The pass runs in the stage `lower` after `expand_shiftx` and leaves no `undef` and no `freeze`
//! (`Stage::RefineUndef`), so `lower` is a mechanical translation that never fills a value.
//! The rules, one for each op that reads a free value:
//!
//! - `other_arm`: an `undef` that is read by exactly one operand slot, an arm of a `mux`, takes
//!   the value of the other arm (the `mux` then has the other arm twice and costs no gate), unless
//!   the other arm is an `undef` itself;
//! - `zero`: every other `undef` is the constant 0 of its width (one `const` for each width and
//!   module);
//! - `freeze`: a `freeze` is its operand, which has no free value left once the rules above
//!   have run.
//!
//! Each refinement of an `undef` is a record ([`UndefRecord`], `Const` or `OtherArm`, keyed by the
//! anchor of the op), so the golden side of `synth.check` applies the same value. An `undef` that
//! nothing reads is killed with no record. An `undef` with no anchor is `SYN1725`.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`, costed
//! by the op count), the plans applied one module after the other in module order, which is
//! serial and edit-sized (one `replace_uses_map`, `kill_ops` and, when a constant was added, one
//! reorder of each module that holds a free value). Peak memory is one plan for each module in
//! flight. The output is the same at any thread count: plans follow op order.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{
    Bits, OpId, OpKind, OpSpec, Stage, UndefRecord, UndefValue, ValueId, WModuleId, WordIr,
    check_stage,
};

use crate::codes::{SYN1725, SYN1726};
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefineFault {
    /// The records are not written.
    DropRecord,
    /// The constant of a free value is 1, not 0.
    ZeroIsOne,
    /// A free value with several readers takes the other arm of the first one.
    SharedOtherArm,
    /// A `mux` with a free value in both arms gives the first one the other arm.
    BothArms,
    /// The care arm of the `mux` is replaced, not the free one.
    WrongArm,
    /// A `freeze` stays.
    KeepFreeze,
    /// A `freeze` is the constant 0.
    FreezeIsZero,
}

impl RefineFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [RefineFault] = &[
        RefineFault::DropRecord,
        RefineFault::ZeroIsOne,
        RefineFault::SharedOtherArm,
        RefineFault::BothArms,
        RefineFault::WrongArm,
        RefineFault::KeepFreeze,
        RefineFault::FreezeIsZero,
    ];

    /// The name after `refine_undef.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RefineFault::DropRecord => "drop_record",
            RefineFault::ZeroIsOne => "zero_is_one",
            RefineFault::SharedOtherArm => "shared_other_arm",
            RefineFault::BothArms => "both_arms",
            RefineFault::WrongArm => "wrong_arm",
            RefineFault::KeepFreeze => "keep_freeze",
            RefineFault::FreezeIsZero => "freeze_is_zero",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<RefineFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefineCounts {
    /// Free values that took the other arm of their `mux`.
    pub other_arm: u32,
    /// Free values that became a constant.
    pub zero: u32,
    /// `freeze` ops removed.
    pub freeze: u32,
    /// Free values nothing read.
    pub unread: u32,
}

/// The pass.
#[derive(Debug, Default)]
pub struct RefineUndef {
    /// A fault for the tests.
    pub fault: Option<RefineFault>,
    /// The records of the last run, as rows of run 0 (the caller numbers the run).
    pub records: Vec<UndefRecord>,
    /// What the last run did.
    pub counts: RefineCounts,
}

#[derive(Debug, Default)]
struct Plan {
    /// Free values that become a constant: the op and its width.
    zero: Vec<(OpId, u32)>,
    /// The `mux`, the operand and the value that the operand takes.
    arms: Vec<(OpId, u32, ValueId)>,
    /// The free values that nothing reads.
    unread: Vec<OpId>,
    /// The free values that are read, for the kill.
    free: Vec<OpId>,
    freezes: Vec<OpId>,
    records: Vec<UndefRecord>,
    counts: RefineCounts,
}

fn plan_module(ir: &WordIr, m: WModuleId, fault: Option<RefineFault>) -> Result<Plan, Diagnostic> {
    let name = ir.module_name(m).to_owned();
    let ops = ir.ops_of(m);
    let mut plan = Plan::default();
    let mut undefs: Vec<OpId> = Vec::new();
    for &op in &ops {
        match ir.op_kind(op) {
            OpKind::Undef => undefs.push(op),
            OpKind::Freeze => plan.freezes.push(op),
            _ => {}
        }
    }
    if undefs.is_empty() {
        return Ok(plan);
    }
    let values: BTreeSet<ValueId> = undefs
        .iter()
        .map(|o| ValueId::new(ir.op_results(*o).start))
        .collect();
    let mut readers: BTreeMap<ValueId, Vec<(OpId, u32)>> = BTreeMap::new();
    for &op in &ops {
        for (i, v) in ir.op_args(op).into_iter().enumerate() {
            if values.contains(&v) {
                readers
                    .entry(v)
                    .or_default()
                    .push((op, u32::try_from(i).unwrap_or(u32::MAX)));
            }
        }
    }
    for op in undefs {
        let v = ValueId::new(ir.op_results(op).start);
        let width = ir.value_width(v);
        let Some(anchor) = ir.op_anchor(op) else {
            return Err(Diagnostic::new(
                SYN1725,
                format!(
                    "module {name}: {op} (undef) has no anchor, so its refinement cannot be recorded"
                ),
            ));
        };
        let Some(rs) = readers.get(&v) else {
            plan.unread.push(op);
            plan.counts.unread += 1;
            continue;
        };
        plan.free.push(op);
        let single = rs.len() == 1 || fault == Some(RefineFault::SharedOtherArm);
        let arm = rs.first().copied().filter(|(user, i)| {
            single && ir.op_kind(*user) == OpKind::Mux && (*i == 1 || *i == 2) && {
                let other = ir.op_args(*user)[3 - *i as usize];
                other != v
                    && (fault == Some(RefineFault::BothArms)
                        || ir.op_kind(ir.value_op(other)) != OpKind::Undef)
            }
        });
        let value = if let Some((user, i)) = arm {
            let args = ir.op_args(user);
            let (slot, other) = if fault == Some(RefineFault::WrongArm) {
                (3 - i, args[i as usize])
            } else {
                (i, args[3 - i as usize])
            };
            plan.arms.push((user, slot, other));
            plan.counts.other_arm += 1;
            UndefValue::OtherArm
        } else {
            plan.zero.push((op, width));
            plan.counts.zero += 1;
            let bits = if fault == Some(RefineFault::ZeroIsOne) {
                Bits::from_u64(width, 1)?
            } else {
                Bits::zero(width)
            };
            UndefValue::Const(bits)
        };
        if fault != Some(RefineFault::DropRecord) {
            plan.records.push(UndefRecord {
                run: 0,
                module: name.clone(),
                anchor,
                value,
            });
        }
    }
    Ok(plan)
}

fn refused(name: &str, what: &str, d: Diagnostic) -> Diagnostic {
    Diagnostic::new(SYN1726, format!("module {name}: {what}: {}", d.message))
}

impl RefineUndef {
    /// The pass without a fault.
    #[must_use]
    pub fn new() -> RefineUndef {
        RefineUndef::default()
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "refine_undef",
        "Give every free value a value and remove freeze",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["other_arm", "zero", "freeze", "unread"])
    .with_codes(&["SYN1725", "SYN1726", "WRD0140"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["undef", "freeze"])
    .with_after(&["expand_shiftx"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for RefineUndef {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.records.clear();
        self.counts = RefineCounts::default();
        if let Some(d) = check_stage(&subject.ir, Stage::ExpandShiftx)
            .into_iter()
            .next()
        {
            return Err(d);
        }
        let fault = self.fault;
        let ir = &subject.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let plans = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| plan_module(ir, *m, fault),
        )?;
        let mut out = subject.ir.clone();
        let mut records = Vec::new();
        let mut counts = RefineCounts::default();
        for (m, plan) in modules.iter().zip(plans) {
            if plan.free.is_empty() && plan.unread.is_empty() && plan.freezes.is_empty() {
                continue;
            }
            let name = out.module_name(*m).to_owned();
            // The constants, one for each width.
            let mut consts: BTreeMap<u32, ValueId> = BTreeMap::new();
            let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
            for (op, width) in &plan.zero {
                let c = match consts.get(width) {
                    Some(c) => *c,
                    None => {
                        let bits = if fault == Some(RefineFault::ZeroIsOne) {
                            Bits::from_u64(*width, 1)
                        } else {
                            Ok(Bits::zero(*width))
                        }
                        .map_err(|d| refused(&name, "a constant", d))?;
                        let c = out
                            .add_op(*m, OpSpec::Const(&bits), None, None)
                            .map_err(|d| refused(&name, "a constant", d))?;
                        let v = ValueId::new(out.op_results(c).start);
                        consts.insert(*width, v);
                        v
                    }
                };
                map.insert(ValueId::new(out.op_results(*op).start), c);
            }
            out.replace_uses_map(&map)
                .map_err(|d| refused(&name, "the constants", d))?;
            for (user, i, v) in &plan.arms {
                out.set_arg(*user, *i, *v)
                    .map_err(|d| refused(&name, "the other arm", d))?;
            }
            let mut dead: Vec<OpId> = plan.free.iter().chain(&plan.unread).copied().collect();
            if fault != Some(RefineFault::KeepFreeze) {
                // A `freeze` is its operand, read after the constants went in; a chain of
                // `freeze` ops is followed to the end.
                let mut fmap: BTreeMap<ValueId, ValueId> = BTreeMap::new();
                let zero_of = |out: &mut WordIr,
                               consts: &mut BTreeMap<u32, ValueId>,
                               w: u32|
                 -> Result<ValueId, Diagnostic> {
                    if let Some(c) = consts.get(&w) {
                        return Ok(*c);
                    }
                    let bits = Bits::zero(w);
                    let c = out.add_op(*m, OpSpec::Const(&bits), None, None)?;
                    let v = ValueId::new(out.op_results(c).start);
                    consts.insert(w, v);
                    Ok(v)
                };
                for f in &plan.freezes {
                    let mut t = out.op_args(*f)[0];
                    while out.op_kind(out.value_op(t)) == OpKind::Freeze {
                        t = out.op_args(out.value_op(t))[0];
                    }
                    if fault == Some(RefineFault::FreezeIsZero) {
                        let w = out.value_width(t);
                        t = zero_of(&mut out, &mut consts, w)
                            .map_err(|d| refused(&name, "a constant", d))?;
                    }
                    fmap.insert(ValueId::new(out.op_results(*f).start), t);
                }
                out.replace_uses_map(&fmap)
                    .map_err(|d| refused(&name, "the freeze ops", d))?;
                dead.extend(plan.freezes.iter().copied());
                counts.freeze += u32::try_from(plan.freezes.len()).unwrap_or(u32::MAX);
            }
            out.kill_ops(&dead)
                .map_err(|d| refused(&name, "the removal", d))?;
            if !consts.is_empty() {
                let order = out.topological_order(*m);
                out.reorder_module(*m, &order)
                    .map_err(|d| refused(&name, "the order", d))?;
            }
            records.extend(plan.records);
            counts.other_arm += plan.counts.other_arm;
            counts.zero += plan.counts.zero;
            counts.unread += plan.counts.unread;
        }
        if fault != Some(RefineFault::KeepFreeze)
            && let Some(d) = check_stage(&out, Stage::RefineUndef).into_iter().next()
        {
            return Err(d);
        }
        subject.ir = out;
        self.records = records;
        self.counts = counts;
        for (k, v) in [
            ("other_arm", counts.other_arm),
            ("zero", counts.zero),
            ("freeze", counts.freeze),
            ("unread", counts.unread),
        ] {
            env.events
                .metric(None, &format!("synth.refine_undef.{k}"), f64::from(v));
        }
        Ok(())
    }
}
