//! Value numbering of the Word IR (common subexpression elimination): a Word IR pass.
//!
//! Two ops with the same kind, attributes, width, datapath region tag and operands make the
//! same value; the pass keeps the one with the lowest ID and makes the readers of the others
//! read it (hash-based value numbering, see [`sc_word::numbering`] for the key). It works inside
//! one module: equal values in two modules are two definitions, and the lowering inlines them
//! before the Bit IR hash sees them.
//!
//! - Marks. Two ops merge only with equal tags and an equal array flag, so no tag or flag is
//!   lost. An arithmetic op that merges is one op, and the lowering makes one record for it.
//!   `tree_cuts` counts the duplicate `add` ops that an `add` reads: after the merge the value
//!   has more than one reader and ends the addend trees of its readers.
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

use sc_api::diag::Diagnostic;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{Numbering, WModuleId, WordIr, number_module};

use crate::word::WordSubject;

/// What [`value_numbering`] did.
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
pub fn value_numbering(word: &WordIr) -> Result<(WordIr, NumberingCounts), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let plans: Vec<Numbering> = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| Ok(number_module(word, *m)),
    )?;
    let mut ir = word.clone();
    let mut counts = NumberingCounts::default();
    for plan in plans {
        counts.numbered += plan.numbered;
        counts.cyclic += plan.cyclic;
        counts.tree_cuts += plan.tree_cuts;
        if plan.merges.is_empty() {
            continue;
        }
        let map: BTreeMap<_, _> = plan.merges.iter().copied().collect();
        ir.replace_uses_map(&map).map_err(bad)?;
        ir.kill_ops(&plan.dead).map_err(bad)?;
        counts.merged += u32::try_from(plan.dead.len()).unwrap_or(u32::MAX);
    }
    Ok((ir, counts))
}

/// The pass of [`value_numbering`] for the runner.
#[derive(Debug, Default)]
pub struct ValueNumbering {
    /// What the last run did.
    pub counts: NumberingCounts,
}

impl ValueNumbering {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "value_numbering",
        "Make equal Word IR values one value (common subexpression elimination) inside each module",
        IrKind::Word,
    )
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth"])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_after(&["narrow"])
    .with_gate("synth.word.value_numbering")
    .hostable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ValueNumbering {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts) = value_numbering(&subject.ir)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
