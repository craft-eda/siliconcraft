//! The internal check of the mapped netlist against the frozen Word IR.
//!
//! [`check_golden`] lowers the frozen copy of the Word IR (`word.golden`) with the lowering of
//! The stage `lower`, reads the netlist back as a Bit IR ([`crate::import()`]) and compares the two
//! with `sc_check::check_comb`, paired by `craft_bit::name_key`, registers as cut points. A
//! register that only one side has is `SYN0530`, except a register of the Word IR side that
//! nothing reads, which the stage `dce` may have removed: it is proved unobservable on the
//! lowered Word IR and left out of the comparison (`Checked::unread` counts them).
//!
//! This is a check of our own work, never the sign-off verdict: sign-off is the external
//! checker (`cargo xtask bench sec`). An output the solver does not decide is not proved and not
//! different: it is a warning and a count.

use std::collections::{BTreeMap, HashMap};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_db::{Design, LibSet};
use craft_kernel::Job;
use craft_word::WordIr;
use sc_check::{CheckOpts, HintCounts, LocalIndex, comb_cut};

use crate::codes::SYN1117;
use crate::lower::prove::{chain_unproved, prove_lowered};
use crate::seq_constprop::{HoldCheck, HoldInputs};

/// The options of the read-back of a mapped netlist: the simulation words and the escalation of
/// `check`, the conflict budget of `sat`, and a seed from the run seed of `env`.
#[must_use]
pub fn check_opts(
    env: &craft_kernel::Env,
    check: &sc_check::CheckKnobs,
    sat: &craft_sat::SatKnobs,
) -> CheckOpts {
    CheckOpts {
        sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
        budget: craft_sat::Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
        members: sc_check::MEMBER_TRIES,
        local: check.local_match,
        seed: env.rng(craft_kernel::TaskKey(0)).next_u64(),
    }
}

use crate::lower::{LowerOpts, Lowered, lower};
use crate::map::import::{Boundaries, Pass, compare_netlist};
use crate::map::units::UNIT_COST;
use crate::matchlib::MatchLib;
use crate::progress::CheckProgress;
use crate::timing::{LitNets, ModuleNets};

/// What the check covered.
#[derive(Clone, Debug, Default)]
pub struct Checked {
    /// The modules compared.
    pub modules: u32,
    /// The register bits paired.
    pub registers: u64,
    /// The outputs compared: ports, register pins, and the pins of cells and instances.
    pub outputs: u64,
    /// The register bits of the frozen Word IR that the netlist lacks and that nothing reads.
    pub unread: u64,
    /// The register bits of the netlist that the comparison read as enabled by a gate: their
    /// clock was a gated clock (a clock gate, or the latch and AND of one).
    pub gated_registers: u64,
    /// The check units the outputs were split into: one per module whose cones fit the
    /// target (`UNIT_COST`), more for a larger one. 0 under a work budget (each module is
    /// checked whole).
    pub units: u64,
    /// The gates of the cones of the largest check unit, both sides.
    pub largest_unit: u64,
    /// The gates that the split of groups of outputs above the target checks twice.
    pub duplicated: u64,
    /// The nodes of the Bit IR lowered from the Word IR.
    pub nodes: u32,
    /// The register bits that the netlist lacks and that were proved to hold their reset value
    /// (`SYN0536`), so the Word IR side was compared without them. They are also in `unread`
    /// once they are replaced, so `unread` counts them too.
    pub held: u64,
    /// The Houdini rounds of the proof of `held`.
    pub hold_rounds: u32,
    /// The outputs left open within the budgets (`CHK0002`, `SYN0543`): neither proved nor
    /// different.
    pub unproved: u64,
    /// The second checks of the units that were not run because the escalation allowance left
    /// could not pay one round of escalation: their open outputs stay open.
    pub second_skipped: u64,
    /// What became of the hints of the check units, summed (`golden_hints`).
    pub hints: HintCounts,
    /// The recorded relations of the register correspondence that the budgets and the
    /// escalation left open (`SYN1112`, `SYN1122`): assumed as the pass has them, so the check
    /// is no proof of them. Not outputs, and not in `unproved`.
    pub assumed: u64,
    /// The test ports held at their functional value on both sides, `module.port = value`
    /// (`SYN1310`): a port of the scan record that the Word IR has too.
    pub held_test_ports: Vec<String>,
    /// The counter trees of the golden side and how they were proved.
    pub trees: TreeCounts,
    /// The notes of the hold step (`SYN0536` per module and `SYN0913`), and the warnings of the
    /// open outputs.
    pub notes: Vec<Diagnostic>,
}

