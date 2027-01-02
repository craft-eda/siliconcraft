//! `split_hold_runs`: a register whose data is a `concat` of runs that hold under different
//! conditions, made one register for each run.
//!
//! The enable of a Word IR register is one bit for all its bits. A register that holds in
//! parts (a slot of a table whose `valid` field a flush clears while its `target` field holds,
//! a wide register written by halves) keeps the hold of each part in its data, because no one
//! enable carries them all, and the clock gating finds no enable for it. The pass cuts such a
//! register at the boundaries of its data and gives each run its own register, so `ff_extract`
//! takes the enable of each run, as it does for a register of one word.
//!
//! The data is read through `extract` and `concat` into pieces. The condition of a piece is the
//! chain of the selects that its peeling takes, as `ff_extract` peels it: a multiplexer that has
//! the register itself at the same bits on one arm is a hold on its select, and one with a
//! constant on one arm is a reset on its select. Adjacent pieces with the same chain are one run.
//!
//! A register is split only when
//! - it has at least two runs, and
//! - at least one run holds (its chain has a hold) and has at least [`HOLD_MIN_BITS`] bits, the
//!   width at which `ff_extract` takes a hold of a part (a smaller run gets no gate, and its
//!   enable would be logic in front of its data pin),
//!
//! so a register whose parts have no hold, or no part that a gate could stop, stays one
//! register. The registers that an earlier run of `ff_extract` has seen (`known`) are left as
//! they are: the pass is for the registers that `sroa` and `flatten_array_reg` made.
//!
//! The new registers have the clock, enable, reset signal, keep flag, anchor and region tag of the
//! old one, its name cut to the bits of the run (`element_name`: the bits keep their names), the
//! data and the reset value of the run. The old output is the `concat` of the outputs of the runs,
//! so every reader and every hold arm that reads the register at some bits reads the runs, and
//! the arm that is one whole run is the run output (`arms`). The result is the same function:
//! [`crate::WordRefinement`] with the runs paired to the register (`Splits`).
//!
//! Cost and parallelism. One scan of each module in parallel (`try_map_costed`, costed by its
//! ops); one task for each register reads the data once (a walk of the pieces, each through at
//! most `MAX_STEPS` multiplexers). The serial part adds the ops of the plans in module and register
//! order and makes one `replace_uses_map`, `kill_unread_among` and reorder of each module with a
//! plan: edit-sized. The result does not depend on the thread count. Memory: one plan for each
//! register that splits.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{OpId, OpKind, OpSpec, Reset, StrId, ValueId, WModuleId, WordIr, element_name};

use super::Known;
use super::holds::{Concats, Res, Slot, mux_of, resolve};
use super::onehot::HOLD_MIN_BITS;
use crate::retype_array_reg::{add_like, result};
use crate::word::{Splits, WordSubject, refine};

/// The most multiplexers that the condition of a piece goes through.
const MAX_STEPS: usize = 64;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitFault {
    /// The old output is the `concat` of the outputs of the runs, the lowest run first.
    JoinOrder,
    /// The reset value of each run is taken from the low bits of the old one.
    ResetFromLow,
    /// A run does not carry the enable of the register.
    DropEnable,
    /// A register is split whether or not a run of it holds.
    SplitWithoutHold,
}

impl SplitFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [SplitFault] = &[
        SplitFault::JoinOrder,
        SplitFault::ResetFromLow,
        SplitFault::DropEnable,
        SplitFault::SplitWithoutHold,
    ];

    /// The name after `split_hold_runs.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SplitFault::JoinOrder => "join_order",
            SplitFault::ResetFromLow => "reset_from_low",
            SplitFault::DropEnable => "drop_enable",
            SplitFault::SplitWithoutHold => "split_without_hold",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<SplitFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SplitCounts {
    /// The registers that were split.
    pub regs: u32,
    /// The registers they became.
    pub runs: u32,
}

/// A run of a register: its name, its first bit and its width.
type RunName = (String, u32, u32);

