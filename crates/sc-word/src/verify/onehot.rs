//! The one-hot select rule of `onehot_mux`.

use crate::WordIr;
use crate::bits::Bits;
use crate::codes::{WRD0110, WRD0111};
use crate::decode::{Graph, decode, decode_under};
use crate::ids::{OpId, ValueId};
use crate::op::{OpKind, Pred};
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

/// Decides constant selects: proved when exactly one bit is set, refuted otherwise. A select of
/// decoded hits of one value (`decoded_hits`) is proved. Any other select is unknown.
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
        if producer < ir.ops_alive.len() && *ir.ops_kind.get(producer) == OpKind::Concat {
            let d = decode(&Values(ir), v);
            return if d.exclusive && d.total {
                OneHot::Proved
            } else {
                OneHot::Unknown
            };
        }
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

/// The Word IR as the graph of the decode: a key is a value, so two results of one op are two
/// keys. Every index is checked, since the IR may come from a loader.
struct Values<'a>(&'a WordIr);

impl Values<'_> {
    fn producer(&self, v: u32) -> Option<u32> {
        let ir = self.0;
        (v < ir.values_op.len()).then_some(())?;
        let p = *ir.values_op.get(v);
        (p < ir.ops_alive.len()).then_some(p)
    }
}

impl Graph for Values<'_> {
    fn kind(&self, n: u32) -> Option<OpKind> {
        Some(*self.0.ops_kind.get(self.producer(n)?))
    }

    fn args(&self, n: u32) -> Option<Vec<u32>> {
        let ir = self.0;
        let [start, count] = *ir.ops_args.get(self.producer(n)?);
        let end = start.checked_add(count)?;
        (end <= ir.args_value.len()).then_some(())?;
        (start..end)
            .map(|i| {
                let v = *ir.args_value.get(i);
                self.producer(v).map(|_| v)
            })
            .collect()
    }

    fn constant(&self, n: u32) -> Option<Bits> {
        let ir = self.0;
        let p = self.producer(n)?;
        (*ir.ops_kind.get(p) == OpKind::Const).then_some(())?;
        let [first, count] = *ir.ops_attr.get(p);
        (u64::from(first) + u64::from(count) <= u64::from(ir.consts_words.len())).then_some(())?;
        Some(ir.const_bits(OpId::new(p)))
    }

    fn width(&self, n: u32) -> Option<u32> {
        (n < self.0.values_width.len()).then(|| *self.0.values_width.get(n))
    }

    fn pred(&self, n: u32) -> Option<Pred> {
        self.0.icmp_pred(OpId::new(self.producer(n)?))
    }
}

/// What the decode of a select proves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectDecode {
    /// No two bits of the select are set together.
    pub exclusive: bool,
    /// One bit of the select is set for every value.
    pub total: bool,
}

/// The decode of the select value `sel` (see `decode.rs`): whether its bits test one value
/// against constants, so that at most one (`exclusive`) and at least one (`total`) is set. A
/// select that is no such decode proves neither.
#[must_use]
pub fn select_decode(ir: &WordIr, sel: ValueId) -> SelectDecode {
    let d = decode(&Values(ir), sel.raw());
    SelectDecode {
        exclusive: d.exclusive,
        total: d.total,
    }
}

/// [`select_decode`] for the points where each one-bit value of `assumed` has the paired
/// boolean value. `exclusive` is as without the assumptions; `total` holds when no point that
/// satisfies them sets no bit of the select, so a result that is read only under them can take
/// the select as total. An assumption that is no decode of constants is dropped, which only
/// loses precision.
#[must_use]
pub fn select_decode_under(ir: &WordIr, sel: ValueId, assumed: &[(ValueId, bool)]) -> SelectDecode {
    let assumed: Vec<(u32, bool)> = assumed.iter().map(|(v, t)| (v.raw(), *t)).collect();
    let d = decode_under(&Values(ir), sel.raw(), &assumed);
    SelectDecode {
        exclusive: d.exclusive,
        total: d.total,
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
                    let d = Diagnostic::new(
                        WRD0110,
                        format!("the select of wop#{o} is assumed one-hot"),
                    );
                    sink.push(Obj::Op, o, ctx.about_op(d, o));
                }
                OneHot::Refuted => {
                    let d = Diagnostic::new(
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