/// The counter trees of the golden side (`lower::prove`): each tree of plain addends is proved
/// equal to its Word IR sum when the golden side is made.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeCounts {
    /// The trees proved.
    pub proved: u64,
    /// The trees with a product, which the proof does not cover; they are lowered as the
    /// netlist has them.
    pub out_of_scope: u64,
    /// The trees that were not proved (`SYN0132`) and are chained adders on the golden side.
    pub chained: u64,
    /// The roots of `csa_merge` that the golden side does not merge: the roots that the proof
    /// against the snapshot or of the counter tree did not prove (`SYN1722`, `SYN0132`) and the
    /// plain roots wider than 127 bits.
    pub macc_excluded: u64,
    /// The `macc` roots proved against the snapshot by the walk.
    pub macc_proved_walk: u64,
    /// The products that `legalize_booth` rewrote on this side, each proved against the
    /// product (`booth_prove.rs`).
    pub booth_proved: u64,
    /// The products that the stage rewrote and this side leaves as products: not proved
    /// (`SYN1734`), or in a root whose counter tree was not proved.
    pub booth_excluded: u64,
    /// The plans of the record `tree_arrival` whose counters this side built for the `macc` of
    /// their sum (`lower::replay`), in the lowering it kept. Each tree is proved as every tree is
    /// (`proved`, or `out_of_scope` with its counters proved against its matrix for a sum with a
    /// product).
    pub plan_replayed: u64,
    /// The plans this side did not build (`SYN1735`): no `macc` of their module, width and
    /// addends, or a plan that does not fit its matrix. Their sums are Dadda trees.
    pub plan_refused: u64,
    /// The plans whose trees were built and not proved (`SYN1736`): their sums are chained, and
    /// counted in `chained` too.
    pub plan_unproved: u64,
}

/// The test hooks of the golden side: a fault of `legalize_booth` on this side only
/// (`booth_prove.rs`) and a fault of the record `tree_arrival` as this side reads it
/// (`lower::replay`). Both `None` in every flow.
#[doc(hidden)]
#[derive(Copy, Clone, Debug, Default)]
pub struct GoldenHooks {
    /// The fault of `legalize_booth`.
    pub booth: Option<crate::legalize_booth::BoothFault>,
    /// The fault of the record.
    pub record: Option<crate::tree_record::TreeRecordFault>,
}

/// The options, the unit cost, the hold inputs and the test hook of [`check_golden_hooked`].
type HoldArgs<'a> = (
    &'a CheckOpts,
    u64,
    Option<&'a HoldInputs>,
    &'a [(String, String, bool)],
);

impl PartialEq for Checked {
    /// The counts and the notes (by code and message) are equal.
    fn eq(&self, o: &Checked) -> bool {
        let notes = |c: &Checked| -> Vec<(String, String)> {
            c.notes
                .iter()
                .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                .collect()
        };
        (
            self.modules,
            self.registers,
            self.outputs,
            self.unread,
            self.gated_registers,
        ) == (
            o.modules,
            o.registers,
            o.outputs,
            o.unread,
            o.gated_registers,
        ) && (self.units, self.largest_unit, self.duplicated, self.nodes)
            == (o.units, o.largest_unit, o.duplicated, o.nodes)
            && (self.held, self.hold_rounds, self.unproved, self.assumed)
                == (o.held, o.hold_rounds, o.unproved, o.assumed)
            && self.second_skipped == o.second_skipped
            && self.hints == o.hints
            && self.held_test_ports == o.held_test_ports
            && notes(self) == notes(o)
    }
}

impl Eq for Checked {}

/// Checks the netlist of `design` against `golden`, the frozen Word IR.
///
/// # Errors
/// The errors of [`lower`] for the Word IR; `SYN0518` when the design has no top; the errors of
/// [`crate::import()`]; `SYN0526` to `SYN0528`; `SYN0530` for a register without a partner;
/// `CHK0001` (the pass is `synth.check`, with the module, the output and a counterexample) for
/// an output that differs. An output that is not decided is a `CHK0002` warning in the notes
/// of the result, with `SYN0543`, and counted in `unproved`.
pub fn check_golden(
    golden: &WordIr,
    design: &Design,
    libs: &LibSet,
    lib: &MatchLib,
    lower_opts: &LowerOpts,
    opts: &CheckOpts,
    job: &Job,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_with(
        golden,
        design,
        (libs, lib),
        lower_opts,
        None,
        opts,
        job,
        &|_, _| {},
    )
}

/// [`check_golden`] that calls `progress(modules compared, modules)` before the first module
/// and after each one as it finishes (the modules are checked in parallel, the calls are
/// serialised, so the count only goes up). The result does not depend on `progress`.
///
/// With `subject`, the Bit IR that the stage `map` covered and its literal table
/// (`StoredLitNets`), the check gets hints: each node of the lowered Word IR that matches a
/// node of the subject by structure ([`golden_hints`]) is asked first against the netlist
/// literal of the net the mapper wrote for that node. The hints only order the questions, every
/// merge is proved, so a stale or wrong table costs time and never makes an output equal.
///
/// # Errors
/// The errors of [`check_golden`].
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden plus the progress callback"
)]
pub fn check_golden_with(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    opts: &CheckOpts,
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_units(
        golden,
        design,
        (libs, lib),
        lower_opts,
        subject,
        (opts, UNIT_COST),
        job,
        progress,
    )
}

/// [`check_golden_with`] with the target of a check unit, in gates of the cones of both sides
/// (`map::units`): the outputs of a module whose cones are above it are split into units that
/// are proved on their own, in parallel. The default is [`UNIT_COST`].
///
/// # Errors
/// The errors of [`check_golden_with`].
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden_with plus the unit target"
)]
pub fn check_golden_units(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    (opts, unit_cost): (&CheckOpts, u64),
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_held(
        golden,
        design,
        (libs, lib),
        lower_opts,
        subject,
        (opts, unit_cost, None),
        job,
        progress,
    )
}

