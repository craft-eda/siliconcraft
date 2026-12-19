//! Register controls from the data of a register: a Word IR pass.
//!
//! The frontend writes a held value as a multiplexer in front of the register and a
//! synchronous reset as a branch to a constant: `q <= rst ? 0 : (en ? x : q)` is
//! `reg(mux(rst, 0, mux(en, x, q)))`. [`ff_extract`] makes these the controls of the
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
//! The pass checks every register it changed exactly, right after it changed it and whatever
//! `run.self_check` says ([`verify_controls`] is the same check for two whole Word IRs): the
//! one-bit selects of the multiplexers and of the controls are the variables, the arms (the
//! data, the constants, the register itself) are opaque, and for every value of the selects
//! the register before and after must choose the same arm. With at most
//! [`ENUMERATE_SELECTS`] selects the check tries every value; with more, each side is a circuit
//! that gives the number of the arm it chooses, and the SAT solver proves that the two numbers
//! never differ. A rare select (a reset that is 1 for one value of a 32-bit counter) is covered
//! as well as any other, which the random patterns of the runner cannot promise. A difference
//! is `SYN0114`, a fault of the pass. The work of one register is bounded by its
//! [`ProofBudget`]: at most `ops` multiplexers on its selects and ops of its controls, and
//! `conflicts` conflicts. A
//! register whose check does not finish within it gets its operands back, keeps its
//! multiplexers as data and gets the note `SYN0115`.
//!
//! `elaborate` runs the pass ([`FfExtract`]) through the runner right after the
//! frontend, before it freezes the Word IR, so the saved Word IR, its frozen copy and the
//! equivalence model carry the controls. The runner checks the result against the Word IR of
//! the frontend with [`crate::WordRefinement`], which compares every register by its next state.
//!
//! Before the controls, `arms` makes a hold arm that is the register through `extract` and
//! `concat` (a memory row that holds through the `concat` of all rows) the register output, so
//! that each row hold is the enable of its register.
//!
//! After the controls, [`holds`] removes a hold that the data of a register already makes
//! (a hold multiplexer on top of the data, or the enable), proved exactly per register.
//!
//! [`Carriers`] says which controls the usable flops of a library can carry; the pass
//! `legalize_dff` keeps those as controls of the Bit IR flop and puts the others into the data,
//! where the logic optimisation sees them.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_kernel::{Env, Job};
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};
use sc_word::{OpId, OpKind, OpSpec, Reset, ResetKind, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{SYN0114, SYN0115, SYN0116};

mod arms;
pub mod holds;
mod onehot;
#[cfg(test)]
pub(crate) use onehot::HOLD_MIN_BITS;
mod split_check;
use crate::word::WordSubject;
use sc_api::fact::Fact;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

/// Registers as `(module name, register name)`.
pub type Known = BTreeSet<(String, String)>;

/// What [`ff_extract`] did, counted in registers (Word IR ops) and bits.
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
    /// Registers left as they were because their check did not finish (`SYN0115`).
    pub unproven: u32,
    /// Holds removed because the data of their register already makes them: hold
    /// multiplexers on top of the data and enables ([`holds`]).
    pub folded: u32,
    /// Registers that keep a hold because its proof did not finish (`SYN0118`).
    pub fold_unproven: u32,
    /// Hold arms that were the register through `extract` and `concat` and became the register
    /// itself (`arms`).
    pub hold_arms: u32,
    /// Hold entries split off a `onehot_mux` into a `mux` (`onehot`).
    pub onehot_holds: u32,
    /// Of those, the splits of a node below an entry that holds nowhere itself (`onehot`).
    pub nested_holds: u32,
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
    gate: bool,
    flops: Vec<FlopKind>,
}

impl Carriers {
    /// Every control can be carried, whatever the library.
    #[must_use]
    pub fn all() -> Carriers {
        Carriers {
            all: true,
            gate: false,
            flops: Vec::new(),
        }
    }

    /// The controls that `flops` can carry.
    #[must_use]
    pub fn new(flops: Vec<FlopKind>) -> Carriers {
        Carriers {
            all: false,
            gate: false,
            flops,
        }
    }

    /// These carriers with a clock gate as a carrier of every enable: the enable stays on the
    /// flop, and the clock gate pass can put a gate in front of the registers that share it.
    #[must_use]
    pub fn with_clock_gate(mut self) -> Carriers {
        self.gate = true;
        self
    }

    /// These carriers without the clock gate: the enable is carried by the flops only.
    #[must_use]
    pub fn without_clock_gate(mut self) -> Carriers {
        self.gate = false;
        self
    }

    /// A clock gate carries every enable (the clock gating is on).
    #[must_use]
    pub fn gate(&self) -> bool {
        self.gate
    }

    /// A clock gate carries the enable of a flop with the asynchronous controls `clear` and
    /// `preset`, and no usable flop does.
    #[must_use]
    pub fn enable_by_gate_only(&self, clear: bool, preset: bool) -> bool {
        self.gate
            && !self.all
            && !self
                .flops
                .iter()
                .any(|f| f.enable && (!clear || f.clear) && (!preset || f.preset))
    }

