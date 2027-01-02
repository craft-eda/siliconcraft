//! Narrowing of ops by known bits, value ranges and demanded bits: a Word IR pass.
//!
//! The analysis is [`craft_word::facts`] and the rules are [`craft_word::NarrowRule`]; the module page
//! lists them. This pass reads each module into a graph, narrows it and applies the plan.
//!
//! - Facts. Known bits and an unsigned interval of each value, and the bits that some reader
//!   demands. A fact holds for every choice of the free values, so an `undef`, a division by
//!   zero and a `onehot_mux` that may not be one-hot are unknown. Registers, ports and instance
//!   outputs are unknown.
//! - Off. With `facts` off only the dividends of guarded divisions are narrowed (the
//!   conditions around the result of a `divu` or `modu`, [`craft_word::guards`]).
//! - Marks. An op with a datapath region tag and the read of an array are never changed, and
//!   a narrowed op keeps its kind, so an arithmetic op stays one, of the smaller width.
//! - Order. A plan adds its ops at the end of the module, so each module that got an op is put
//!   in topological order again (the pass `canonicalize` does the same).
//! - Cost and parallelism. Each module is analysed and narrowed on its own, in parallel,
//!   costed by its op count (`try_map_costed`), from a read-only view. The plans are applied one
//!   module after the other in module order, which is serial and edit-sized. Inside a module
//!   the forward and backward visits are in topological order, which is inherently ordered.
//!   Peak memory is one graph and its facts per thread (threads times the largest module) plus
//!   the plans. The output is the same at any thread count: the visit order and the plans
//!   follow op order.
//!
//! `elaborate` runs the pass through the runner after the register controls, before it
//! freezes the Word IR.

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    Facts, FoldGraph, NarrowOpts, NarrowStats, ValueRank, WModuleId, WordIr,
    guards::dividend_widths,
};

use crate::canonicalize::{apply_plans, arith_ops};
use crate::word::WordSubject;

/// What [`narrow`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NarrowCounts {
    /// The rules and the work of the run, summed over the modules.
    pub stats: NarrowStats,
    /// Combinational nodes that were visited.
    pub visited: u32,
    /// Combinational nodes that were not: on a word cycle or reading one.
    pub cyclic: u32,
    /// Ops added.
    pub added: u32,
    /// Ops killed.
    pub killed: u32,
    /// Arithmetic ops before the pass.
    pub arith_before: u32,
    /// Arithmetic ops after the pass.
    pub arith_after: u32,
}

impl NarrowCounts {
    /// The arithmetic ops (`add`, `sub`, `mul`, `neg`, divisions, shifts and order compares)
    /// that the pass removed on balance: a value that is known is no op, and the stage `lower`
    /// makes one region for each adder.
    #[must_use]
    pub fn arith_removed(&self) -> u32 {
        self.arith_before.saturating_sub(self.arith_after)
    }
}

/// Narrows every module of `word`. `opts.facts` off narrows only guarded divisions. Returns
/// the new Word IR and the counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of a rule can cause.
pub fn narrow(word: &WordIr, opts: NarrowOpts) -> Result<(WordIr, NarrowCounts), Diagnostic> {
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let results = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| {
            let rows = word.ops_of(*m);
            let rank = ValueRank::of_results(word, &rows);
            let guard_k = dividend_widths(word, &rows, &rank);
            let mut g = FoldGraph::load(word, *m);
            let facts = opts
                .facts
                .then(|| Facts::compute(&g.dense(), opts.fact_mutant));
            let st = g.run_narrow(facts.as_ref(), &guard_k, opts);
            Ok((g.plan(), st, g.stats().clone()))
        },
    )?;
    let mut counts = NarrowCounts::default();
    let mut plans = Vec::with_capacity(results.len());
    for (plan, st, fold) in results {
        counts.stats.add(&st);
        counts.visited += fold.visited;
        counts.cyclic += fold.cyclic;
        plans.push(plan);
    }
    let (ir, added, killed) = apply_plans(word, &modules, &plans)?;
    counts.added = added;
    counts.killed = killed;
    counts.arith_before = arith_ops(word, &modules);
    counts.arith_after = arith_ops(&ir, &modules);
    Ok((ir, counts))
}

/// The pass of [`narrow`] for the runner.
#[derive(Debug)]
pub struct WidthReduce {
    /// Whether the facts are used; off, only guarded divisions are narrowed.
    pub facts: bool,
    /// The narrowing rule to break (tests only).
    pub mutant: Option<craft_word::NarrowRule>,
    /// The analysis rule to break (tests only).
    pub fact_mutant: Option<craft_word::FactRule>,
    /// What the last run did.
    pub counts: NarrowCounts,
}

impl Default for WidthReduce {
    fn default() -> Self {
        WidthReduce {
            facts: true,
            mutant: None,
            fact_mutant: None,
            counts: NarrowCounts::default(),
        }
    }
}

impl WidthReduce {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "width_reduce",
        "Narrow ops to the bits that their values and readers need",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["ff_extract"])
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for WidthReduce {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let opts = NarrowOpts {
            facts: self.facts,
            mutant: self.mutant,
            fact_mutant: self.fact_mutant,
        };
        let (ir, counts) = narrow(&subject.ir, opts)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