/// [`check_golden_units`] with the reset ports and the clock of the run (`equiv.resets`,
/// `equiv.clock`): a register that the netlist lacks and that holds its
/// reset value is proved to (the shared prover of `synth.seq_constprop`, see
/// [`crate::seq_constprop::check`]) and replaced by its constant on the Word IR side, so the two are
/// compared without it. A register that is not proved stays `SYN0530`. Without `hold`, or with
/// no reset port in it, it is [`check_golden_units`].
///
/// # Errors
/// The errors of [`check_golden_units`]; `SYN0912` for a claim the prover refutes, `SYN0915`,
/// and the errors of the checked propagation.
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden_units plus the hold step"
)]
pub fn check_golden_held(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    (opts, unit_cost, hold): (&CheckOpts, u64, Option<&HoldInputs>),
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_hooked(
        golden,
        design,
        (libs, lib),
        lower_opts,
        subject,
        (opts, unit_cost, hold, &[]),
        job,
        progress,
    )
}

/// [`check_golden_held`] with the test hook of the hold step (`HoldCheck::extra`).
///
/// # Errors
/// The errors of [`check_golden_held`].
#[doc(hidden)]
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden_held plus the test hook"
)]
pub fn check_golden_hooked(
    golden: &WordIr,
    design: &Design,
    libs: (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    args: HoldArgs<'_>,
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_mode(
        golden,
        design,
        libs,
        lower_opts,
        subject,
        (args, GoldMode::Held),
        job,
        progress,
    )
}

/// [`check_golden_held`] for the flat copy: the lowered Word IR side is inlined by
/// [`crate::inline::build_flat`], the function of the stage `lower`, after the propagation of the
/// constants and its check, so the netlist (one module) is compared with one module of the same
/// copy. The registers pair by flat name.
///
/// # Errors
/// The errors of [`check_golden_held`]; `SYN1002` to `SYN1009` for what the copy refuses.
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden_held plus the inline switch"
)]
pub fn check_golden_inlined(
    golden: &WordIr,
    design: &Design,
    libs: (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    (opts, unit_cost, hold): (&CheckOpts, u64, Option<&HoldInputs>),
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_mode(
        golden,
        design,
        libs,
        lower_opts,
        subject,
        ((opts, unit_cost, hold, &[]), GoldMode::Flat),
        job,
        progress,
    )
}

/// How the golden side treats the hierarchy.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GoldMode {
    /// The modules as lowered, the kept ones apart.
    Held,
    /// Every instance copied into the top, the blocks kept as modules.
    Flat,
}

/// The golden side as `synth.check` compares it before the hold step: the frozen Word IR
/// lowered, the constants of the instances propagated (checked as in the stage `lower` when `check`
/// is given), and every instance copied into one module, with the
/// instance paths of the occurrences of each module.
#[derive(Debug)]
pub struct GoldenBit {
    /// The Bit IR.
    pub bit: BitIr,
    /// The modules that the lowering takes as tops.
    pub tops: Vec<BModuleId>,
    /// The keep boundaries that stay (none after the inline).
    pub kept: Vec<BModuleId>,
    /// Where the registers of each module are: the occurrences in the flat body
    /// (`GoldMode::Flat`), or the occurrences that the copy of the top put in the parent of a
    /// block; none for `GoldMode::Held`.
    pub occurrences: Option<crate::scorr::check::Placement>,
    /// The counter trees of the lowering and their proofs.
    pub trees: TreeCounts,
    /// The notes of the proofs (`SYN0132`), in the order of the lowering.
    pub notes: Vec<Diagnostic>,
    /// The proofs of the checks of the golden passes that the budget did not decide (`SYN1719`,
    /// `SYN1720`). The netlist side is built by the same code, so each leaves the verdict open.
    pub open: u64,
    /// The port bits that a constraint names, as modules of `bit` (the golden Bit IR as the
    /// propagation saw it, before the copy of the instances; the copy rewrites bodies and
    /// retires modules but never renumbers one, so the IDs are those of `bit`). A module that
    /// the copy dissolved has no instance left and its entries are never read.
    pub pins: crate::specialise::PinKeep,
}