/// One step of the condition of a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    /// The register holds when the select is `.1`.
    Hold(ValueId, bool),
    /// The register loads a constant when the select is `.1`.
    Reset(ValueId, bool),
}

/// A run of bits of one register and what it does.
struct Run {
    lo: u32,
    width: u32,
    holds: bool,
}

/// The rewrite of one register.
struct Plan {
    module: WModuleId,
    reg: OpId,
    name: String,
    runs: Vec<Run>,
}

/// The condition of the piece of `data` at the register bits `lo..lo + w`.
fn condition(ir: &WordIr, idx: &Concats, reg_out: ValueId, data: Slot) -> Vec<Step> {
    let mut out = Vec::new();
    let mut at = data;
    for _ in 0..MAX_STEPS {
        if let Res::At(found) = resolve(ir, idx, at) {
            at = found;
        }
        let Some((sel, on, off)) = mux_of(ir, at) else {
            break;
        };
        let is_reg = |arm: Slot| matches!(resolve(ir, idx, arm), Res::At(f) if f.v == reg_out && f.lo == data.lo);
        let konst =
            |arm: Slot| ir.op_kind(ir.value_op(resolve_to_value(ir, idx, arm))) == OpKind::Const;
        match (is_reg(on), is_reg(off)) {
            (true, false) => {
                out.push(Step::Hold(sel, true));
                at = off;
            }
            (false, true) => {
                out.push(Step::Hold(sel, false));
                at = on;
            }
            _ if konst(off) => {
                out.push(Step::Reset(sel, false));
                at = on;
            }
            _ if konst(on) => {
                out.push(Step::Reset(sel, true));
                at = off;
            }
            _ => break,
        }
    }
    out
}

/// The value that makes the bits of `at` through `extract` and `concat`.
fn resolve_to_value(ir: &WordIr, idx: &Concats, at: Slot) -> ValueId {
    match resolve(ir, idx, at) {
        Res::At(found) | Res::Cut(found, _) => found.v,
    }
}

/// The runs of the register `op`, or `None` when it stays one register.
fn plan_reg(
    ir: &WordIr,
    idx: &Concats,
    m: WModuleId,
    op: OpId,
    fault: Option<SplitFault>,
) -> Option<Plan> {
    ir.reg_shape(op)?;
    let q = result(ir, op);
    let width = ir.value_width(q);
    if width < 2 * HOLD_MIN_BITS || ir.value_ty(q).is_array() {
        return None;
    }
    let data = ir.op_args(op)[1];
    let mut runs: Vec<Run> = Vec::new();
    let mut last: Option<Vec<Step>> = None;
    let mut lo = 0;
    while lo < width {
        let slot = Slot {
            v: data,
            lo,
            w: width - lo,
        };
        let w = match resolve(ir, idx, slot) {
            Res::At(_) => width - lo,
            Res::Cut(_, cut) => cut,
        };
        let key = condition(ir, idx, q, Slot { w, ..slot });
        if last.as_ref() == Some(&key) {
            if let Some(r) = runs.last_mut() {
                r.width += w;
            }
        } else {
            let holds = key.iter().any(|s| matches!(s, Step::Hold(..)));
            runs.push(Run {
                lo,
                width: w,
                holds,
            });
            last = Some(key);
        }
        lo += w;
    }
    let takes = |r: &Run| r.holds && r.width >= HOLD_MIN_BITS;
    let wanted = runs.iter().any(takes) || fault == Some(SplitFault::SplitWithoutHold);
    (runs.len() >= 2 && wanted).then(|| Plan {
        module: m,
        reg: op,
        name: ir.str(StrId::new(ir.op_attr(op)[1])).to_owned(),
        runs,
    })
}

