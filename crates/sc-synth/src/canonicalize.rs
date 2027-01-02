//! Canonicalization and constant folding of the Word IR: a Word IR pass.
//!
//! The rules and the graph that applies them are in [`craft_word::fold`] (the module page lists
//! them). This pass reads each module into a graph, folds it and applies the plan.
//!
//! - Marks. Rules never see through an op with a datapath region tag or through the read of an
//!   array, never change a tag and never kill one. A rule never turns one arithmetic op into two.
//!   `arith_removed` counts the arithmetic ops (`add`, `sub`, `mul`, `neg`, divisions, shifts
//!   and order compares) that the pass removed on balance, so a fold that drops an adder is
//!   visible.
//! - Arrays. An `array_get` at a constant index below the number of elements of an
//!   `array_create`, or of an `array_inject` chain with constant indices over one, is the element
//!   ([`craft_word::array_get_folds`]); a variable index, an index past the last element and every
//!   other array op stay. The arrays that no one reads any more are removed. The other rules see
//!   the array ops as opaque values, as they see the ports of a memory.
//! - Free values. Every rule is an equality on the Word semantics except `undef_arm`, which
//!   resolves a free value that only one select reads to the other arm: a refinement.
//! - Order. A plan adds its ops at the end of the module, so after the plans every op is put
//!   after the combinational ops it reads by [`WordIr::reorder_module`] (new IDs; the orders are found in parallel,
//!   one task per module that got an op, the rows of a module are rewritten in module order, the
//!   other modules are not touched).
//! - Cost and parallelism. Each module is folded on its own, in parallel, costed by its op
//!   count (`try_map_costed`), from a read-only view: the graph is a dense local copy. The plans
//!   are applied one module after the other in module order, which is serial and edit-sized (the
//!   new ops, one `replace_uses_map` and one `kill_ops` per module). Inside a module the visit
//!   is in topological order, which is inherently ordered. Peak memory is one graph per thread
//!   (threads times the largest module) plus the plans. The output is the same at any thread
//!   count: the visit order, the table and the plans follow op order.

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    FoldGraph, FoldOpts, FoldPlan, FoldStats, OpKind, Pred, WModuleId, WordIr, array_get_folds,
};

use crate::word::WordSubject;

/// What [`canonicalize`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CanonCounts {
    /// The rules and the work of the run, summed over the modules.
    pub stats: FoldStats,
    /// Ops added.
    pub added: u32,
    /// Ops killed.
    pub killed: u32,
    /// Arithmetic ops before and after, so `before - after` is what the pass removed.
    pub arith_before: u32,
    /// Arithmetic ops after the pass.
    pub arith_after: u32,
}

impl CanonCounts {
    /// The arithmetic ops removed on balance.
    #[must_use]
    pub fn arith_removed(&self) -> u32 {
        self.arith_before.saturating_sub(self.arith_after)
    }
}

/// The arithmetic ops of the modules: the ones that the stage `lower` makes a region for.
pub(crate) fn arith_ops(ir: &WordIr, modules: &[WModuleId]) -> u32 {
    let mut n = 0u32;
    for m in modules {
        for op in ir.ops_of(*m) {
            let arith = match ir.op_kind(op) {
                OpKind::Add
                | OpKind::Sub
                | OpKind::Mul
                | OpKind::Neg
                | OpKind::DivU
                | OpKind::DivS
                | OpKind::ModU
                | OpKind::ModS
                | OpKind::Shl
                | OpKind::ShrU
                | OpKind::ShrS => true,
                OpKind::Icmp => !matches!(ir.icmp_pred(op), Some(Pred::Eq | Pred::Ne)),
                _ => false,
            };
            n += u32::from(arith);
        }
    }
    n
}

/// Applies the plans of the modules, one module after the other in module order (serial and
/// edit-sized), and puts each module that got an op in topological order again. The orders are
/// found in parallel on the edited value; the rows are rewritten in module order. Other modules
/// are not touched. Returns the new Word IR with the ops added and killed.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of a rule can cause.
pub(crate) fn apply_plans(
    word: &WordIr,
    modules: &[WModuleId],
    plans: &[FoldPlan],
) -> Result<(WordIr, u32, u32), Diagnostic> {
    let mut ir = word.clone();
    let (mut added_ops, mut killed_ops) = (0u32, 0u32);
    let mut grown: Vec<WModuleId> = Vec::new();
    for (m, plan) in modules.iter().zip(plans) {
        if plan.is_empty() {
            continue;
        }
        added_ops += u32::try_from(plan.new_ops.len()).unwrap_or(u32::MAX);
        killed_ops += u32::try_from(plan.dead.len()).unwrap_or(u32::MAX);
        if !plan.new_ops.is_empty() {
            grown.push(*m);
        }
        plan.apply(&mut ir, *m)?;
    }
    let orders = try_map_costed(
        &grown,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| Ok(ir.topological_order(*m)),
    )?;
    for (m, order) in grown.iter().zip(&orders) {
        ir.reorder_module(*m, order)?;
    }
    Ok((ir, added_ops, killed_ops))
}

