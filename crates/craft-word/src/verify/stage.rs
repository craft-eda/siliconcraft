//! The legality of ops and types per stage of the pipeline.
//!
//! A stage lists what may still exist after it. [`check_stage`] reports every live op that
//! breaks the list of a stage, and [`check_undef_single_use`] the rule that a free value is
//! read once. Both are separate from [`verify`](super::verify): a design is legal at the
//! stages that it has not reached.

use craft_api::diag::Diagnostic;

use super::{Ctx, Sink};
use crate::attach::MemberOf;
use crate::codes::{WRD0140, WRD0141};
use crate::ir::WordIr;
use crate::op::OpKind;

/// A stage of the pipeline, by what it leaves legal.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// After `elaborate`, and the frozen copy: no `macc`. This stage lists nothing else, and
    /// the later stages do not list `macc`: the passes after `elaborate` make it.
    Elaborate,
    /// After `memory_map`: no `memory`, no `read_port`, no `write_port`.
    MemoryMap,
    /// After `sroa`, and what `memory_map` refuses: an array value only as the array operand of `array_get`, made by
    /// `array_create`, a constant of array type or `bitcast`; no `array_inject`, no `reg` of
    /// array type.
    Sroa,
    /// After the expand passes: no array type, no array op, no `bitcast` to or from an array.
    Expand,
    /// After `expand_shiftx`, and what the expand stage refuses: no `shiftx`.
    ExpandShiftx,
    /// After `refine_undef`: no `undef` and no `freeze`, and what the expand stage refuses.
    RefineUndef,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Elaborate => "elaborate",
            Stage::MemoryMap => "memory_map",
            Stage::Sroa => "sroa",
            Stage::Expand => "expand",
            Stage::ExpandShiftx => "expand_shiftx",
            Stage::RefineUndef => "refine_undef",
        }
    }
}

/// What the `memory_map` stage does not allow, which every later stage does not allow either.
fn memory_why(kind: OpKind) -> Option<String> {
    matches!(kind, OpKind::Memory | OpKind::ReadPort | OpKind::WritePort)
        .then(|| "a memory op is not legal".to_owned())
}

/// What the `sroa` stage does not allow beside the memory ops: `array_inject`, a `reg` of array
/// type, an array value made by another op than `array_create`, a constant or `bitcast`, and an
/// array value read by an op other than the array operand of an `array_get`.
fn sroa_why(
    ctx: &Ctx<'_>,
    kind: OpKind,
    o: u32,
    array_result: bool,
    other_use: &[bool],
) -> Option<String> {
    if kind == OpKind::ArrayInject {
        Some("an `array_inject` is not legal".to_owned())
    } else if kind == OpKind::Reg && array_result {
        Some("a `reg` of array type is not legal".to_owned())
    } else if array_result && !matches!(kind, OpKind::ArrayCreate | OpKind::Const | OpKind::Bitcast)
    {
        Some("an array value is made by `array_create`, a constant or `bitcast` only".to_owned())
    } else if ctx
        .results_of(o)
        .any(|r| ctx.elem(r) != 0 && other_use[r as usize])
    {
        Some(
            "an array value is read by an op other than the array operand of `array_get`"
                .to_owned(),
        )
    } else {
        None
    }
}

/// What the expand stage does not allow, which every later stage does not allow either.
fn expand_why(kind: OpKind, array_result: bool, array_operand: bool) -> Option<String> {
    if matches!(
        kind,
        OpKind::ArrayCreate | OpKind::ArrayGet | OpKind::ArrayInject
    ) {
        Some("an array op is not legal".to_owned())
    } else if array_result || array_operand {
        Some("an array type is not legal".to_owned())
    } else {
        None
    }
}