fn plan_module(
    ir: &WordIr,
    m: WModuleId,
    known: Option<&Known>,
    fault: Option<SplitFault>,
) -> Vec<Plan> {
    let module = ir.module_name(m).to_owned();
    let regs: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| {
            ir.op_kind(*o) == OpKind::Reg
                && known.is_none_or(|k| {
                    let n = ir.str(StrId::new(ir.op_attr(*o)[1])).to_owned();
                    !k.contains(&(module.clone(), n))
                })
        })
        .collect();
    if regs.is_empty() {
        return Vec::new();
    }
    let idx = Concats::of_module(ir, m);
    regs.into_iter()
        .filter_map(|r| plan_reg(ir, &idx, m, r, fault))
        .collect()
}

/// The data of the run: the bits of the run through `extract` and `concat` to the value that
/// makes them. A run that is one whole value (a multiplexer) is that value, so `ff_extract`
/// finds the hold at the root of its data.
fn run_data(ir: &mut WordIr, idx: &Concats, plan: &Plan, run: &Run) -> Result<ValueId, Diagnostic> {
    let m = plan.module;
    let data = ir.op_args(plan.reg)[1];
    let (from, low) = match resolve(
        ir,
        idx,
        Slot {
            v: data,
            lo: run.lo,
            w: run.width,
        },
    ) {
        Res::At(found) if found.lo == 0 && ir.value_width(found.v) == run.width => {
            return Ok(found.v);
        }
        Res::At(found) => (found.v, found.lo),
        Res::Cut(..) => (data, run.lo),
    };
    let extract = add_like(
        ir,
        m,
        plan.reg,
        OpSpec::Extract {
            a: from,
            low,
            width: run.width,
        },
    )?;
    Ok(result(ir, extract))
}

/// The reset of the run: the signal and kind of the register and its value cut to the run.
fn run_reset(
    ir: &mut WordIr,
    plan: &Plan,
    run: &Run,
    fault: Option<SplitFault>,
) -> Result<Option<Reset>, Diagnostic> {
    let Some(shape) = ir.reg_shape(plan.reg) else {
        return Ok(None);
    };
    let Some(kind) = shape.reset else {
        return Ok(None);
    };
    let args = ir.op_args(plan.reg);
    let at = 2 + usize::from(shape.enable);
    let low = if fault == Some(SplitFault::ResetFromLow) {
        0
    } else {
        run.lo
    };
    let rv = args[at + 1];
    let rop = ir.value_op(rv);
    let value = if ir.op_kind(rop) == OpKind::Const {
        let bits = crate::sroa::slice(&ir.const_bits(rop), low, run.width)?;
        add_like(ir, plan.module, plan.reg, OpSpec::Const(&bits))?
    } else {
        add_like(
            ir,
            plan.module,
            plan.reg,
            OpSpec::Extract {
                a: rv,
                low,
                width: run.width,
            },
        )?
    };
    Ok(Some(Reset {
        kind,
        signal: args[at],
        value: result(ir, value),
    }))
}

/// The register of one run: its name, the output and the bits it holds.
fn run_register(
    ir: &mut WordIr,
    idx: &Concats,
    plan: &Plan,
    run: &Run,
    fault: Option<SplitFault>,
) -> Result<(String, ValueId), Diagnostic> {
    let name = element_name(&plan.name, run.lo, run.width).ok_or_else(|| {
        Diagnostic::new(
            crate::codes::SYN0114,
            format!(
                "split_hold_runs: register {:?} has no name for {} bits from bit {}",
                plan.name, run.width, run.lo
            ),
        )
    })?;
    let data = run_data(ir, idx, plan, run)?;
    let reset = run_reset(ir, plan, run, fault)?;
    let args = ir.op_args(plan.reg);
    let enable = ir.reg_shape(plan.reg).is_some_and(|s| s.enable);
    let en = (enable && fault != Some(SplitFault::DropEnable)).then(|| args[2]);
    let reg = add_like(
        ir,
        plan.module,
        plan.reg,
        OpSpec::Reg {
            name: &name,
            clk: args[0],
            d: data,
            en,
            reset,
        },
    )?;
    if ir.op_keep(plan.reg) {
        ir.set_op_keep(reg, true)?;
    }
    if let Some(anchor) = ir.op_anchor(plan.reg) {
        ir.set_op_anchor(reg, Some(anchor))?;
    }
    Ok((name, result(ir, reg)))
}