    /// A flop with an enable pin and the asynchronous controls `clear` and `preset` exists.
    #[must_use]
    pub fn enable(&self, clear: bool, preset: bool) -> bool {
        self.all
            || self.gate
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

/// What the peeling does at one step.
#[derive(Clone, Copy)]
enum Peel {
    /// It takes the step; the kind of the reset after it.
    Take(Option<ResetKind>),
    /// It stops before the step.
    Stop,
}

/// The rule of the peeling for one step: a hold (`hold`) or a reset branch, with `reset` the kind
/// of the reset taken so far and `gated` whether an enable term is taken. A hold below a reset
/// under the enable would gate that reset too, and a register has one reset, so the peeling stops
/// there. A reset taken below an enable term acts under the enable (`rst sync_en`), else it wins
/// over it (`rst sync`).
fn peel(hold: bool, reset: Option<ResetKind>, gated: bool, fault: ControlFault) -> Peel {
    if hold {
        if fault == ControlFault::HoldBelowEnableReset || reset != Some(ResetKind::SyncEn) {
            Peel::Take(reset)
        } else {
            Peel::Stop
        }
    } else if reset.is_none() {
        Peel::Take(Some(if gated {
            ResetKind::SyncEn
        } else {
            ResetKind::Sync
        }))
    } else {
        Peel::Stop
    }
}

fn plan(ir: &WordIr, op: OpId, fault: ControlFault) -> Option<Plan> {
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
        let hold = matches!(s, Step::Hold(..));
        let Peel::Take(after) = peel(hold, reset.map(|r| r.3), !terms.is_empty(), fault) else {
            break;
        };
        match s {
            Step::Hold(sel, take, x) => {
                terms.push((sel, take));
                holds += 1;
                d = x;
            }
            Step::Reset(sel, active, c, x) => {
                reset = after.map(|kind| (sel, active, c, kind));
                taken_reset = true;
                d = x;
            }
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

/// A one-bit value that is `v` when `high` and `!v` otherwise. A new op goes into `added`.
fn phase(
    ir: &mut WordIr,
    m: WModuleId,
    v: ValueId,
    high: bool,
    op: OpId,
    added: &mut Vec<OpId>,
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
    added.push(not);
    Ok(ValueId::new(ir.op_results(not).start))
}

/// The registers with at most this many selects are checked by trying every value of the
/// selects in `elaborate`; the others by a SAT proof.
pub const ENUMERATE_SELECTS: usize = 8;

/// The bounds of the exact check of one register. They count work, never time, so the same
/// input gives the same result on every machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProofBudget {
    /// Registers with at most this many selects are checked by trying every value; the others
    /// by a SAT proof. At most 31.
    pub enumerate: usize,
    /// The most conflicts of the SAT proof of one register.
    pub conflicts: u64,
    /// The most multiplexers on the selects and ops of the controls (each `not` and `and` under
    /// an enable, a reset or a select) that the check of one register reads, before and after
    /// together.
    pub ops: usize,
}

impl ProofBudget {
    /// The budget of `elaborate`.
    pub const DEFAULT: ProofBudget = ProofBudget {
        enumerate: ENUMERATE_SELECTS,
        conflicts: 10_000,
        ops: 10_000,
    };
}

impl Default for ProofBudget {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The bound of a check that did not finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// The SAT proof used this many conflicts without an answer.
    Conflicts(u64),
    /// The register reads more than this many multiplexers and control ops.
    Ops(usize),
}

/// A register whose check did not finish within the [`ProofBudget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unproven {
    /// The register.
    pub op: OpId,
    /// The name of its module.
    pub module: String,
    /// The name of the register.
    pub register: String,
    /// The number of one-bit selects of the check.
    pub selects: usize,
    /// The bound that stopped it.
    pub limit: Limit,
}

impl Unproven {
    /// The note `SYN0115`: the register keeps its multiplexers as data.
    #[must_use]
    pub fn note(&self) -> Diagnostic {
        let why = match self.limit {
            Limit::Conflicts(n) => format!("its proof did not finish within {n} conflicts"),
            Limit::Ops(n) => {
                format!("it reads more than {n} multiplexers and control ops")
            }
        };
        Diagnostic::new(
            SYN0115,
            format!(
                "module {}: register {:?} keeps its multiplexers as data: the exact check of its controls over {} selects did not finish, {why}",
                self.module, self.register, self.selects
            ),
        )
    }
}

/// What [`take_controls_with`] gives.
#[derive(Clone, Debug)]
pub struct Taken {
    /// The Word IR with the controls taken.
    pub ir: WordIr,
    /// What it did.
    pub counts: ControlCounts,
    /// The note `SYN0115` for each register left as it was, in module and op order.
    pub notes: Vec<Diagnostic>,
}

/// [`take_controls_with`] with [`ProofBudget::DEFAULT`] and a job without a limit. The
/// registers left as they were are counted in [`ControlCounts::unproven`].
///
/// # Errors
/// As [`take_controls_with`].
pub fn ff_extract(word: &WordIr) -> Result<(WordIr, ControlCounts), Diagnostic> {
    let t = take_controls_with(word, ProofBudget::DEFAULT, &Job::default())?;
    Ok((t.ir, t.counts))
}

/// Makes the hold multiplexers and the synchronous reset branches of every register its
/// controls, as the module documentation says, checks each register it changed exactly, and
/// removes the multiplexers that nothing reads any more. A register whose check does not
/// finish within `budget` is left as it was, with the note `SYN0115`. The SAT proofs charge
/// `job`.
///
/// # Errors
/// `SYN0114` when the check finds that a register chooses another arm, which is a fault of
/// this pass; `KRN0002` or `KRN0003` from `job`; a diagnostic of the Word IR builder, which
/// would be a fault of this pass too: an input that the verifier accepts gives none.
pub fn take_controls_with(
    word: &WordIr,
    budget: ProofBudget,
    job: &Job,
) -> Result<Taken, Diagnostic> {
    take_controls_faulted(word, budget, job, ControlFault::None)
}

/// A fault that a test puts into the pass, so that its cases must fail. Never set outside
/// tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlFault {
    /// No fault.
    #[default]
    None,
    /// A hold entry is split off a `onehot_mux` whose select is not proved exclusive.
    OnehotUnproved,
    /// The select of a hold entry is taken as total under no conditions of the path.
    OnehotNoAssumptions,
    /// The select of a hold entry is taken as total whatever the conditions say.
    OnehotTotal,
    /// The enable of a hold above the entry is assumed with the other value.
    OnehotFlipHold,
    /// The reset branch above the entry is assumed with the other value.
    OnehotFlipReset,
    /// A multiplexer of the path is edited in place even when another op reads it.
    OnehotInPlace,
    /// The `or` of the bits of several `q` entries leaves out its last bit.
    OnehotDropHoldBit,
    /// An entry `mux(c, x, q)` of a `onehot_mux` is not taken as a hold entry.
    OnehotNoCondEntry,
    /// The condition of an entry `mux(c, x, q)` is taken with the other polarity.
    OnehotCondFlip,
    /// The walk to the `onehot_mux` does not go through an `extract` of the row.
    OnehotNoWindow,
    /// The entries that stay are counted as the entries that are not held at all.
    OnehotRestHeld,
    /// The residual select joins the bit of a conditional entry too.
    OnehotJoinCond,
    /// A hold taken as the enable of a register loads when its select is 0.
    EnablePolarity,
    /// A reset branch taken as the synchronous reset is active when its select is 0.
    ResetPolarity,
    /// A reset taken below an enable is a reset that wins over the enable.
    ResetOverEnable,
    /// A hold below a reset under the enable is taken as an enable term too.
    HoldBelowEnableReset,
    /// Of several enable terms only the first is the enable.
    LostEnableTerm,
    /// A hold on top of the data is removed without the proof that it is redundant.
    HoldUnproved,
    /// The enable is removed without the proof that it is redundant.
    EnableUnproved,
    /// The enable is removed even when a reset acts under it.
    EnableUnderResetDropped,
    /// The walk does not look for a hold below an entry that holds nowhere itself.
    NestedNoDescend,
    /// The walk goes into an entry that another op reads too.
    NestedShared,
    /// The walk below the first node goes on past its bound of work.
    NestedNoBudget,
    /// The walk looks for a nested hold below a reset that acts under the enable.
    NestedUnderEnableReset,
    /// The walk looks for a nested hold in a register narrower than its bound.
    NestedNarrow,
    /// A hold entry is split off the data of a register narrower than the bound, with no
    /// `extract` of a row on the way.
    OnehotNarrow,
    /// A row of an array register is not known as a row once a split removed its `extract`.
    OnehotRowForgotten,
}

impl ControlFault {
    /// Every fault but `None`, in a fixed order.
    pub const ALL: [ControlFault; 27] = [
        ControlFault::OnehotUnproved,
        ControlFault::OnehotNoAssumptions,
        ControlFault::OnehotTotal,
        ControlFault::OnehotFlipHold,
        ControlFault::OnehotFlipReset,
        ControlFault::OnehotInPlace,
        ControlFault::OnehotDropHoldBit,
        ControlFault::OnehotNoCondEntry,
        ControlFault::OnehotCondFlip,
        ControlFault::OnehotNoWindow,
        ControlFault::OnehotRestHeld,
        ControlFault::OnehotJoinCond,
        ControlFault::EnablePolarity,
        ControlFault::ResetPolarity,
        ControlFault::ResetOverEnable,
        ControlFault::HoldBelowEnableReset,
        ControlFault::LostEnableTerm,
        ControlFault::HoldUnproved,
        ControlFault::EnableUnproved,
        ControlFault::EnableUnderResetDropped,
        ControlFault::NestedNoDescend,
        ControlFault::NestedShared,
        ControlFault::NestedNoBudget,
        ControlFault::NestedUnderEnableReset,
        ControlFault::NestedNarrow,
        ControlFault::OnehotNarrow,
        ControlFault::OnehotRowForgotten,
    ];