/// The ops of the live modules of `ir` that are not legal after `stage`, as `WRD0140`
/// diagnostics sorted by op.
#[must_use]
pub fn check_stage(ir: &WordIr, stage: Stage) -> Vec<Diagnostic> {
    let ctx = Ctx::new(ir);
    let mut sink = Sink::default();
    // For each value, whether a use other than the array operand of an `array_get` reads it.
    let mut other_use = vec![false; ctx.values as usize];
    if stage == Stage::Sroa {
        for ops in &ctx.ops_by_module {
            for &o in ops {
                let kind = *ir.ops_kind.get(o);
                let Some(args) = ctx.args_of(o) else { continue };
                for (i, a) in args.iter().enumerate() {
                    if (i != 0 || kind != OpKind::ArrayGet)
                        && let Some(slot) = other_use.get_mut(*a as usize)
                    {
                        *slot = true;
                    }
                }
            }
        }
    }
    for ops in &ctx.ops_by_module {
        for &o in ops {
            let kind = *ir.ops_kind.get(o);
            let name = kind.name();
            let args = ctx.args_of(o).unwrap_or_default();
            let array_result = ctx.results_of(o).any(|r| ctx.elem(r) != 0);
            let array_operand = args.iter().any(|a| *a < ctx.values && ctx.elem(*a) != 0);
            let why: Option<String> = match stage {
                Stage::Elaborate => {
                    (kind == OpKind::Macc).then(|| "a `macc` is not legal".to_owned())
                }
                Stage::MemoryMap => memory_why(kind),
                Stage::Sroa => {
                    memory_why(kind).or_else(|| sroa_why(&ctx, kind, o, array_result, &other_use))
                }
                Stage::Expand => {
                    memory_why(kind).or_else(|| expand_why(kind, array_result, array_operand))
                }
                Stage::ExpandShiftx => memory_why(kind).or_else(|| {
                    expand_why(kind, array_result, array_operand).or_else(|| {
                        (kind == OpKind::Shiftx).then(|| "a `shiftx` is not legal".to_owned())
                    })
                }),
                Stage::RefineUndef => memory_why(kind).or_else(|| {
                    expand_why(kind, array_result, array_operand).or_else(|| match kind {
                        OpKind::Shiftx => Some("a `shiftx` is not legal".to_owned()),
                        OpKind::Undef | OpKind::Freeze => {
                            Some("`undef` and `freeze` are not legal".to_owned())
                        }
                        _ => None,
                    })
                }),
            };
            if let Some(why) = why {
                ctx.fault(
                    &mut sink,
                    o,
                    WRD0140,
                    format!("{name} of wop#{o} after {}: {why}", stage.name()),
                );
            }
        }
    }
    // The operand of a load on a wire is the placeholder `undef` until `refine_undef` made it the
    // constant 0 (`WRD0129`): a constant before that is a tie to a value, which the wire does not take.
    if stage != Stage::RefineUndef {
        for m in ir.modules() {
            if ir.is_library(m) {
                continue;
            }
            for entry in ir.attach_entries(m) {
                for mem in entry.members {
                    let MemberOf::Load { inst, pin } = mem.of else {
                        continue;
                    };
                    let konst = ir
                        .op_args(inst)
                        .get(pin as usize)
                        .is_some_and(|v| ir.op_kind(ir.value_op(*v)) == OpKind::Const);
                    if konst {
                        ctx.fault(
                            &mut sink,
                            inst.raw(),
                            WRD0140,
                            format!(
                                "{} of wop#{} after {}: a constant operand of a load on a wire is not legal before refine_undef",
                                ir.op_kind(inst).name(),
                                inst.raw(),
                                stage.name()
                            ),
                        );
                    }
                }
            }
        }
    }
    sink.finish()
}

/// The `undef` ops of the live modules of `ir` that are not read by exactly one operand
/// slot, as `WRD0141` diagnostics sorted by op.
#[must_use]
pub fn check_undef_single_use(ir: &WordIr) -> Vec<Diagnostic> {
    let ctx = Ctx::new(ir);
    let mut uses = vec![0u32; ctx.values as usize];
    for ops in &ctx.ops_by_module {
        for &o in ops {
            for a in ctx.args_of(o).unwrap_or_default() {
                if let Some(n) = uses.get_mut(a as usize) {
                    *n = n.saturating_add(1);
                }
            }
        }
    }
    let mut sink = Sink::default();
    for ops in &ctx.ops_by_module {
        for &o in ops {
            if *ir.ops_kind.get(o) != OpKind::Undef {
                continue;
            }
            for r in ctx.results_of(o) {
                let n = uses[r as usize];
                if n != 1 {
                    ctx.fault(
                        &mut sink,
                        o,
                        WRD0141,
                        format!("word.undef wop#{o} has {n} uses, not 1"),
                    );
                }
            }
        }
    }
    sink.finish()
}