/// Folds the `array_get` ops of the modules ([`array_get_folds`]): the modules are read in
/// parallel, the edits are applied one module after the other (serial and edit-sized: one
/// `replace_uses_map` and one `kill_unread_among` per module that has a fold). Returns the new
/// Word IR and the modules that changed, or `None` when no module has a fold (nothing is copied
/// then).
fn fold_array_gets(
    word: &WordIr,
    modules: &[WModuleId],
    opts: FoldOpts,
) -> Result<Option<(WordIr, Vec<WModuleId>)>, Diagnostic> {
    let folds = try_map_costed(
        modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| Ok(array_get_folds(word, *m, opts.mutation)),
    )?;
    let mut out: Option<(WordIr, Vec<WModuleId>)> = None;
    for (m, f) in modules.iter().zip(folds) {
        if f.replace.is_empty() {
            continue;
        }
        let (ir, changed) = out.get_or_insert_with(|| (word.clone(), Vec::new()));
        ir.replace_uses_map(&f.replace)?;
        ir.kill_unread_among(*m, f.candidates)?;
        changed.push(*m);
    }
    Ok(out)
}

/// Folds and canonicalizes every module of `word`. Returns the new Word IR and the counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of a rule can cause.
pub fn canonicalize(word: &WordIr) -> Result<(WordIr, CanonCounts), Diagnostic> {
    canonicalize_with(word, FoldOpts::all())
}

/// [`canonicalize`] with the compare rules of `opts` (rules 6, 10, 11 and 12).
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of a rule can cause.
pub fn canonicalize_with(
    word: &WordIr,
    opts: FoldOpts,
) -> Result<(WordIr, CanonCounts), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let mut counts = CanonCounts {
        arith_before: arith_ops(word, &modules),
        ..CanonCounts::default()
    };
    // The folds of the graph make constants that decide more `array_get` ops (`zext` of a
    // constant index), and a fold of an `array_get` makes more for the graph: the two repeat
    // until the `array_get` fold finds nothing, so a second run changes nothing. Each round
    // removes at least one `array_get`, so the rounds end. The first round runs the graph on
    // every module; each later round runs the graph only on the modules that the `array_get`
    // fold changed in the round before, and the `array_get` fold only on the modules that the
    // graph changed, so the work of the later rounds follows the edits and not the design.
    let mut active = modules.clone();
    let mut folded = fold_array_gets(word, &modules, opts)?.map(|(ir, _)| ir);
    let ir = loop {
        let cur = folded.as_ref().unwrap_or(word);
        let plans = try_map_costed(
            &active,
            |m| cur.ops_of(*m).len() as u64,
            |_, m| {
                let mut g = FoldGraph::load(cur, *m);
                g.set_opts(opts);
                g.run();
                Ok((g.plan(), g.stats().clone()))
            },
        )?;
        let mut folds = Vec::with_capacity(plans.len());
        let mut graph_changed = Vec::new();
        for (m, (plan, stats)) in active.iter().zip(plans) {
            counts.stats.add(&stats);
            if !plan.is_empty() {
                graph_changed.push(*m);
            }
            folds.push(plan);
        }
        let (ir, added, killed) = apply_plans(cur, &active, &folds)?;
        counts.added += added;
        counts.killed += killed;
        match fold_array_gets(&ir, &graph_changed, opts)? {
            Some((next, changed)) => {
                active = changed;
                folded = Some(next);
            }
            None => break ir,
        }
    };
    counts.arith_after = arith_ops(&ir, &modules);
    Ok((ir, counts))
}

/// The pass of [`canonicalize`] for the runner.
#[derive(Debug)]
pub struct Canonicalize {
    /// The compare rules that are on.
    pub opts: FoldOpts,
    /// What the last run did.
    pub counts: CanonCounts,
}

impl Default for Canonicalize {
    fn default() -> Self {
        Canonicalize::with(FoldOpts::all())
    }
}

impl Canonicalize {
    /// The pass with the compare rules of `opts`.
    #[must_use]
    pub fn with(opts: FoldOpts) -> Canonicalize {
        Canonicalize {
            opts,
            counts: CanonCounts::default(),
        }
    }
}

impl Canonicalize {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "canonicalize",
        "Fold constants and put the ops of each Word IR module in canonical form",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["gvn"])
    .with_gate("synth.word.canonicalize")
    .with_options(&[("undef", "synth.word.canonicalize_undef")])
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for Canonicalize {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts) = canonicalize_with(&subject.ir, self.opts)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