/// Merges the trees of `snapshot` with `csa_merge`, proves each root against it, and lowers the
/// result; with `opts.tree_proof` every counter tree of plain terms is proved against its `macc`
/// (`lower::prove`). The snapshot is the truth: a root that `prove_macc` does not prove, or
/// whose counter tree is not proved (budget, a shape the spec does not read), is put in the
/// exclusion set of the pass, which runs again from the snapshot (the root is the ops it was,
/// lowered as chained adders), and the loop ends when every root left is proved or has a
/// product, which the counter tree proof does not cover and which is lowered as the netlist has
/// it either way. A plain root wider than 127 bits is never merged here. The proof never
/// refutes: a root that is not proved is not merged, and a wrong tree of the netlist is found by
/// the comparison of the netlist with this side. With no `tree_proof` in `opts` the proof is
/// forced with the default budgets, so a tree is never used on the golden side without it.
///
/// After the merge, `legalize_booth` runs as the stage `lower` recorded it (`Tops::booth`), each
/// product it rewrites proved against the product (`booth_prove.rs`); a product that is not
/// proved, or that sits in a root whose counter tree is not proved, stays a product and is lowered
/// as its AND rows.
///
/// With `opts.tree_plans` (the plans of the record `tree_arrival`), a `macc` whose sum has a
/// plan that fits its matrix is summed by the counters of the plan (`lower::replay`) and proved
/// like every tree; a plan that no sum takes or that does not fit is noted (`SYN1735`) and its
/// sum is the Dadda tree, and a tree of a plan that is not proved (`SYN1736`) is chained like any
/// tree that is not proved.
///
/// A second round (the pass and the lowering again) runs only after a miss, once per round of
/// misses. The roots of one round are proved in parallel (`craft_kernel::map_range`, in root order),
/// as are the counter trees, so the verdicts and the diagnostics are the same at any thread
/// count. Memory: the merged copy of the Word IR (shared columns), the logs of all trees of one
/// lowering and, per thread, one solver over the final adder of one tree.
fn lower_proved(
    snapshot: &WordIr,
    (libs, lib): (&LibSet, &MatchLib),
    opts: &LowerOpts,
    booth: (
        &crate::tops::BoothRecord,
        Option<crate::legalize_booth::BoothFault>,
    ),
    job: &Job,
) -> Result<(Lowered, TreeCounts, Vec<Diagnostic>), Vec<Diagnostic>> {
    let budget = opts.tree_proof.unwrap_or_default();
    let mut opts = opts.clone();
    opts.tree_proof = Some(budget);
    let mut notes = Vec::new();
    let mut exclude: std::collections::BTreeSet<craft_word::OpId> =
        std::collections::BTreeSet::new();
    let mut chained: std::collections::BTreeSet<craft_word::OpId> =
        std::collections::BTreeSet::new();
    // The products of `legalize_booth` this side leaves alone: those in a root whose counter
    // tree was not proved (the products the proof does not prove are found again each round).
    let mut booth_out: std::collections::BTreeSet<(craft_word::OpId, u32)> =
        std::collections::BTreeSet::new();
    // The plans whose trees were built and not proved, in any round.
    let mut plans_unproved: std::collections::BTreeSet<craft_core::id::DpRegionId> =
        std::collections::BTreeSet::new();
    loop {
        let cfg = crate::csa_merge::CsaCfg {
            exclude: exclude.clone(),
            fault: opts.csa_fault,
            off: !opts.csa_trees,
            exact: opts.csa_exact,
        };
        let (merged, ev) = crate::csa_merge::csa_merge(snapshot, &cfg).map_err(|d| vec![d])?;
        let macc = crate::lower::prove::prove_macc(snapshot, &merged, &ev.roots);
        job.check().map_err(|d| vec![d])?;
        if !macc.unproved.is_empty() {
            for (root, why) in macc.unproved {
                notes.push(Diagnostic::new(
                    crate::codes::SYN1722,
                    format!(
                        "the sum {root} in module {}: {why}",
                        snapshot.module_name(snapshot.op_module(root))
                    ),
                ));
                exclude.insert(root);
            }
            continue;
        }
        // Only a merge whose roots are all proved is kept, so only it is held to its list.
        crate::csa_merge::check_edits(snapshot, &merged, &ev.roots, &macc.reached)
            .map_err(|d| vec![d])?;
        // The Booth rows of the products the stage rewrote, each proved against its product.
        let booth_side = crate::booth_prove::golden_booth(&merged, booth.0, &booth_out, booth.1)
            .map_err(|d| vec![d])?;
        let (word, booth_ev) = match &booth_side.rewritten {
            Some((ir, ev)) => (ir, Some(ev)),
            None => (&merged, None),
        };
        let lowered = lower(word, libs, lib, &opts)?;
        let mut done = prove_lowered(word, &lowered, budget, job);
        job.check().map_err(|d| vec![d])?;
        if done.unproved.is_empty() {
            notes.extend(booth_side.notes);
            let refused = plan_notes(opts.tree_plans.as_deref(), &lowered, &plans_unproved);
            let plan_refused = refused.len() as u64;
            notes.extend(refused);
            let counts = TreeCounts {
                proved: done.proved,
                out_of_scope: done.out_of_scope,
                chained: chained.len() as u64,
                macc_excluded: exclude.len() as u64 + ev.wide,
                macc_proved_walk: macc.walked,
                booth_proved: booth_side.proved,
                booth_excluded: booth_side.excluded + booth_out.len() as u64,
                plan_replayed: lowered.replay.replayed.len() as u64,
                plan_refused,
                plan_unproved: plans_unproved.len() as u64,
            };
            return Ok((lowered, counts, notes));
        }
        plans_unproved.extend(done.unproved_plans.iter().copied());
        // The roots are ops of the Word IR the Booth rows were made in; the exclusion sets
        // name the ops of the merged Word IR. A root with Booth rows keeps its products next.
        if let Some(bev) = booth_ev {
            for (r, _) in &mut done.unproved {
                let before = crate::booth_prove::op_before(&merged, word, bev, *r);
                booth_out.extend(
                    bev.products
                        .iter()
                        .filter(|p| p.op == before)
                        .map(|p| (p.op, p.term)),
                );
                *r = before;
            }
        }
        chained.extend(done.unproved.iter().map(|(r, _)| *r));
        chain_unproved(&mut exclude, done.unproved, &mut notes).map_err(|d| vec![d])?;
    }
}

