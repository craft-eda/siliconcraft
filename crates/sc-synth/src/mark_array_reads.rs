//! `mark_array_reads`: the read of an array is marked as such, from the structure of the
//! `onehot_mux` alone.
//!
//! The mark (`WordIr::set_array_read`) makes the stage `lower` open an `ArrayRead` region for the
//! `onehot_mux`, which `logic_opt` then leaves alone, so the rows of a register file keep one
//! regular read tree for every bit of a word. The Bit IR has no array-read op, so the region is
//! the only way to carry the read across `lower`.
//!
//! The pass runs first in `elaborate`, before `canonicalize`, `width_reduce` and `gvn`, so the
//! marked read is frozen as before. A `onehot_mux` is marked when:
//!
//! - its select is a `concat` of at least [`MIN_ROWS`] one-bit hits (the first hit is bit 0);
//! - every hit but the last is `icmp eq` of one index against a constant, the constants being
//!   distinct (the last hit is the else or one more label);
//! - the entries that go with those hits are distinct signals: an input, a free value, a
//!   register, a latch or an instance output, or an `extract` of one, with at most one constant
//!   row (the register file entry that is tied to zero). Rows that are parts of one value are a
//!   shifter, and rows that are constants or computed values are logic: neither is a read of rows.
//!
//! A `onehot_mux` that is marked already stays marked, so the pass is idempotent. The mark
//! changes no value, so the check is `WordRefinement`; the ops that got the mark are in
//! [`MarkArrayReads::marked`].
//!
//! The read of an unpacked array with a computed index gets its mark from `expand_array_get`,
//! which builds the decoded form and is the one place that chooses it.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`, costed
//! by the op count), then one `set_array_read` for each op that gets the mark, serial and
//! edit-sized. The output is the same at any thread count: the plans follow op order. Peak
//! memory is one list of ops for each module in flight.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{OpId, OpKind, Pred, ValueId, WModuleId, WordIr};

use crate::codes::SYN1728;
use crate::word::WordSubject;

/// The fewest entries a `onehot_mux` must have to be marked as the read of an array.
///
/// A smaller read keeps no region. The value is measured, not a rule of the structure: a minimum
/// of 2 (no threshold) was worse on the five sky130 designs under the node-order band (the mean
/// path 0.9 % longer, the area of cvfpu.full 4 % larger; page "Bit lowering", evidence). It is no
/// knob, and `expand_array_get` marks its decoded form from the same value.
pub const MIN_ROWS: usize = 16;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkFault {
    /// A constant row counts as a signal.
    MarkConstantRows,
    /// Rows that are the same signal, or parts of one value, count as distinct.
    MarkSharedRows,
    /// The hits may compare different indices.
    SkipIndexCheck,
    /// The mark is not set.
    DropMark,
}

impl MarkFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [MarkFault] = &[
        MarkFault::MarkConstantRows,
        MarkFault::MarkSharedRows,
        MarkFault::SkipIndexCheck,
        MarkFault::DropMark,
    ];

    /// The name after `mark_array_reads.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MarkFault::MarkConstantRows => "mark_constant_rows",
            MarkFault::MarkSharedRows => "mark_shared_rows",
            MarkFault::SkipIndexCheck => "skip_index_check",
            MarkFault::DropMark => "drop_mark",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<MarkFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkCounts {
    /// Reads that got the mark.
    pub marked: u32,
    /// Reads that had the mark already.
    pub kept: u32,
}

/// The pass.
#[derive(Debug, Default)]
pub struct MarkArrayReads {
    /// A fault for the tests.
    pub fault: Option<MarkFault>,
    /// What the last run did.
    pub counts: MarkCounts,
    /// The ops of the last run that got the mark, with the name of their module, in module and
    /// op order.
    pub marked: Vec<(String, OpId)>,
}

/// The signal that `v` reads, when `v` is a signal and no computed value: the value of an input,
/// a free value, a register, a latch or an instance output, or of a part of one (the signal is
/// the whole value, so parts of one vector have one root). With `constants` a constant is its own
/// root (the fault `MarkConstantRows`).
fn signal_root(ir: &WordIr, v: ValueId, constants: bool) -> Option<ValueId> {
    let mut v = v;
    loop {
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Undef | OpKind::Input | OpKind::Reg | OpKind::Latch | OpKind::Inst => {
                return Some(v);
            }
            OpKind::Const if constants => return Some(v),
            OpKind::Extract => v = ir.op_args(op)[0],
            _ => return None,
        }
    }
}