    /// The name as the `MUTATE:` line of a case writes it after `ff_extract.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ControlFault::None => "none",
            ControlFault::OnehotUnproved => "onehot_unproved",
            ControlFault::OnehotNoAssumptions => "onehot_no_assumptions",
            ControlFault::OnehotTotal => "onehot_total",
            ControlFault::OnehotFlipHold => "onehot_flip_hold",
            ControlFault::OnehotFlipReset => "onehot_flip_reset",
            ControlFault::OnehotInPlace => "onehot_in_place",
            ControlFault::OnehotDropHoldBit => "onehot_drop_hold_bit",
            ControlFault::OnehotNoCondEntry => "onehot_no_cond_entry",
            ControlFault::OnehotCondFlip => "onehot_cond_flip",
            ControlFault::OnehotNoWindow => "onehot_no_window",
            ControlFault::OnehotRestHeld => "onehot_rest_held",
            ControlFault::OnehotJoinCond => "onehot_join_cond",
            ControlFault::EnablePolarity => "enable_polarity",
            ControlFault::ResetPolarity => "reset_polarity",
            ControlFault::ResetOverEnable => "reset_over_enable",
            ControlFault::HoldBelowEnableReset => "hold_below_enable_reset",
            ControlFault::LostEnableTerm => "lost_enable_term",
            ControlFault::HoldUnproved => "hold_unproved",
            ControlFault::EnableUnproved => "enable_unproved",
            ControlFault::EnableUnderResetDropped => "enable_under_reset_dropped",
            ControlFault::NestedNoDescend => "nested_no_descend",
            ControlFault::NestedShared => "nested_shared",
            ControlFault::NestedNoBudget => "nested_no_budget",
            ControlFault::NestedUnderEnableReset => "nested_under_enable_reset",
            ControlFault::NestedNarrow => "nested_narrow",
            ControlFault::OnehotNarrow => "onehot_narrow",
            ControlFault::OnehotRowForgotten => "onehot_row_forgotten",
        }
    }
}

