//! Register controls from the data of a register: a Word IR pass.
//!
//! The frontend writes a held value as a multiplexer in front of the register and a
//! synchronous reset as a branch to a constant: `q <= rst ? 0 : (en ? x : q)` is
//! `reg(mux(rst, 0, mux(en, x, q)))`. [`take_controls`] makes these the controls of the
//! register, so the Bit IR flop and the mapper see them:
//!
//! - a hold `mux(s, x, q)` (or `mux(s, q, x)`), with `q` the output of the register itself, is
//!   the enable `s` (or `!s`) and the data `x`; nested holds and an enable the register has
//!   already are one conjunction;
//! - a branch `mux(r, c, x)` (or `mux(r, x, c)`) with a constant `c` is the synchronous reset
//!   `r` (or `!r`) to `c`. Outside the holds the reset wins over the enable (`rst sync`);
//!   inside them it acts only while the enable is 1 (`rst sync_en`), and no hold is taken
//!   below it, because that hold would gate the reset too.
//!
//! The peeling starts at the data of the register and stops at the first value that is none of
//! these. A multiplexer whose arm is only part of the register (some bits of `q`) stays data.
//! A register with an asynchronous reset takes holds but no synchronous reset (a register has
//! one reset). Each step is exact: the next state before and after is the same function.
//!
//! The pass returns a new Word IR and leaves its input alone. The ops it edits keep their ID
//! and their result, the multiplexers it bypasses stay (nothing reads them any more), and the
//! enables it builds are new `not` and `and` ops. So every value of the input is a value of
//! the result, and the self-check of the lowering compares the Bit IR with the input of this
//! pass, not with its result: a wrong rewrite cannot hide behind a lowering of itself.

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

/// What [`take_controls`] did, counted in registers (Word IR ops) and bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlCounts {
    /// Registers that got an enable or a reset.
    pub registers: u32,
    /// Hold multiplexers taken as an enable.
    pub holds: u32,
    /// Synchronous resets taken that win over the enable (`rst sync`).
    pub resets: u32,
    /// Synchronous resets taken under the enable (`rst sync_en`).
    pub resets_under_enable: u32,
    /// The bits of the registers that got an enable or a reset.
    pub bits: u64,
}

/// One step of the peeling.
enum Step {
    /// A hold: the select, whether the register loads when it is 1, and the data below.
    Hold(ValueId, bool, ValueId),
    /// A reset branch: the select, whether the reset is active when it is 1, the constant
    /// and the data below.
    Reset(ValueId, bool, ValueId, ValueId),
}

fn is_const(ir: &WordIr, v: ValueId) -> bool {
    ir.op_kind(ir.value_op(v)) == OpKind::Const
}

/// The step that `d` is for the register with output `q`, if any.
fn step(ir: &WordIr, d: ValueId, q: ValueId) -> Option<Step> {
    let op = ir.value_op(d);
    if ir.op_kind(op) != OpKind::Mux {
        return None;
    }
    let args = ir.op_args(op);
    let (s, t, f) = (args[0], args[1], args[2]);
    if t == f {
        return None;
    }
    if f == q {
        return Some(Step::Hold(s, true, t));
    }
    if t == q {
        return Some(Step::Hold(s, false, f));
    }
    if is_const(ir, t) {
        return Some(Step::Reset(s, true, t, f));
    }
    if is_const(ir, f) {
        return Some(Step::Reset(s, false, f, t));
    }
    None
}

/// The controls of one register after the peeling.
struct Plan {
    d: ValueId,
    /// The enable terms: (select, loads when 1). The enable of the register comes first.
    terms: Vec<(ValueId, bool)>,
    reset: Option<(ValueId, bool, ValueId, ResetKind)>,
    holds: u32,
    taken_reset: bool,
}

fn plan(ir: &WordIr, op: OpId) -> Option<Plan> {
    let shape = ir.reg_shape(op)?;
    let args = ir.op_args(op);
    let q = ValueId::new(ir.op_results(op).start);
    let mut terms = Vec::new();
    let mut at = 2;
    if shape.enable {
        terms.push((args[2], true));
        at = 3;
    }
    let mut reset = shape
        .reset
        .map(|kind| (args[at], true, args[at + 1], kind));
    let mut d = args[1];
    let (mut holds, mut taken_reset) = (0, false);
    while let Some(s) = step(ir, d, q) {
        match s {
            // A hold below a reset under the enable would gate that reset too.
            Step::Hold(sel, take, x)
                if !matches!(reset, Some((_, _, _, ResetKind::SyncEn))) =>
            {
                terms.push((sel, take));
                holds += 1;
                d = x;
            }
            Step::Reset(sel, active, c, x) if reset.is_none() => {
                let kind = if terms.is_empty() {
                    ResetKind::Sync
                } else {
                    ResetKind::SyncEn
                };
                reset = Some((sel, active, c, kind));
                taken_reset = true;
                d = x;
            }
            _ => break,
        }
    }
    (holds > 0 || taken_reset).then_some(Plan {
        d,
        terms,
        reset,
        holds,
        taken_reset,
    })
}

/// A one-bit value that is `v` when `high` and `!v` otherwise.
fn phase(ir: &mut WordIr, m: WModuleId, v: ValueId, high: bool, op: OpId) -> Result<ValueId, Diagnostic> {
    if high {
        return Ok(v);
    }
    let not = ir.add_op(
        m,
        OpSpec::Nary {
            kind: OpKind::Not,
            args: &[v],
        },
        ir.op_dp_region(op),
        None,
    )?;
    Ok(ValueId::new(ir.op_results(not).start))
}

/// Makes the hold multiplexers and the synchronous reset branches of every register its
/// controls, as the module documentation says. Returns the new Word IR and the counts.
///
/// # Errors
/// A diagnostic of the Word IR builder, which would be a fault of this pass: an input that
/// the verifier accepts gives none.
pub fn take_controls(word: &WordIr) -> Result<(WordIr, ControlCounts), Diagnostic> {
    let mut ir = word.clone();
    let mut counts = ControlCounts::default();
    for m in word.modules() {
        if word.is_library(m) {
            continue;
        }
        let regs: Vec<OpId> = word
            .ops_of(m)
            .into_iter()
            .filter(|o| word.op_kind(*o) == OpKind::Reg)
            .collect();
        for op in regs {
            let Some(p) = plan(&ir, op) else { continue };
            let mut ens = Vec::with_capacity(p.terms.len());
            for (sel, take) in &p.terms {
                ens.push(phase(&mut ir, m, *sel, *take, op)?);
            }
            let en = match ens.as_slice() {
                [] => None,
                [one] => Some(*one),
                many => {
                    let and = ir.add_op(
                        m,
                        OpSpec::Nary {
                            kind: OpKind::And,
                            args: many,
                        },
                        ir.op_dp_region(op),
                        None,
                    )?;
                    Some(ValueId::new(ir.op_results(and).start))
                }
            };
            let reset = match p.reset {
                None => None,
                Some((sel, active, value, kind)) => Some(Reset {
                    kind,
                    signal: phase(&mut ir, m, sel, active, op)?,
                    value,
                }),
            };
            if p.taken_reset {
                match reset.map(|r| r.kind) {
                    Some(ResetKind::SyncEn) => counts.resets_under_enable += 1,
                    _ => counts.resets += 1,
                }
            }
            ir.set_reg_controls(op, p.d, en, reset)?;
            counts.registers += 1;
            counts.holds += p.holds;
            counts.bits += u64::from(ir.value_width(p.d));
        }
    }
    Ok((ir, counts))
}