/// Whether `rows` are distinct signals, with at most one constant row: the register that is tied
/// to zero in a register file is a row of the table that no signal drives. Two or more constant
/// rows make a table of logic that `logic_opt` shrinks.
fn rows_are_signals(ir: &WordIr, rows: &[ValueId], fault: Option<MarkFault>) -> bool {
    let constants = fault == Some(MarkFault::MarkConstantRows);
    let shared = fault == Some(MarkFault::MarkSharedRows);
    let mut seen = BTreeSet::new();
    let mut tied = 0u32;
    rows.iter().all(|d| {
        if !constants && ir.op_kind(ir.value_op(*d)) == OpKind::Const {
            tied += 1;
            return tied <= 1;
        }
        signal_root(ir, *d, constants).is_some_and(|r| shared || seen.insert(r))
    })
}

/// Whether `hits` are the decode of one index: `index == constant` with distinct constants.
fn hits_decode_one_index(ir: &WordIr, hits: &[ValueId], fault: Option<MarkFault>) -> bool {
    let mut index: Option<ValueId> = None;
    let mut seen = BTreeSet::new();
    for h in hits {
        let op = ir.value_op(*h);
        if ir.op_kind(op) != OpKind::Icmp || ir.icmp_pred(op) != Some(Pred::Eq) {
            return false;
        }
        let args = ir.op_args(op);
        let (x, c) = match (
            craft_word::affine::const_of(ir, args[0]),
            craft_word::affine::const_of(ir, args[1]),
        ) {
            (None, Some(c)) => (args[0], c),
            (Some(c), None) => (args[1], c),
            _ => return false,
        };
        if fault != Some(MarkFault::SkipIndexCheck) && *index.get_or_insert(x) != x {
            return false;
        }
        if !seen.insert(c) {
            return false;
        }
    }
    true
}

/// Whether the `onehot_mux` `op` reads a table of signals by an index.
fn is_array_read(ir: &WordIr, op: OpId, fault: Option<MarkFault>) -> bool {
    let args = ir.op_args(op);
    let sel = ir.value_op(args[0]);
    if ir.op_kind(sel) != OpKind::Concat {
        return false;
    }
    // The first operand of a `concat` is its top bit, so the hits are the operands reversed.
    let hits: Vec<ValueId> = ir.op_args(sel).into_iter().rev().collect();
    let data = &args[1..];
    if hits.len() < MIN_ROWS || hits.len() != data.len() {
        return false;
    }
    let (Some((_, hits)), Some((_, rows))) = (hits.split_last(), data.split_last()) else {
        return false;
    };
    hits_decode_one_index(ir, hits, fault) && rows_are_signals(ir, rows, fault)
}

/// What the scan of one module found.
#[derive(Debug, Default)]
struct Plan {
    /// The reads that get the mark.
    mark: Vec<OpId>,
    /// The reads that have it.
    kept: u32,
}

fn plan_module(ir: &WordIr, m: WModuleId, fault: Option<MarkFault>) -> Plan {
    let mut plan = Plan::default();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) != OpKind::OnehotMux {
            continue;
        }
        if ir.is_array_read(op) {
            plan.kept += 1;
        } else if is_array_read(ir, op, fault) {
            plan.mark.push(op);
        }
    }
    plan
}

impl MarkArrayReads {
    /// The pass without a fault.
    #[must_use]
    pub fn new() -> MarkArrayReads {
        MarkArrayReads::default()
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "mark_array_reads",
        "Mark each onehot_mux that reads a table of signals by an index as the read of an array",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["marked", "kept"])
    .with_codes(&["SYN1728"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["onehot_mux"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for MarkArrayReads {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = MarkCounts::default();
        self.marked.clear();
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
            |_, m| Ok::<_, Diagnostic>(plan_module(ir, *m, fault)),
        )?;
        let mut out = subject.ir.clone();
        let mut counts = MarkCounts::default();
        let mut marked = Vec::new();
        for (m, plan) in modules.iter().zip(plans) {
            counts.kept += plan.kept;
            if fault == Some(MarkFault::DropMark) {
                continue;
            }
            let name = out.module_name(*m).to_owned();
            for op in plan.mark {
                out.set_array_read(op).map_err(|d| {
                    Diagnostic::new(SYN1728, format!("module {name}: {op}: {}", d.message))
                })?;
                counts.marked += 1;
                marked.push((name.clone(), op));
            }
        }
        subject.ir = out;
        self.counts = counts;
        self.marked = marked;
        for (k, v) in [("marked", counts.marked), ("kept", counts.kept)] {
            env.events
                .metric(None, &format!("synth.mark_array_reads.{k}"), f64::from(v));
        }
        Ok(())
    }
}