/// [`take_controls_with`] with a fault of the pass, for the tests.
///
/// # Errors
/// As [`take_controls_with`].
pub fn take_controls_faulted(
    word: &WordIr,
    budget: ProofBudget,
    job: &Job,
    fault: ControlFault,
) -> Result<Taken, Diagnostic> {
    take_controls_among(word, budget, job, fault, None)
}

/// The registers of `word` as `(module, register name)`: what an earlier run of the pass has
/// seen (`FfExtract::known`).
#[must_use]
pub fn registers_of(word: &WordIr) -> Known {
    let mut out = Known::new();
    for m in word.modules() {
        if word.is_library(m) {
            continue;
        }
        for op in word.ops_of(m) {
            if word.op_kind(op) == OpKind::Reg {
                out.insert((
                    word.module_name(m).to_owned(),
                    reg_name(word, op).to_owned(),
                ));
            }
        }
    }
    out
}

/// Whether `word` has a register that `known` does not name.
#[must_use]
pub fn has_unknown(word: &WordIr, known: &Known) -> bool {
    word.modules().into_iter().any(|m| {
        !word.is_library(m)
            && word.ops_of(m).into_iter().any(|op| {
                word.op_kind(op) == OpKind::Reg
                    && !known.contains(&(
                        word.module_name(m).to_owned(),
                        reg_name(word, op).to_owned(),
                    ))
            })
    })
}

/// The name of register `op`.
fn reg_name(word: &WordIr, op: OpId) -> &str {
    word.str(StrId::new(word.op_attr(op)[1]))
}

/// [`take_controls_faulted`] on the registers that `known` does not name (all of them with
/// `None`): the registers that an earlier run took the controls of are left as they are.
///
/// # Errors
/// As [`take_controls_with`].
pub fn take_controls_among(
    word: &WordIr,
    budget: ProofBudget,
    job: &Job,
    fault: ControlFault,
    known: Option<&Known>,
) -> Result<Taken, Diagnostic> {
    let mut counts = ControlCounts::default();
    let mut notes = Vec::new();
    // A hold entry of a `onehot_mux` becomes the hold arm of a `mux`. The checks below read
    // the module as it is after that rewrite on both sides; the rewrite itself is checked
    // below as an equality of what each module shows, `undef` included.
    let mut split = word.clone();
    let mut split_modules = Vec::new();
    for m in word.modules() {
        if !word.is_library(m) {
            let (n, nested) = onehot::normalise_module(&mut split, m, fault)?;
            counts.onehot_holds += n;
            counts.nested_holds += nested;
            if n > 0 {
                split_modules.push(m);
            }
        }
    }
    // The split is an equality, with `undef` kept: nothing else checks that at run time, since
    // the checks below read the module after the split on both sides.
    {
        let (before, after): (&WordIr, &WordIr) = (word, &split);
        sc_kernel::try_map(&split_modules, |_, m| {
            split_check::verify_splits(before, after, *m)
        })?;
    }
    let word = &split;
    let mut ir = word.clone();
    for m in word.modules() {
        if word.is_library(m) {
            continue;
        }
        // The large `concat` ops of the module, found by index: the ops of the rows do not
        // change below, so the table stays valid for the whole module.
        let idx = holds::Concats::of_module(&ir, m);
        // A hold arm that is the register through `extract` and `concat` becomes the register.
        // The exact check below compares against the input and reads such an arm as the
        // register on both sides.
        counts.hold_arms += arms::normalise_module(&mut ir, m, &idx)?;
        let module_name = word.module_name(m);
        let regs: Vec<OpId> = word
            .ops_of(m)
            .into_iter()
            .filter(|o| word.op_kind(*o) == OpKind::Reg)
            .filter(|o| {
                known.is_none_or(|k| {
                    !k.contains(&(module_name.to_owned(), reg_name(word, *o).to_owned()))
                })
            })
            .collect();
        let mut bypassed = Vec::new();
        for op in regs {
            if let Some(p) = plan(&ir, op, fault)
                && !take(
                    word,
                    &mut ir,
                    (m, op),
                    &p,
                    fault,
                    (budget, job),
                    &idx,
                    &mut counts,
                    &mut notes,
                    &mut bypassed,
                )?
            {
                // The register keeps its multiplexers as data (`SYN0115`).
                continue;
            }
            let f = holds::fold(&mut ir, &idx, m, op, budget, job, fault)?;
            counts.folded += f.holds;
            bypassed.extend(f.removed);
            if let Some(n) = f.note {
                counts.fold_unproven += 1;
                notes.push(n);
            }
        }
        ir.kill_unread_among(m, bypassed)?;
    }
    Ok(Taken { ir, counts, notes })
}

