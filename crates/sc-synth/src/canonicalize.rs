//! Canonicalization and constant folding of the Word IR: a Word IR pass.
//!
//! The rules and the graph that applies them are in [`sc_word::fold`] (the module page lists
//! them). This pass reads each module into a graph, folds it and applies the plan.
//!
//! - Marks. Rules never see through an op with a datapath region tag or through the read of an
//!   array, never change a tag and never kill one. A rule never turns one arithmetic op into two.
//!   `arith_removed` counts the arithmetic ops (`add`, `sub`, `mul`, `neg`, divisions, shifts
//!   and order compares) that the pass removed on balance, so a fold that drops an adder is
//!   visible.
//! - Free values. Every rule is an equality on the Word semantics except `dontcare_arm`, which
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

use sc_api::diag::Diagnostic;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{FoldGraph, FoldOpts, FoldPlan, FoldStats, OpKind, Pred, WModuleId, WordIr};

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

/// The arithmetic ops of the modules: the ones that `synth.lower` makes a region for.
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
    let plans = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| {
            let mut g = FoldGraph::load(word, *m);
            g.set_opts(opts);
            g.run();
            Ok((g.plan(), g.stats().clone()))
        },
    )?;
    let mut counts = CanonCounts {
        arith_before: arith_ops(word, &modules),
        ..CanonCounts::default()
    };
    let mut folds = Vec::with_capacity(plans.len());
    for (plan, stats) in plans {
        counts.stats.add(&stats);
        folds.push(plan);
    }
    let (ir, added, killed) = apply_plans(word, &modules, &folds)?;
    counts.added = added;
    counts.killed = killed;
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
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_after(&["gvn"])
    .with_gate("synth.word.canonicalize")
    .hostable()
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
