//! Hold arms that are the register through `slice` and `concat`.
//!
//! The frontend writes a memory as one register for each row, and each row holds through the
//! `concat` of all rows: `mux(hit_k, x, slice(concat(rows), row k))`. That arm is the bits of the
//! register of the row, but not its output value, and [`take_controls`] takes only a hold whose
//! arm is the output value. [`normalise_module`] replaces an arm that resolves (through `slice`
//! and `concat`) to the whole register by its output, so each row hold is the enable of its
//! register, and removes the slices and `concat`s that nothing reads then. The rewrite is exact:
//! the arm and the output are the same bits.
//!
//! The data is followed through the holds and the constant branches as `take_controls` peels it.
//! The analysis is one task for each register (`sc_kernel::try_map_costed`, read-only, by width)
//! and the edits are applied in register order, so the result is the same at any thread count;
//! the work is proportional to the peeled multiplexers.
//!
//! [`take_controls`]: super::take_controls

#![allow(
    clippy::many_single_char_names,
    reason = "q is the register, t and f the arms of a multiplexer, as in the parent module"
)]

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, ValueId, WModuleId, WordIr};

use super::holds::{Res, Slot, resolve};
use super::kill_unread;

/// Whether `v` is the whole register with output `q` of `w` bits: `q` itself, or the bits of `q`
/// through `slice` and `concat`.
fn is_whole(ir: &WordIr, v: ValueId, q: ValueId, w: u32) -> bool {
    v == q
        || (ir.value_width(v) == w
            && matches!(resolve(ir, Slot { v, lo: 0, w }), Res::At(s) if s.v == q && s.lo == 0 && s.w == w))
}

/// The hold arms of register `op` that are the register through `slice` and `concat`: the
/// multiplexer, the index of the operand and the register output.
fn arm_edits(ir: &WordIr, op: OpId) -> Vec<(OpId, u32, ValueId)> {
    let mut out = Vec::new();
    if ir.reg_shape(op).is_none() {
        return out;
    }
    let q = ValueId::new(ir.op_results(op).start);
    let w = ir.value_width(q);
    let mut d = ir.op_args(op)[1];
    let mut seen = BTreeSet::new();
    while seen.insert(d) {
        let mux = ir.value_op(d);
        if ir.op_kind(mux) != OpKind::Mux {
            break;
        }
        let a = ir.op_args(mux);
        let (t, f) = (a[1], a[2]);
        if t == f {
            break;
        }
        let (tq, fq) = (is_whole(ir, t, q, w), is_whole(ir, f, q, w));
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

/// Makes every hold arm of the registers of module `m` that is the register through `slice` and
/// `concat` the register output, and removes the ops that nothing reads then. Returns the
/// number of arms changed.
///
/// # Errors
/// A diagnostic of the Word IR builder, which would be a fault of this pass: an input that the
/// verifier accepts gives none.
pub(super) fn normalise_module(ir: &mut WordIr, m: WModuleId) -> Result<u32, Diagnostic> {
    let regs: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg)
        .collect();
    let edits = {
        let r: &WordIr = ir;
        sc_kernel::try_map_costed(
            &regs,
            |o| u64::from(r.value_width(ValueId::new(r.op_results(*o).start))),
            |_, o| Ok(arm_edits(r, *o)),
        )?
    };
    let mut dead = Vec::new();
    let mut arms = 0;
    for (mux, i, q) in edits.into_iter().flatten() {
        let old = ir.op_args(mux)[i as usize];
        ir.set_arg(mux, i, q)?;
        dead.push(ir.value_op(old));
        arms += 1;
    }
    if !dead.is_empty() {
        kill_unread(ir, m, dead)?;
    }
    Ok(arms)
}
