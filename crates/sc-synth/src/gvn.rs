//! Value numbering of the Word IR (common subexpression elimination): a Word IR pass.
//!
//! Two ops with the same kind, attributes, width, datapath region tag and operands make the
//! same value; the pass keeps the one with the lowest ID and makes the readers of the others
//! read it (hash-based value numbering, see [`craft_word::numbering`] for the key). It works inside
//! one module: equal values in two modules are two definitions, and the lowering inlines them
//! before the Bit IR hash sees them.
//!
//! - Marks. Two ops merge only with equal tags and an equal array flag, so no tag or flag is
//!   lost. An arithmetic op that merges is one op, and the lowering makes one record for it.
//!   `tree_cuts` counts the duplicate `add` ops that an `add` reads: after the merge the value
//!   has more than one reader and ends the addend trees of its readers.
//! - Arrays and memories. The ops `array_create`, `array_get`, `array_inject` and `bitcast` are
//!   numbered like any other op, with the element width of an array result in the key, and a
//!   `read_port` is numbered by its memory and its address. A `write_port` is never merged: the
//!   ports of one memory apply in the order of their priority, so two ports with equal operands
//!   are two writes, and a `memory` is state. A `freeze` is one fixed value of its own and a
//!   `undef` one free value of its own, so neither merges.
//! - Free values. The ops that merge are equal functions of equal operands, so the merged value
//!   has the free value (a division by zero, a select that is not one-hot) that each of them
//!   had, now shared: a refinement of the module before.
//! - Cost and parallelism. Each module is numbered on its own, in parallel, costed by its op
//!   count (`try_map_costed`), from a read-only view; the plans are applied one module after
//!   the other in module order, which is serial and edit-sized (one `replace_uses_map` and one
//!   `kill_ops` per module that has a duplicate). Peak memory is the plans in flight plus the
//!   tables of one module per thread. The result does not depend on the thread count: the
//!   representative is the lowest ID and the plans are applied in module order.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    Anchor, NumberFault, Numbering, UndefRecord, UndefValue, WModuleId, WordIr, number_module_with,
};

use crate::word::WordSubject;

/// What [`gvn`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NumberingCounts {
    /// Ops with a key.
    pub numbered: u32,
    /// Ops merged into another and removed.
    pub merged: u32,
    /// Ops with a key that sit on a word cycle or read one, and got no number.
    pub cyclic: u32,
    /// Duplicate `add` ops that an `add` reads.
    pub tree_cuts: u32,
}

fn bad(d: Diagnostic) -> Diagnostic {
    d
}

/// Merges the equal values of every module of `word`. Returns the new Word IR and the counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of the pass can cause.
pub fn gvn(word: &WordIr) -> Result<(WordIr, NumberingCounts), Diagnostic> {
    gvn_with(word, None)
}

/// [`gvn`] with the fault of a test.
///
/// # Errors
/// As [`gvn`].
pub fn gvn_with(
    word: &WordIr,
    fault: Option<NumberFault>,
) -> Result<(WordIr, NumberingCounts), Diagnostic> {
    let (ir, counts, _) = gvn_records(word, fault)?;
    Ok((ir, counts))
}

/// [`gvn_with`] and the records of the merges of anchored ops. A merge of two ops that have
/// anchors keeps the smaller anchor on the survivor and writes `Alias(other -> smaller)` in
/// module order and then in the order of the merges (the dead value ascends), so the records
/// do not depend on the thread count. A merge where one op has no anchor gives the survivor the
/// other anchor and writes nothing. The records are rows of run 0; the caller numbers the run.
///
/// # Errors
/// As [`gvn`].
pub fn gvn_records(
    word: &WordIr,
    fault: Option<NumberFault>,
) -> Result<(WordIr, NumberingCounts, Vec<UndefRecord>), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let plans: Vec<Numbering> = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| Ok(number_module_with(word, *m, fault)),
    )?;
    let mut ir = word.clone();
    let mut counts = NumberingCounts::default();
    let mut records = Vec::new();
    for (m, plan) in modules.iter().zip(plans) {
        counts.numbered += plan.numbered;
        counts.cyclic += plan.cyclic;
        counts.tree_cuts += plan.tree_cuts;
        if plan.merges.is_empty() && plan.dead.is_empty() {
            continue;
        }
        // Anchors first: the dead ops are read before they are killed.
        let mut merges = plan.merges.clone();
        merges.sort_by_key(|(dead, _)| *dead);
        for (dead, rep) in &merges {
            let (gone, kept) = (ir.value_op(*dead), ir.value_op(*rep));
            let (a_gone, a_kept) = (ir.op_anchor(gone), ir.op_anchor(kept));
            let Some(a_gone) = a_gone else {
                continue;
            };
            let Some(a_kept) = a_kept else {
                ir.set_op_anchor(kept, Some(a_gone)).map_err(bad)?;
                continue;
            };
            if a_gone == a_kept {
                continue;
            }
            let (small, large): (Anchor, Anchor) = if a_gone < a_kept {
                (a_gone, a_kept)
            } else {
                (a_kept, a_gone)
            };
            ir.set_op_anchor(kept, Some(small)).map_err(bad)?;
            if fault != Some(NumberFault::DropAlias) {
                records.push(UndefRecord {
                    run: 0,
                    module: ir.module_name(*m).to_owned(),
                    anchor: large,
                    value: UndefValue::Alias(small),
                });
            }
        }
        let map: BTreeMap<_, _> = plan.merges.iter().copied().collect();
        ir.replace_uses_map(&map).map_err(bad)?;
        ir.kill_ops(&plan.dead).map_err(bad)?;
        counts.merged += u32::try_from(plan.dead.len()).unwrap_or(u32::MAX);
    }
    Ok((ir, counts, records))
}

/// The pass of [`gvn`] for the runner.
#[derive(Debug, Default)]
pub struct Gvn {
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<NumberFault>,
    /// What the last run did.
    pub counts: NumberingCounts,
    /// The records of the merges of anchored ops of the last run (run 0).
    pub records: Vec<UndefRecord>,
}

impl Gvn {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "gvn",
        "Make equal Word IR values one value (common subexpression elimination) inside each module",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["width_reduce"])
    .with_gate("synth.word.gvn")
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for Gvn {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts, records) = gvn_records(&subject.ir, self.fault)?;
        subject.ir = ir;
        self.counts = counts;
        self.records = records;
        Ok(())
    }
}