/// Takes the controls of register `op` of module `m` by `p`, and checks it. False when the
/// check did not finish and the register got its operands back.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of the pass that one register changes"
)]
fn take(
    word: &WordIr,
    ir: &mut WordIr,
    (m, op): (WModuleId, OpId),
    p: &Plan,
    fault: ControlFault,
    (budget, job): (ProofBudget, &Job),
    idx: &holds::Concats,
    counts: &mut ControlCounts,
    notes: &mut Vec<Diagnostic>,
    bypassed: &mut Vec<OpId>,
) -> Result<bool, Diagnostic> {
    let mut added = Vec::new();
    let mut ens = Vec::with_capacity(p.terms.len());
    for (sel, take) in &p.terms {
        let high = *take != (fault == ControlFault::EnablePolarity);
        ens.push(phase(ir, m, *sel, high, op, &mut added)?);
    }
    if fault == ControlFault::LostEnableTerm {
        ens.truncate(1);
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
            added.push(and);
            Some(ValueId::new(ir.op_results(and).start))
        }
    };
    let reset = match p.reset {
        None => None,
        Some((sel, active, value, kind)) => Some(Reset {
            kind: if fault == ControlFault::ResetOverEnable && kind == ResetKind::SyncEn {
                ResetKind::Sync
            } else {
                kind
            },
            signal: phase(
                ir,
                m,
                sel,
                active != (fault == ControlFault::ResetPolarity),
                op,
                &mut added,
            )?,
            value,
        }),
    };
    ir.set_reg_controls(op, p.d, en, reset)?;
    if let Some(u) = check_register(word, ir, m, op, budget, job, [idx, idx])? {
        restore(word, ir, op)?;
        if !added.is_empty() {
            ir.kill_ops(&added)?;
        }
        notes.push(u.note());
        counts.unproven += 1;
        return Ok(false);
    }
    bypassed.extend_from_slice(&p.bypassed);
    if p.taken_reset {
        match reset.map(|r| r.kind) {
            Some(ResetKind::SyncEn) => counts.resets_under_enable += 1,
            _ => counts.resets += 1,
        }
    }
    counts.registers += 1;
    counts.holds += p.holds;
    counts.bits += u64::from(ir.value_width(p.d));
    Ok(true)
}

/// Gives register `op` of `ir` the operands it has in `word` again.
fn restore(word: &WordIr, ir: &mut WordIr, op: OpId) -> Result<(), Diagnostic> {
    let args = word.op_args(op);
    let Some(shape) = word.reg_shape(op) else {
        return Ok(());
    };
    let at = 2 + usize::from(shape.enable);
    let en = shape.enable.then(|| args[2]);
    let reset = shape.reset.map(|kind| Reset {
        kind,
        signal: args[at],
        value: args[at + 1],
    });
    ir.set_reg_controls(op, args[1], en, reset)
}

/// The atoms of a one-bit control: the values under its `not` and `and` ops. Each value is
/// visited once; returns the number visited.
fn atoms(ir: &WordIr, v: ValueId, out: &mut BTreeSet<ValueId>) -> usize {
    let mut seen = BTreeSet::new();
    let mut stack = vec![v];
    while let Some(x) = stack.pop() {
        if !seen.insert(x) {
            continue;
        }
        let op = ir.value_op(x);
        match ir.op_kind(op) {
            OpKind::Not | OpKind::And if ir.value_width(x) == 1 => stack.extend(ir.op_args(op)),
            _ => {
                out.insert(x);
            }
        }
    }
    seen.len()
}

/// The value of a one-bit control under `assign` (one value per atom, in the order of
/// `vars`). `memo` holds the values already found under this `assign`.
fn bit(
    ir: &WordIr,
    v: ValueId,
    vars: &[ValueId],
    assign: &[bool],
    memo: &mut BTreeMap<ValueId, bool>,
) -> bool {
    if let Ok(i) = vars.binary_search(&v) {
        return assign[i];
    }
    if let Some(b) = memo.get(&v) {
        return *b;
    }
    let op = ir.value_op(v);
    let b = match ir.op_kind(op) {
        OpKind::Not => !bit(ir, ir.op_args(op)[0], vars, assign, memo),
        _ => ir
            .op_args(op)
            .iter()
            .all(|a| bit(ir, *a, vars, assign, memo)),
    };
    memo.insert(v, b);
    b
}

/// The multiplexers of one side of a check whose select is made of the variables only, by
/// result, with their operands.
type Muxes = BTreeMap<ValueId, [ValueId; 3]>;

/// The operands of a register: the data, the enable and the reset (kind, signal, value).
fn reg_parts(ir: &WordIr, op: OpId) -> Option<RegParts> {
    let shape = ir.reg_shape(op)?;
    let args = ir.op_args(op);
    let at = 2 + usize::from(shape.enable);
    Some((
        args[1],
        shape.enable.then(|| args[2]),
        shape.reset.map(|k| (k, args[at], args[at + 1])),
    ))
}

type RegParts = (
    ValueId,
    Option<ValueId>,
    Option<(ResetKind, ValueId, ValueId)>,
);

/// The arm a register chooses at the next edge under `assign`: the reset value, the register
/// itself, or the arm its data reaches through the multiplexers whose select is made of the
/// variables only.
fn arm(
    ir: &WordIr,
    op: OpId,
    vars: &[ValueId],
    muxes: &Muxes,
    canon: &Canon<'_>,
    assign: &[bool],
) -> ValueId {
    let q = ValueId::new(ir.op_results(op).start);
    let Some((d, en, reset)) = reg_parts(ir, op) else {
        return q;
    };
    let mut d = canon.of(d);
    let mut memo = BTreeMap::new();
    while let Some([s, t, f]) = muxes.get(&d) {
        d = if bit(ir, *s, vars, assign, &mut memo) {
            *t
        } else {
            *f
        };
    }
    let loads = en.is_none_or(|e| bit(ir, e, vars, assign, &mut memo));
    match reset.map(|(k, r, v)| (k, bit(ir, r, vars, assign, &mut memo), v)) {
        Some((ResetKind::SyncEn, r, v)) => {
            if !loads {
                q
            } else if r {
                v
            } else {
                d
            }
        }
        Some((_, true, v)) => v,
        _ if !loads => q,
        _ => d,
    }
}