/// The notes of the plans of `table` that the lowering `lowered` did not build (`SYN1735`), in
/// region order: those refused before the lowering, those a sum took and that do not fit its
/// matrix, and those no sum took, except the plans whose trees were built in an earlier round and
/// not proved (`unproved`, noted by `SYN1736`: their roots are chained now, so no sum takes them).
fn plan_notes(
    table: Option<&crate::lower::replay::PlanTable>,
    lowered: &Lowered,
    unproved: &std::collections::BTreeSet<craft_core::id::DpRegionId>,
) -> Vec<Diagnostic> {
    let Some(table) = table else {
        return Vec::new();
    };
    let mut out: Vec<(craft_core::id::DpRegionId, String)> = table.refused.clone();
    out.extend(lowered.replay.refused.iter().cloned());
    out.extend(
        lowered
            .replay
            .unmatched
            .iter()
            .filter(|(r, _)| !unproved.contains(r))
            .map(|(r, n)| {
                (
                    *r,
                    format!("{n}: no `macc` of the golden side has the module, width and addends of the region"),
                )
            }),
    );
    out.sort();
    out.into_iter()
        .map(|(r, why)| {
            Diagnostic::new(
                crate::codes::SYN1735,
                format!(
                    "the plan of the counter tree of region {} is not built on the golden side, whose sum is the Dadda tree: {why}",
                    r.raw()
                ),
            )
        })
        .collect()
}

/// The frozen Word IR with the mechanical forms of the memories, arrays and computed extracts
/// taken apart and the records of the refinements of the free values applied (the frozen copy
/// itself when it holds none of them), lowered; the trees with their proofs, the notes, and the
/// number of proofs of the golden passes that the budget of `check` did not decide.
fn lower_golden(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    check: Option<&CheckOpts>,
    hooks: GoldenHooks,
    job: &Job,
) -> Result<(Lowered, TreeCounts, Vec<Diagnostic>, u64), Vec<Diagnostic>> {
    let faults = crate::golden_word::GoldenFaults {
        // The budget of the check is the budget of the proofs of the golden passes.
        conflicts: check.and_then(|c| c.budget.conflicts),
        ..crate::golden_word::GoldenFaults::default()
    };
    let expanded = crate::golden_word::golden_word_with(golden, design, job, faults)?;
    let mut opts = lower_opts.clone();
    // The plans of the counter trees that the pass `tree_arrival` rebuilt: the golden side builds
    // the tree of each plan that fits, so the two sides share its points, and proves it.
    let plans = crate::lower::replay::PlanTable::of(design, hooks.record);
    opts.tree_plans = (!plans.is_empty()).then(|| std::sync::Arc::new(plans));
    // The snapshot of the Word IR right before `csa_merge`: the truth of the merge.
    let thawed = expanded.is_none().then(|| golden.thawed());
    let word = expanded
        .as_ref()
        .map_or_else(|| thawed.as_ref().unwrap_or(golden), |g| &g.ir);
    // What the stage `lower` did with `legalize_booth`: the golden side runs the same rewrite,
    // never the knobs of the check. No record: the pass did not run.
    let booth = design
        .ext::<crate::tops::Tops>(&crate::tops::TOPS)
        .and_then(crate::tops::Tops::booth)
        .unwrap_or(crate::tops::BoothRecord::NOT_RUN);
    let (lowered, trees, mut notes) =
        lower_proved(word, (libs, lib), &opts, (&booth, hooks.booth), job)?;
    let open = expanded.as_ref().map_or(0, |g| g.open);
    if let Some(g) = &expanded {
        notes.extend(g.notes.iter().cloned());
    }
    Ok((lowered, trees, notes, open))
}

/// What the propagation on the golden side used: the tops, the boundaries, the port bits that a
/// constraint names.
struct GoldenFacts {
    tops: Vec<craft_bit::BModuleId>,
    kept: Vec<craft_bit::BModuleId>,
    pins: crate::specialise::PinKeep,
}