/// Adds the registers of the plans of one module.
fn apply_module(
    ir: &mut WordIr,
    idx: &Concats,
    plans: &[&Plan],
    fault: Option<SplitFault>,
    splits: &mut BTreeMap<String, Vec<RunName>>,
) -> Result<(BTreeMap<ValueId, ValueId>, Vec<OpId>), Diagnostic> {
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut cands: Vec<OpId> = Vec::new();
    for plan in plans {
        let mut outs: Vec<ValueId> = Vec::new();
        let mut pieces: Vec<RunName> = Vec::new();
        for run in &plan.runs {
            let (name, out) = run_register(ir, idx, plan, run, fault)?;
            outs.push(out);
            pieces.push((name, run.lo, run.width));
        }
        // The runs from the lowest: the `concat` has the highest first.
        if fault != Some(SplitFault::JoinOrder) {
            outs.reverse();
        }
        let joined = add_like(
            ir,
            plan.module,
            plan.reg,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &outs,
            },
        )?;
        map.insert(result(ir, plan.reg), result(ir, joined));
        splits.insert(plan.name.clone(), pieces);
        cands.push(plan.reg);
        if let Some(shape) = ir.reg_shape(plan.reg)
            && shape.reset.is_some()
        {
            cands.push(ir.value_op(ir.op_args(plan.reg)[2 + usize::from(shape.enable) + 1]));
        }
    }
    Ok((map, cands))
}

/// The pass `split_hold_runs`.
#[derive(Debug, Default)]
pub struct SplitHoldRuns {
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<SplitFault>,
    /// What the last run did.
    pub counts: SplitCounts,
    /// The registers that an earlier run of `ff_extract` has seen: the pass leaves them alone.
    pub known: Option<std::sync::Arc<Known>>,
}

impl SplitHoldRuns {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "split_hold_runs",
        "Make a register whose parts hold under different conditions one register for each part",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check"])
    .with_phases(&["split_hold_runs"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["sroa"])
    .with_input_kinds(&["reg"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for SplitHoldRuns {
    type Evidence = Splits;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<Splits, Diagnostic> {
        self.counts = SplitCounts::default();
        let fault = self.fault;
        let ir = &subject.ir;
        let known = self.known.as_deref();
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok(plan_module(ir, *m, known, fault)),
        )?;
        let mut evidence = Splits::new();
        if found.iter().all(Vec::is_empty) {
            return Ok(evidence);
        }
        let mut out = subject.ir.clone();
        let mut counts = SplitCounts::default();
        for plans in &found {
            let Some(first) = plans.first() else { continue };
            let m = first.module;
            let refs: Vec<&Plan> = plans.iter().collect();
            let mut splits = BTreeMap::new();
            let idx = Concats::of_module(&out, m);
            let (map, cands) = apply_module(&mut out, &idx, &refs, fault, &mut splits)?;
            out.replace_uses_map(&map)?;
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            out.reorder_module(m, &order)?;
            for p in plans {
                counts.regs += 1;
                counts.runs += u32::try_from(p.runs.len()).unwrap_or(u32::MAX);
            }
            evidence.insert(out.module_name(m).to_owned(), splits);
        }
        subject.ir = out;
        self.counts = counts;
        Ok(evidence)
    }
}

/// The self-check of the pass: [`crate::WordRefinement`] with each split register paired with
/// its runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct SplitRefinement;

impl craft_pass::Check<WordSubject> for SplitRefinement {
    type Evidence = Splits;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        splits: &Splits,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<craft_pass::Mismatch>, Diagnostic> {
        refine(before, after, &BTreeMap::new(), splits, env, patterns)
    }
}