/// One side of a check: the multiplexers on the selects under the data of the register, in
/// `order` (each after the ones it reads) and by result in `muxes`.
#[derive(Default)]
struct Side {
    order: Vec<ValueId>,
    muxes: Muxes,
}

/// The pieces of `extract` and `concat` that is the register itself, read as its output. A hold
/// arm that is the bits of the register through `extract` and `concat` is the register, so both
/// sides of a check name the same arm whether `arms` rewrote it or not.
struct Canon<'a> {
    ir: &'a WordIr,
    idx: &'a holds::Concats,
    /// The output of the register and its width.
    q: ValueId,
    w: u32,
}

/// The pieces of the value `v` that [`Canon::of`] follows at most.
const WHOLE_LIMIT: usize = 64;

impl Canon<'_> {
    /// `q` when `v` is the whole register through `extract` and `concat`, else `v`.
    fn of(&self, v: ValueId) -> ValueId {
        let whole = v == self.q
            || (self.ir.value_width(v) == self.w
                && holds::is_whole(self.ir, self.idx, v, self.q, WHOLE_LIMIT));
        if whole { self.q } else { v }
    }
}

/// Collects the multiplexers on the selects under `root` into `side` and the values they
/// choose from into `leaves`, an arm that is the register as the register. Every multiplexer
/// and every op visited to find the atoms of a select counts one in `count`; false when it
/// passes `limit`.
fn cone(
    canon: &Canon<'_>,
    root: ValueId,
    vars: &[ValueId],
    limit: usize,
    side: &mut Side,
    leaves: &mut BTreeSet<ValueId>,
    count: &mut usize,
) -> bool {
    let ir = canon.ir;
    let mut seen = BTreeSet::new();
    let mut select_ok: BTreeMap<ValueId, bool> = BTreeMap::new();
    let mut stack = vec![(canon.of(root), false)];
    while let Some((v, done)) = stack.pop() {
        if done {
            side.order.push(v);
            continue;
        }
        if !seen.insert(v) {
            continue;
        }
        let m = ir.value_op(v);
        let a = ir.op_args(m);
        let mux = ir.op_kind(m) == OpKind::Mux
            && *select_ok.entry(a[0]).or_insert_with(|| {
                let mut sel = BTreeSet::new();
                *count += atoms(ir, a[0], &mut sel);
                sel.iter().all(|x| vars.binary_search(x).is_ok())
            });
        if mux {
            *count += 1;
            let (t, f) = (canon.of(a[1]), canon.of(a[2]));
            side.muxes.insert(v, [a[0], t, f]);
            stack.extend([(v, true), (t, false), (f, false)]);
        } else {
            leaves.insert(v);
        }
        if *count > limit {
            return false;
        }
    }
    true
}

/// The clauses of one check: a literal for each variable and the constant true.
struct Cnf {
    s: BatSolver,
    t: Lit,
    vars: Vec<Lit>,
    /// The literal of each control value of the side being encoded.
    controls: BTreeMap<ValueId, Lit>,
}

impl Cnf {
    fn new(n: usize) -> Cnf {
        let mut s = BatSolver::new();
        let t = Lit::pos(s.new_var());
        s.add_clause(&[t]);
        let vars = (0..n).map(|_| Lit::pos(s.new_var())).collect();
        Cnf {
            s,
            t,
            vars,
            controls: BTreeMap::new(),
        }
    }

    fn fresh(&mut self) -> Lit {
        Lit::pos(self.s.new_var())
    }

    /// `s ? a : b`.
    fn mux(&mut self, s: Lit, a: Lit, b: Lit) -> Lit {
        if a == b || s == self.t {
            return a;
        }
        if s == !self.t {
            return b;
        }
        let o = self.fresh();
        self.s.add_clause(&[!s, !a, o]);
        self.s.add_clause(&[!s, a, !o]);
        self.s.add_clause(&[s, !b, o]);
        self.s.add_clause(&[s, b, !o]);
        o
    }

    /// The literal of a one-bit control, as [`bit`] reads it.
    fn control(&mut self, ir: &WordIr, v: ValueId, vars: &[ValueId]) -> Lit {
        if let Ok(i) = vars.binary_search(&v) {
            return self.vars[i];
        }
        if let Some(l) = self.controls.get(&v) {
            return *l;
        }
        let op = ir.value_op(v);
        let o = if ir.op_kind(op) == OpKind::Not {
            !self.control(ir, ir.op_args(op)[0], vars)
        } else {
            let xs: Vec<Lit> = ir
                .op_args(op)
                .iter()
                .map(|a| self.control(ir, *a, vars))
                .collect();
            let o = self.fresh();
            let mut all = vec![o];
            for x in xs {
                self.s.add_clause(&[!o, x]);
                all.push(!x);
            }
            self.s.add_clause(&all);
            o
        };
        self.controls.insert(v, o);
        o
    }