/// The propagation of the constants across the ports on the lowered golden side, as the stage
/// `lower` makes it, with its check. Gives the tops and the keep boundaries it used.
fn propagate_golden(
    bit: &mut BitIr,
    golden: &WordIr,
    design: &Design,
    job: &Job,
    check: Option<&CheckOpts>,
) -> Result<GoldenFacts, Vec<Diagnostic>> {
    let record = design.ext::<crate::tops::Tops>(&crate::tops::TOPS);
    let tops = crate::specialise::tops_in(bit, golden, record);
    let kept = crate::tops::applied_in(bit, golden, record);
    let before = check.map(|_| bit.clone());
    // The port bits that carry a boundary pin take no fact: the record of the stage `lower` says
    // which, and the golden side never derives them again from the constraints.
    let pins = crate::tops::pins_in(bit, golden, record);
    let tied = crate::specialise::propagate_port_constants_keeping(
        bit,
        crate::specialise::Fixed::new(&tops, &kept),
        &[],
        &pins,
    )
    .map_err(|d| vec![d])?;
    // The premises are read again from the result whatever the caller asks of the comparison.
    tied.verify_premises(bit, crate::specialise::Fixed::new(&tops, &kept))
        .map_err(|d| vec![d])?;
    if let (Some(opts), Some(before)) = (check, before) {
        crate::specialise::check_propagation(
            &tied.reference(&before).map_err(|d| vec![d])?,
            bit,
            &tied,
            opts,
            job,
        )?;
    }
    Ok(GoldenFacts { tops, kept, pins })
}

/// The body of `check_golden_mode` that makes the golden side. The register correspondence
/// asks the base of its relations on exactly this circuit, in the pass and in the check.
///
/// # Errors
/// The errors of [`lower`], of the propagation and its check, and of the inline.
pub fn golden_bit(
    golden: &WordIr,
    design: &Design,
    libs: (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    mode: GoldMode,
    job: &Job,
    check: Option<&CheckOpts>,
) -> Result<GoldenBit, Vec<Diagnostic>> {
    golden_bit_with(
        golden,
        design,
        libs,
        lower_opts,
        (mode, GoldenHooks::default()),
        job,
        check,
    )
}

/// As [`golden_bit`], with the test hooks of the golden side (`GoldenHooks`): a fault of
/// `legalize_booth` on this side only (a product rewritten wrongly is not proved and stays a
/// product) and a fault of the record `tree_arrival` (a plan that does not fit is not built, a
/// tree that is not proved is chained).
///
/// # Errors
/// As [`golden_bit`].
pub fn golden_bit_with(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    (mode, hooks): (GoldMode, GoldenHooks),
    job: &Job,
    check: Option<&CheckOpts>,
) -> Result<GoldenBit, Vec<Diagnostic>> {
    // Spans named `phase` are read by the phase recorder (`phases.json`), so the cost of each
    // part of the check is measured; they cost nothing without a subscriber.
    let lower_span = tracing::info_span!("phase", name = "golden_lower").entered();
    let (mut lowered, trees, notes, open) =
        lower_golden(golden, design, (libs, lib), lower_opts, check, hooks, job)?;
    // The stage `lower` propagates the constants of the instances into the modules, so the netlist
    // is compared with the propagated modules, as the Bit IR of the stage `map` is. The pass is
    // checked here as it is in the stage `lower`, so its folding rules are not trusted: the facts
    // are read again from the result, and every changed module is compared with the lowered
    // module with only those constants substituted.
    drop(lower_span);
    let propagate_span = tracing::info_span!("phase", name = "golden_propagate").entered();
    let GoldenFacts { tops, kept, pins } =
        propagate_golden(&mut lowered.bit, golden, design, job, check)?;
    drop(propagate_span);
    let inline_span = tracing::info_span!("phase", name = "golden_inline").entered();
    let mut occurrences: Option<crate::scorr::check::Placement> = None;
    // The flat policy with blocks below the top copies the top only and keeps the blocks.
    let flat_blocks = mode == GoldMode::Flat && !kept.is_empty() && {
        let top = crate::inline::single_top(&tops).map_err(|d| vec![d])?;
        crate::inline::reaches_boundary(&lowered.bit, top, &kept)
    };
    let (tops, kept) = if flat_blocks {
        // The same partial copy as the stage `lower`: the instances of the boundaries stay.
        let top = crate::inline::single_top(&tops).map_err(|d| vec![d])?;
        // The occurrences each plan puts into its parent, by the rule that names the copy.
        let mut copies = crate::scorr::check::Copies::new();
        let source = &lowered.bit;
        let regions = |plan: &craft_bit::flat::FlatPlan<'_>| {
            crate::scorr::check::add_copies(plan, source, &mut copies);
            Ok((None, 0))
        };
        let (bit, _) = crate::inline::copy_shared(source, top, &kept, Some(libs), &[], regions)
            .map_err(|d| vec![d])?;
        lowered.bit = bit;
        occurrences = Some(crate::scorr::check::Placement::Shared(copies));
        (tops, kept)
    } else if mode == GoldMode::Flat {
        let top = crate::inline::single_top(&tops).map_err(|d| vec![d])?;
        let plan =
            crate::inline::plan_flat(&lowered.bit, top, &[], Some(libs)).map_err(|d| vec![d])?;
        let one = crate::inline::build_flat(&plan, None).map_err(|d| vec![d])?;
        // The paths of the occurrences, by the rule that built the flat names (`plan.path`).
        occurrences = Some(crate::scorr::check::Placement::Flat(
            crate::scorr::check::occurrences_of(&plan, &lowered.bit),
        ));
        drop(plan);
        lowered.bit = one;
        let tops = crate::specialise::tops_in(
            &lowered.bit,
            golden,
            design.ext::<crate::tops::Tops>(&crate::tops::TOPS),
        );
        (tops, Vec::new())
    } else {
        (tops, kept)
    };
    drop(inline_span);
    Ok(GoldenBit {
        bit: lowered.bit,
        tops,
        kept,
        occurrences,
        trees,
        notes,
        open,
        pins,
    })
}

