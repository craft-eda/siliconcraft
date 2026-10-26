//! The one-hot select rule of `onehot_mux`.

use crate::WordIr;
use crate::codes::{WRD0110, WRD0111};
use crate::ids::OpId;
use crate::op::OpKind;
use sc_api::diag::Diagnostic;

use super::{Ctx, Obj, Sink, VerifyOptions};

/// The answer of a one-hot prover.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OneHot {
    /// Exactly one bit is always set.
    Proved,
    /// The select can never be one-hot.
    Refuted,
    /// The prover could not decide.
    Unknown,
}

/// Decides whether the select of a `onehot_mux` is one-hot.
pub trait OneHotProver {
    /// Proves the select of `op` within `conflicts` conflicts.
    fn prove(&self, ir: &WordIr, op: OpId, conflicts: u64) -> OneHot;
}

/// Decides constant selects: proved when exactly one bit is set, refuted otherwise. Any other
/// select is unknown.
pub struct StructuralProver;

impl OneHotProver for StructuralProver {
    fn prove(&self, ir: &WordIr, op: OpId, _conflicts: u64) -> OneHot {
        let [start, count] = *ir.ops_args.get(op.raw());
        if count == 0 || start >= ir.args_value.len() {
            return OneHot::Unknown;
        }
        let v = *ir.args_value.get(start);
        if v >= ir.values_op.len() {
            return OneHot::Unknown;
        }
        let producer = *ir.values_op.get(v);
        if producer >= ir.ops_alive.len() || *ir.ops_kind.get(producer) != OpKind::Const {
            return OneHot::Unknown;
        }
        let [first, n] = *ir.ops_attr.get(producer);
        if u64::from(first) + u64::from(n) > u64::from(ir.consts_words.len()) {
            return OneHot::Unknown;
        }
        let ones: u32 = (first..first + n)
            .map(|i| ir.consts_words.get(i).count_ones())
            .sum();
        if ones == 1 {
            OneHot::Proved
        } else {
            OneHot::Refuted
        }
    }
}

/// Runs the prover on the select of every live `onehot_mux` and reports the answer. Returns
/// the ops whose select is assumed.
pub(super) fn check(ctx: &Ctx<'_>, opts: &VerifyOptions<'_>, sink: &mut Sink) -> Vec<OpId> {
    let ir = ctx.ir;
    let mut assumed = Vec::new();
    for m in 0..ctx.mods {
        for &o in &ctx.ops_by_module[m as usize] {
            if *ir.ops_kind.get(o) != OpKind::OnehotMux {
                continue;
            }
            let Some(args) = ctx.args_of(o) else {
                continue;
            };
            if args.len() < 3 || ctx.operand(m, args[0]).is_err() {
                continue;
            }
            let op = OpId::new(o);
            match opts.prover.prove(ir, op, opts.onehot_conflicts) {
                OneHot::Proved => {}
                OneHot::Unknown => {
                    assumed.push(op);
                    let d = Diagnostic::note(
                        WRD0110,
                        format!("the select of wop#{o} is assumed one-hot"),
                    );
                    sink.push(Obj::Op, o, ctx.about_op(d, o));
                }
                OneHot::Refuted => {
                    let d = Diagnostic::warning(
                        WRD0111,
                        format!(
                            "the select of wop#{o} is never one-hot, the result is a don't-care"
                        ),
                    );
                    sink.push(Obj::Op, o, ctx.about_op(d, o));
                }
            }
        }
    }
    assumed.sort();
    assumed
}