    /// The code of the arm a register chooses, as [`arm`] does, with `side` the multiplexers
    /// of its data (from [`cone`]) and `code` the code of each arm.
    #[allow(
        clippy::many_single_char_names,
        reason = "data, register output, select and arms, as in `arm`"
    )]
    fn arm(
        &mut self,
        ir: &WordIr,
        op: OpId,
        vars: &[ValueId],
        side: &Side,
        canon: &Canon<'_>,
        code: &BTreeMap<ValueId, Vec<Lit>>,
    ) -> Vec<Lit> {
        self.controls.clear();
        let q = ValueId::new(ir.op_results(op).start);
        let Some((d, en, reset)) = reg_parts(ir, op) else {
            return code[&q].clone();
        };
        let d = canon.of(d);
        let mut muxes: BTreeMap<ValueId, Vec<Lit>> = BTreeMap::new();
        for v in &side.order {
            let [s, t, f] = side.muxes[v];
            let s = self.control(ir, s, vars);
            let pick = |x: &ValueId| muxes.get(x).unwrap_or_else(|| &code[x]).clone();
            let (t, f) = (pick(&t), pick(&f));
            let c = t.iter().zip(&f).map(|(a, b)| self.mux(s, *a, *b)).collect();
            muxes.insert(*v, c);
        }
        let d = muxes.remove(&d).unwrap_or_else(|| code[&d].clone());
        let q = code[&q].clone();
        let pick = |me: &mut Cnf, s: Lit, a: &[Lit], b: &[Lit]| -> Vec<Lit> {
            a.iter().zip(b).map(|(x, y)| me.mux(s, *x, *y)).collect()
        };
        let loads = en.map(|e| self.control(ir, e, vars));
        let held = |me: &mut Cnf, x: &[Lit]| match loads {
            Some(l) => pick(me, l, x, &q),
            None => x.to_vec(),
        };
        match reset {
            Some((ResetKind::SyncEn, r, v)) => {
                let r = self.control(ir, r, vars);
                let inner = pick(self, r, &code[&v], &d);
                held(self, &inner)
            }
            Some((_, r, v)) => {
                let r = self.control(ir, r, vars);
                let below = held(self, &d);
                pick(self, r, &code[&v], &below)
            }
            None => held(self, &d),
        }
    }
}

/// Checks register `op` of module `m` exactly: `after` must choose the same arm as `before` at
/// the next edge for every value of its selects, and keep its clock and its asynchronous
/// reset. With at most `budget.enumerate` selects it tries every value; with more it proves
/// it with SAT. Returns the register when the check did not finish within `budget`.
///
/// The work is bounded per register by `budget.ops`, the multiplexers on the selects plus the
/// ops visited to find the atoms of each control and distinct select (each visited once per
/// control): then either `2^budget.enumerate` walks, each visiting each of those once, or one
/// clause set with a few clauses for each of them times the bits of the arm number (the
/// literal of a control is made once per side), and `budget.conflicts` conflicts.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the structural checks, the enumeration and the proof of one register"
)]
fn check_register(
    before: &WordIr,
    after: &WordIr,
    m: WModuleId,
    op: OpId,
    budget: ProofBudget,
    job: &Job,
    idx: [&holds::Concats; 2],
) -> Result<Option<Unproven>, Diagnostic> {
    let name = before.str(sc_word::StrId::new(before.op_attr(op)[1]));
    let fail = |why: String| {
        Diagnostic::new(
            SYN0114,
            format!(
                "module {}: the controls taken for register {name:?} are not exact: {why}",
                before.module_name(m)
            ),
        )
    };
    let (Some(sb), Some(sa)) = (before.reg_shape(op), after.reg_shape(op)) else {
        return Err(fail("its flags are not valid".into()));
    };
    let (ab, aa) = (before.op_args(op), after.op_args(op));
    if ab[0] != aa[0] {
        return Err(fail("its clock changed".into()));
    }
    let asynchronous = |s: sc_word::RegShape, a: &[ValueId]| {
        (s.reset == Some(ResetKind::Async)).then(|| {
            let i = 2 + usize::from(s.enable);
            (a[i], a[i + 1])
        })
    };
    if asynchronous(sb, &ab) != asynchronous(sa, &aa) {
        return Err(fail("its asynchronous reset changed".into()));
    }
    let mut vars = BTreeSet::new();
    let mut controls = 0;
    for (ir, s, a) in [(before, sb, &ab), (after, sa, &aa)] {
        let mut i = 2;
        if s.enable {
            controls += atoms(ir, a[2], &mut vars);
            i = 3;
        }
        if s.reset.is_some() {
            controls += atoms(ir, a[i], &mut vars);
        }
    }
    let vars: Vec<ValueId> = vars.into_iter().collect();
    let mut count = controls;
    let unproven = |limit| Unproven {
        op,
        module: before.module_name(m).to_owned(),
        register: name.to_owned(),
        selects: vars.len(),
        limit,
    };
    // The multiplexers on the selects and the arms, before and after.
    let q = ValueId::new(before.op_results(op).start);
    let mut leaves = BTreeSet::from([q]);
    let mut sides = [Side::default(), Side::default()];
    let w = before.value_width(q);
    let canon = [
        Canon {
            ir: before,
            idx: idx[0],
            q,
            w,
        },
        Canon {
            ir: after,
            idx: idx[1],
            q,
            w,
        },
    ];
    for (k, (ir, a)) in [(before, &ab), (after, &aa)].into_iter().enumerate() {
        if count > budget.ops
            || !cone(
                &canon[k],
                a[1],
                &vars,
                budget.ops,
                &mut sides[k],
                &mut leaves,
                &mut count,
            )
        {
            return Ok(Some(unproven(Limit::Ops(budget.ops))));
        }
        if let Some((_, _, v)) = reg_parts(ir, op).and_then(|p| p.2) {
            leaves.insert(v);
        }
    }
    let differs = |assign: &[bool]| {
        let (x, y) = (
            arm(before, op, &vars, &sides[0].muxes, &canon[0], assign),
            arm(after, op, &vars, &sides[1].muxes, &canon[1], assign),
        );
        (x != y).then(|| {
            let values: Vec<String> = vars
                .iter()
                .zip(assign)
                .map(|(v, b)| format!("{v}={}", u8::from(*b)))
                .collect();
            fail(format!(
                "with {} it takes {y} where it took {x}",
                values.join(" ")
            ))
        })
    };
    if vars.len() <= budget.enumerate.min(31) {
        let mut assign = vec![false; vars.len()];
        for n in 0..1u32 << vars.len() {
            for (i, a) in assign.iter_mut().enumerate() {
                *a = n >> i & 1 == 1;
            }
            if let Some(e) = differs(&assign) {
                return Err(e);
            }
        }
        return Ok(None);
    }
    // Each arm gets a number; the code of a register is the number of the arm it chooses.
    let mut cnf = Cnf::new(vars.len());
    let width = (leaves.len() - 1).bit_width().max(1) as usize;
    let t = cnf.t;
    let code: BTreeMap<ValueId, Vec<Lit>> = leaves
        .iter()
        .enumerate()
        .map(|(i, v)| {
            (
                *v,
                (0..width)
                    .map(|j| if i >> j & 1 == 1 { t } else { !t })
                    .collect(),
            )
        })
        .collect();
    let x = cnf.arm(before, op, &vars, &sides[0], &canon[0], &code);
    let y = cnf.arm(after, op, &vars, &sides[1], &canon[1], &code);
    let mut any = Vec::with_capacity(width);
    for (a, b) in x.iter().zip(&y) {
        let d = cnf.fresh();
        cnf.s.add_clause(&[!d, *a, *b]);
        cnf.s.add_clause(&[!d, !*a, !*b]);
        any.push(d);
    }
    cnf.s.add_clause(&any);
    match cnf.s.solve(&[], Budget::conflicts(budget.conflicts), job)? {
        SatResult::Unsat(_) => Ok(None),
        SatResult::Exhausted => Ok(Some(unproven(Limit::Conflicts(budget.conflicts)))),
        SatResult::Sat(model) => {
            let assign: Vec<bool> = cnf.vars.iter().map(|l| model.lit_value(*l)).collect();
            Err(differs(&assign).unwrap_or_else(|| {
                Diagnostic::new(
                    SYN0116,
                    format!(
                        "module {}: register {name:?}: the SAT model of the check of its controls is not a difference of the walk",
                        before.module_name(m)
                    ),
                )
            }))
        }
    }
}

