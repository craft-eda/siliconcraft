//! Hold arms that are the register through `extract` and `concat`.
//!
//! The frontend writes a memory as one register for each row, and each row holds through the
//! `concat` of all rows: `mux(hit_k, x, extract(concat(rows), row k))`. That arm is the bits of the
//! register of the row, but not its output value, and [`ff_extract`] takes only a hold whose
//! arm is the output value. [`normalise_module`] replaces an arm that resolves (through `extract`
//! and `concat`) to the whole register by its output, so each row hold is the enable of its
//! register, and removes the `extract` and `concat` ops that nothing reads then, the whole chain
//! of them (`extract(extract(concat))`), while an op that something else reads stays. The rewrite
//! is exact: the arm and the output are the same bits. The exact check of the controls reads
//! such an arm as the register on both of its sides, so it covers this rewrite too.
//!
//! The data is followed through the holds and the constant branches as `ff_extract` peels it,
//! at most [`MAX_DEPTH`] multiplexers deep.
//!
//! Cost. A row finds its own bits in the `concat` of all rows by binary search in a table of the
//! parts that is made once for the module ([`Concats`]), so a register costs its peeled
//! multiplexers times the logarithm of the parts of the `concat`, not the parts themselves, and a
//! memory of `R` rows costs `R log R`. The analysis is one task for each register
//! (`craft_kernel::try_map`, read-only, the tasks are alike: a few multiplexers each, so the cost
//! key is the same for all and the pool balances them by count); the edits are applied in register
//! order, so the result is the same at any thread count. Memory: the table, 8 bytes for each part
//! of a `concat` of 16 parts or more, plus one edit (16 bytes) for each arm that is changed, plus,
//! for each running task, at most [`MAX_DEPTH`] values of its walk; no table or list grows with
//! the design beyond the module being handled.
//!
//! [`ff_extract`]: super::ff_extract
//! [`Concats`]: super::holds::Concats

#![allow(
    clippy::many_single_char_names,
    reason = "q is the register, t and f the arms of a multiplexer, as in the parent module"
)]

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_word::{OpId, OpKind, ValueId, WModuleId, WordIr};

use super::holds::{Concats, Res, Slot, resolve};

/// The most multiplexers of the data of one register that the walk goes through.
const MAX_DEPTH: usize = 256;

/// The hold arms of register `op` that are the register through `extract` and `concat`: the
/// multiplexer, the index of the operand and the register output.
fn arm_edits(ir: &WordIr, idx: &Concats, op: OpId) -> Vec<(OpId, u32, ValueId)> {
    let mut out = Vec::new();
    if ir.reg_shape(op).is_none() {
        return out;
    }
    let q = ValueId::new(ir.op_results(op).start);
    let w = ir.value_width(q);
    // The bits of `q` from bit 0 on, as far as `v` is wide, are all of `q`.
    let whole = |v: ValueId| {
        ir.value_width(v) == w
            && matches!(resolve(ir, idx, Slot { v, lo: 0, w }), Res::At(s) if s.v == q)
    };
    let mut d = ir.op_args(op)[1];
    let mut seen = BTreeSet::new();
    while seen.len() < MAX_DEPTH && seen.insert(d) {
        let mux = ir.value_op(d);
        if ir.op_kind(mux) != OpKind::Mux {
            break;
        }
        let a = ir.op_args(mux);
        let (t, f) = (a[1], a[2]);
        if t == f {
            break;
        }
        let (tq, fq) = (whole(t), whole(f));
        if tq && t != q {
            out.push((mux, 1, q));
        }
        if fq && f != q {
            out.push((mux, 2, q));
        }
        let konst = |v: ValueId| ir.op_kind(ir.value_op(v)) == OpKind::Const;
        d = if fq && !tq {
            t
        } else if tq && !fq {
            f
        } else if konst(f) {
            t
        } else if konst(t) {
            f
        } else {
            break;
        };
    }
    out
}

/// The ops that made `v` from a larger value: the chain of `extract` ops down to the first other
/// op, which is a `concat` or the value itself.
fn chain(ir: &WordIr, mut v: ValueId, dead: &mut Vec<OpId>) {
    loop {
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Extract => {
                dead.push(op);
                v = ir.op_args(op)[0];
            }
            OpKind::Concat => {
                dead.push(op);
                return;
            }
            _ => return,
        }
    }
}

/// Makes every hold arm of the registers of module `m` that is the register through `extract` and
/// `concat` the register output, and removes the ops that nothing reads then. `idx` is the table
/// of the module. Returns the number of arms changed.
///
/// # Errors
/// A diagnostic of the Word IR builder, which would be a fault of this pass: an input that the
/// verifier accepts gives none.
pub(super) fn normalise_module(
    ir: &mut WordIr,
    m: WModuleId,
    idx: &Concats,
) -> Result<u32, Diagnostic> {
    let regs: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg)
        .collect();
    let edits = {
        let r: &WordIr = ir;
        craft_kernel::try_map(&regs, |_, o| Ok(arm_edits(r, idx, *o)))?
    };
    let mut dead = Vec::new();
    let mut arms = 0;
    for (mux, i, q) in edits.into_iter().flatten() {
        let old = ir.op_args(mux)[i as usize];
        ir.set_arg(mux, i, q)?;
        chain(ir, old, &mut dead);
        arms += 1;
    }
    if !dead.is_empty() {
        ir.kill_unread_among(m, dead)?;
    }
    Ok(arms)
}