/// The lowered Bit IR of the check, named for the code below.
struct LoweredBit {
    bit: BitIr,
}

#[allow(
    clippy::too_many_arguments,
    reason = "check_golden_held plus the inline switch"
)]
#[allow(clippy::too_many_lines, reason = "the steps of one check in order")]
fn check_golden_mode(
    golden: &WordIr,
    design: &Design,
    (libs, lib): (&LibSet, &MatchLib),
    lower_opts: &LowerOpts,
    subject: Option<(&BitIr, &LitNets)>,
    ((opts, unit_cost, hold, extra), mode): (HoldArgs<'_>, GoldMode),
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<Checked, Vec<Diagnostic>> {
    if mode == GoldMode::Flat {
        let live = (0..design.modules.len())
            .filter(|&m| *design.modules.alive.get(m))
            .count();
        // The blocks that the stage `lower` kept are modules of the netlist too.
        let blocks = design
            .ext::<crate::tops::Tops>(&crate::tops::TOPS)
            .is_some_and(|t| !t.applied().is_empty());
        if live > 1 && !blocks {
            return Err(vec![Diagnostic::new(
                SYN1117,
                format!(
                    "synth.check: the design has no block and the check compares one module, but the \
                     netlist has {live} modules: lower the design before the check"
                ),
            )]);
        }
    }
    let GoldenBit {
        bit,
        tops,
        kept,
        occurrences,
        trees,
        notes: tree_notes,
        open: golden_open,
        pins,
    } = golden_bit(
        golden,
        design,
        (libs, lib),
        lower_opts,
        // The records are claims that the comparison tests; the fill of `lower` is the same on
        // both sides for what no pass refined.
        mode,
        job,
        Some(opts),
    )?;
    let lowered = LoweredBit { bit };
    // The blocks and the modules with a named port bit: the walk of unread nodes does not
    // cross them.
    let sealed = crate::tops::sealed_in(
        &lowered.bit,
        golden,
        design.ext::<crate::tops::Tops>(&crate::tops::TOPS),
    );
    let hints_span = tracing::info_span!("phase", name = "golden_hints").entered();
    let hints = subject.map(|(s, t)| golden_hints(&lowered.bit, s, t));
    drop(hints_span);
    let compare_span = tracing::info_span!("phase", name = "compare").entered();
    let hold_check = hold.map(|inputs| HoldCheck {
        inputs,
        tops: &tops,
        extra,
        occurrences: occurrences.as_ref(),
        pins: &pins,
    });
    let c = compare_netlist(
        &lowered.bit,
        design,
        (
            opts,
            hints.as_ref(),
            Boundaries {
                applied: &kept,
                sealed: &sealed,
            },
            hold_check.as_ref(),
        ),
        unit_cost,
        job,
        Pass::Check,
        progress,
    )?;
    drop(compare_span);
    Ok(Checked {
        modules: c.modules,
        registers: c.registers,
        outputs: c.outputs,
        unread: c.unread,
        gated_registers: c.gated_registers,
        units: c.units,
        largest_unit: c.largest_unit,
        duplicated: c.duplicated,
        nodes: lowered.bit.node_count(),
        held: c.held,
        hold_rounds: c.hold_rounds,
        // A proof of a golden reference form that the budget did not decide leaves the verdict
        // open: the netlist side is built by the same code, so it is counted with the outputs
        // that are not proved.
        unproved: c.unproved + golden_open,
        second_skipped: c.second_skipped,
        hints: c.hints,
        assumed: c.assumed,
        held_test_ports: c.held_ports,
        trees,
        notes: tree_notes.into_iter().chain(c.notes).collect(),
    })
}

/// The literal table of `subject` (the Bit IR that the stage `map` covered) moved onto
/// `lowered` (the Bit IR lowered again from the frozen Word IR): a node of `lowered` takes the
/// nets of the node of `subject` that it matches by structure.
///
/// Modules pair by name. The cut inputs (ports, register outputs, cell and instance outputs)
/// match by `craft_bit::name_key`; then a gate matches the gate of `subject` of the same kind on
/// the matched fanins (structural hashing; an XOR up to the complements of its fanins). Logic
/// that the stage `logic_opt` replaced has no match and no entry. The table is a guess: a node of
/// `lowered` with another function than its match would only make a wrong hint.
#[must_use]
pub fn golden_hints(lowered: &BitIr, subject: &BitIr, table: &LitNets) -> LitNets {
    let by_name: BTreeMap<&str, BModuleId> = subject
        .modules()
        .into_iter()
        .map(|m| (subject.module_name(m), m))
        .collect();
    let mut modules = Vec::new();
    for m in lowered.modules() {
        let Some(&sm) = by_name.get(lowered.module_name(m)) else {
            continue;
        };
        let Some(entry) = table.module(sm) else {
            continue;
        };
        let (ix_s, matched) = match_module((lowered, m), (subject, sm));
        // The node of `lowered` of each matched node of `subject`, the first in ID order.
        let mut back: Vec<Option<Lit>> = vec![None; ix_s.len()];
        for (l, s) in matched {
            if let Some(k) = ix_s.get(s.node()) {
                back[k].get_or_insert(Lit::new(l, s.is_compl()));
            }
        }
        let mut nets: Vec<_> = entry
            .nets
            .iter()
            .filter_map(|&(s, net)| {
                let l = back[ix_s.get(s.node())?]?;
                Some((if s.is_compl() { l.not() } else { l }, net))
            })
            .collect();
        nets.sort_by_key(|e| e.0.raw());
        nets.dedup_by_key(|e| e.0.raw());
        modules.push(ModuleNets {
            bit: m,
            module: entry.module,
            nets,
            gates: Vec::new(),
        });
    }
    modules.sort_by_key(|e| e.bit.raw());
    LitNets { modules }
}

/// The key of a gate for structural hashing: the kind and the fanins in order, an XOR with
/// its fanins uncomplemented, and the complement the key takes off.
fn gate_key(kind: NodeKind, a: Lit, b: Lit) -> ((bool, u32, u32), bool) {
    if kind == NodeKind::Xor {
        let flip = a.is_compl() != b.is_compl();
        let (x, y) = (
            Lit::new(a.node(), false).raw(),
            Lit::new(b.node(), false).raw(),
        );
        ((true, x.min(y), x.max(y)), flip)
    } else {
        ((false, a.raw().min(b.raw()), a.raw().max(b.raw())), false)
    }
}

/// What [`match_module`] knows of a node of `lowered`: not seen yet, its match, or no match.
#[derive(Clone, Copy)]
enum State {
    New,
    Match(Lit),
    Unmatched,
}

/// The index of module `sm` of `subject`, and the nodes of module `m` of `lowered` that match
/// a literal of `subject`, in ID order.
#[allow(
    clippy::many_single_char_names,
    reason = "nodes and literals read best as n, u, a, b, s"
)]
fn match_module(
    (lowered, m): (&BitIr, BModuleId),
    (subject, sm): (&BitIr, BModuleId),
) -> (LocalIndex, Vec<(NodeId, Lit)>) {
    let is_gate = |ir: &BitIr, n: NodeId| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
    let ix = LocalIndex::new(lowered, m);
    let ix_s = LocalIndex::new(subject, sm);
    let mut state = vec![State::New; ix.len()];
    let at = |n: NodeId| ix.get(n);
    if let Some(k) = at(NodeId::new(0)) {
        state[k] = State::Match(Lit::FALSE);
    }
    // The cut inputs by name.
    let (kl, ks) = (
        craft_bit::name_key(lowered, m),
        craft_bit::name_key(subject, sm),
    );
    let inputs: HashMap<String, Lit> = comb_cut(subject, sm)
        .inputs
        .iter()
        .filter_map(|(p, l)| Some((ks(p)?, *l)))
        .collect();
    for (p, l) in comb_cut(lowered, m).inputs {
        if let (Some(&s), Some(k)) = (kl(&p).and_then(|k| inputs.get(&k)), at(l.node())) {
            state[k] = State::Match(if l.is_compl() { s.not() } else { s });
        }
    }
    // The gates of `subject` by key, the first in ID order.
    let mut hash: HashMap<(bool, u32, u32), Lit> = HashMap::new();
    for n in subject.nodes_of(sm) {
        if is_gate(subject, n) {
            let [a, b] = subject.fanins(n);
            let (key, flip) = gate_key(subject.node_kind(n), a, b);
            hash.entry(key).or_insert(Lit::new(n, flip));
        }
    }
    let nodes = lowered.nodes_of(m);
    // The gates of `lowered`, fanins first.
    let mut stack = Vec::new();
    for &n in &nodes {
        stack.push(n);
        while let Some(&u) = stack.last() {
            let Some(k) = at(u) else {
                stack.pop();
                continue;
            };
            if !matches!(state[k], State::New) || !is_gate(lowered, u) {
                stack.pop();
                continue;
            }
            let [a, b] = lowered.fanins(u);
            let fresh = |f: Lit| {
                is_gate(lowered, f.node())
                    && at(f.node()).is_some_and(|i| matches!(state[i], State::New))
            };
            let before = stack.len();
            for f in [a, b] {
                if fresh(f) {
                    stack.push(f.node());
                }
            }
            if stack.len() > before {
                continue;
            }
            stack.pop();
            let side = |f: Lit| match at(f.node()).map(|i| state[i]) {
                Some(State::Match(s)) => Some(if f.is_compl() { s.not() } else { s }),
                _ => None,
            };
            state[k] = match (side(a), side(b)) {
                (Some(fa), Some(fb)) => {
                    let (key, flip) = gate_key(lowered.node_kind(u), fa, fb);
                    hash.get(&key).map_or(State::Unmatched, |&s| {
                        State::Match(if flip { s.not() } else { s })
                    })
                }
                _ => State::Unmatched,
            };
        }
    }
    let matched = nodes
        .into_iter()
        .filter_map(|n| match at(n).map(|k| state[k]) {
            Some(State::Match(s)) => Some((n, s)),
            _ => None,
        })
        .collect();
    (ix_s, matched)
}