/// Checks exactly that every register of `after` whose operands differ from `before` chooses
/// the same arm at the next edge for every value of its selects, and keeps its clock and its
/// asynchronous reset (see [`take_controls_with`] for the method and the bounds). The
/// registers are paired by op; `after` holds every op of `before`. Returns the registers whose
/// check did not finish within `budget`.
///
/// # Errors
/// `SYN0114` for the first register that differs or whose flags are not valid; `KRN0002` or
/// `KRN0003` from `job`.
pub fn verify_controls(
    before: &WordIr,
    after: &WordIr,
    budget: ProofBudget,
    job: &Job,
) -> Result<Vec<Unproven>, Diagnostic> {
    let mut out = Vec::new();
    for m in before.modules() {
        if before.is_library(m) {
            continue;
        }
        let (bi, ai) = (
            holds::Concats::of_module(before, m),
            holds::Concats::of_module(after, m),
        );
        for op in before.ops_of(m) {
            if before.op_kind(op) != OpKind::Reg
                || (before.op_args(op) == after.op_args(op)
                    && before.op_attr(op) == after.op_attr(op))
            {
                continue;
            }
            out.extend(check_register(
                before,
                after,
                m,
                op,
                budget,
                job,
                [&bi, &ai],
            )?);
        }
    }
    Ok(out)
}

/// [`take_controls_with`] as a pass of the runner, on the job of the step. `counts` and `notes`
/// hold what the last run did.
#[derive(Clone, Debug, Default)]
pub struct FfExtract {
    /// The bounds of the check of one register.
    pub budget: ProofBudget,
    /// What the last run did.
    pub counts: ControlCounts,
    /// The note `SYN0115` for each register the last run left as it was.
    pub notes: Vec<Diagnostic>,
    /// A fault of the pass, for the tests.
    pub fault: ControlFault,
    /// The registers that an earlier run of the pass has seen: the pass leaves them as they are
    /// (the stage `lower` runs it again for the registers that `sroa` made, and a register that
    /// kept its multiplexers as data in `elaborate` would raise its note a second time).
    pub known: Option<std::sync::Arc<Known>>,
}

impl FfExtract {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "ff_extract",
        "Make the hold multiplexers and constant reset branches of each register its enable and synchronous reset",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_codes(&["SYN0114", "SYN0115", "SYN0116", "SYN0117", "SYN0118", "SYN0119", "SYN0137"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for FfExtract {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let t = take_controls_among(
            &subject.ir,
            self.budget,
            &env.job,
            self.fault,
            self.known.as_deref(),
        )?;
        subject.ir = t.ir;
        self.counts = t.counts;
        self.notes = t.notes;
        Ok(())
    }
}
