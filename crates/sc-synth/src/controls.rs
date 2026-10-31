//! Register controls from the data of a register: a Word IR pass.
//!
//! The frontend writes a held value as a multiplexer in front of the register and a
//! synchronous reset as a branch to a constant: `q <= rst ? 0 : (en ? x : q)` is
//! `reg(mux(rst, 0, mux(en, x, q)))`. [`take_controls`] makes these the controls of the
//! register, the enable and the synchronous reset of the Word IR register, whatever the library:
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
//! one reset). Each step is exact: the next state before and after is the same function. The
//! multiplexers that nothing reads any more are removed.
//!
//! `synth.elaborate` runs the pass ([`TakeControls`]) through the runner right after the
//! frontend, before it freezes the Word IR, so the saved Word IR, its frozen copy and the
//! equivalence model carry the controls. The runner checks the result against the Word IR of
//! the frontend with [`crate::WordRefinement`], which compares every register by its next state.
//!
//! [`Carriers`] says which controls the usable flops of a library can carry; the lowering keeps
//! those as controls of the Bit IR flop and puts the others back into the data, where the logic
//! optimisation sees them.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_kernel::Env;
use sc_word::{OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

use crate::runner::Pass;
use crate::word::WordSubject;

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

/// What one usable flop of the library has, as the mapping reads it.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per control a flop can have"
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlopKind {
    /// An enable pin.
    pub enable: bool,
    /// A synchronous reset pin.
    pub sync_reset: bool,
    /// A synchronous set pin.
    pub sync_set: bool,
    /// An asynchronous clear.
    pub clear: bool,
    /// An asynchronous preset.
    pub preset: bool,
}

/// The controls the usable flops of a library can carry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Carriers {
    all: bool,
    flops: Vec<FlopKind>,
}

impl Carriers {
    /// Every control can be carried, whatever the library.
    #[must_use]
    pub fn all() -> Carriers {
        Carriers {
            all: true,
            flops: Vec::new(),
        }
    }

    /// The controls that `flops` can carry.
    #[must_use]
    pub fn new(flops: Vec<FlopKind>) -> Carriers {
        Carriers { all: false, flops }
    }

    /// A flop with an enable pin and the asynchronous controls `clear` and `preset` exists.
    #[must_use]
    pub fn enable(&self, clear: bool, preset: bool) -> bool {
        self.all
            || self
                .flops
                .iter()
                .any(|f| f.enable && (!clear || f.clear) && (!preset || f.preset))
    }

    /// A flop with a synchronous reset (`set` false) or set (`set` true) exists. A register
    /// whose reset value has both kinds of bits can use a flop of each kind, bit by bit.
    #[must_use]
    pub fn sync(&self, set: bool) -> bool {
        self.all
            || self
                .flops
                .iter()
                .any(|f| if set { f.sync_set } else { f.sync_reset })
    }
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
#[allow(
    clippy::many_single_char_names,
    reason = "select, true and false arm, data and register output"
)]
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
    /// The multiplexers the peeling went through.
    bypassed: Vec<OpId>,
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
    let mut reset = shape.reset.map(|kind| (args[at], true, args[at + 1], kind));
    let mut d = args[1];
    let (mut holds, mut taken_reset) = (0, false);
    let mut bypassed = Vec::new();
    while let Some(s) = step(ir, d, q) {
        let mux = ir.value_op(d);
        match s {
            // A hold below a reset under the enable would gate that reset too.
            Step::Hold(sel, take, x) if !matches!(reset, Some((_, _, _, ResetKind::SyncEn))) => {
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
        bypassed.push(mux);
    }
    (holds > 0 || taken_reset).then_some(Plan {
        d,
        terms,
        reset,
        holds,
        taken_reset,
        bypassed,
    })
}

/// A one-bit value that is `v` when `high` and `!v` otherwise.
fn phase(
    ir: &mut WordIr,
    m: WModuleId,
    v: ValueId,
    high: bool,
    op: OpId,
) -> Result<ValueId, Diagnostic> {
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
/// controls, as the module documentation says, and removes the multiplexers that nothing reads
/// any more. Returns the new Word IR and the counts.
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
        let mut bypassed = Vec::new();
        for op in regs {
            let Some(p) = plan(&ir, op) else {
                continue;
            };
            bypassed.extend_from_slice(&p.bypassed);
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
        kill_unread(&mut ir, m, bypassed)?;
    }
    Ok((ir, counts))
}

/// Kills the ops of `cands` (of module `m`) that no live op outside the set reads.
fn kill_unread(ir: &mut WordIr, m: WModuleId, cands: Vec<OpId>) -> Result<(), Diagnostic> {
    let mut set: BTreeSet<OpId> = cands.into_iter().collect();
    loop {
        let mut read: BTreeSet<ValueId> = BTreeSet::new();
        for op in ir.ops_of(m) {
            if !set.contains(&op) {
                read.extend(ir.op_args(op));
            }
        }
        let before = set.len();
        set.retain(|op| !ir.op_results(*op).any(|v| read.contains(&ValueId::new(v))));
        if set.len() == before {
            break;
        }
    }
    let ops: Vec<OpId> = set.into_iter().collect();
    if ops.is_empty() {
        return Ok(());
    }
    ir.kill_ops(&ops)
}

/// [`take_controls`] as a pass of the runner. `counts` holds what the last run did.
#[derive(Clone, Copy, Debug, Default)]
pub struct TakeControls {
    /// What the last run did.
    pub counts: ControlCounts,
}

impl Pass<WordSubject> for TakeControls {
    fn name(&self) -> &'static str {
        "take_controls"
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts) = take_controls(&subject.ir)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
