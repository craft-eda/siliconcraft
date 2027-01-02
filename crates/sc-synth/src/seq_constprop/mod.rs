//! Registers that only hold their reset value (#305): the reset and clock facts.
//!
//! [`SeqConstprop`] is a pass of the runner on a [`BitSubject`]. It runs first in
//! The stage `dce` when the knob `synth.seq_constprop` is on. It computes the [`Facts`]
//! (which input bit of which module is a listed reset port at its active level, or the top clock
//! port), raises the notes and warnings about the reset table and about the registers whose reset
//! is not such a port, and runs the in-module fixpoint. Built with [`SeqConstprop::proving`] it
//! then proves the claims and rewrites the Bit IR (`prove.rs`, `apply.rs`); built with
//! [`SeqConstprop::new`] it changes nothing.
//!
//! The classification of the registers is one task per module (`craft_kernel::try_map`, read-only on
//! the Bit IR, results in module order), so the notes come in module order at any thread count.
//! Memory: the facts hold one entry per input bit with a fact; a task holds the registers of its
//! module. The fact pass is serial and linear in the instance pins (see [`facts`]).

pub mod apply;
pub mod check;
pub mod cone;
pub mod facts;
pub mod fixpoint;
pub mod prove;
pub mod rounds;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind};
use craft_kernel::Env;
use sc_check::CheckOpts;

use crate::codes::{
    SYN0902, SYN0903, SYN0904, SYN0905, SYN0906, SYN0907, SYN0908, SYN0909, SYN0910, SYN0911,
    SYN0916, SYN0948,
};
use crate::dce::BitSubject;
pub use apply::HoldRefinement;
pub use check::{Held, HoldCheck};
use craft_pass::{CheckKind, InPassRule, IrKind, Pass, PassMeta};
pub use facts::{ClockFact, Fact, Facts, HoldInputs, ResetFact};
pub use fixpoint::{ModState, ModuleHold, Stats, Val};
pub use prove::{Hyp, ProofSet};
pub use rounds::{PortHyp, RoundStats};

/// The deepest chain of registers that the synchroniser rule follows.
const SYNC_DEPTH: u32 = 8;

/// Why a register is not a candidate, or that it is one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResetKind {
    /// No reset control, or a constant one: no claim and no note.
    None,
    /// A listed reset port at its active level drives the control.
    Listed,
    /// The control is something else.
    Other,
    /// The control comes from a synchroniser flop.
    Synchroniser,
    /// The control enters through the inputs of a kept module.
    Kept,
}

/// The register bits of one module by the kind of their reset.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleResets {
    /// Registers with no reset (or a constant one); they are never candidates.
    pub none: u32,
    /// Resets that are a listed port at its active level.
    pub listed: u32,
    /// Resets that are not (`SYN0904`).
    pub other: u32,
    /// Resets from a synchroniser flop (`SYN0909`).
    pub synchroniser: u32,
    /// Resets entering through a kept boundary (`SYN0910`).
    pub kept: u32,
}

/// The pass that computes the facts and raises the notes.
#[derive(Debug, Default)]
pub struct SeqConstprop {
    /// The listed reset ports and the clock port of the run.
    pub inputs: HoldInputs,
    /// The facts of the last run.
    pub facts: Facts,
    /// The registers of the last run by module (ID order, with the module name).
    pub modules: Vec<(String, ModuleResets)>,
    /// The fixpoint across modules of the last run by module (ID order): the claims `R` and the
    /// counts of the filters. J4 proves and rewrites it.
    pub claims: Vec<ModuleHold>,
    /// The port hypotheses `H` of the last run: port bits that ended at 0 or 1, sorted.
    pub hyps: Vec<PortHyp>,
    /// The rounds of the last run.
    pub rounds: RoundStats,
    /// A bound on the rounds in place of the derived one (a test hook).
    pub round_limit: Option<u64>,
    /// Count the changes of every node (a test hook, a byte per node).
    pub measure: bool,
    /// The notes and warnings of the last run.
    notes: Vec<Diagnostic>,
    /// With a budget, the pass proves the claims and rewrites; without, it only analyses.
    opts: Option<CheckOpts>,
    /// The final proven set of the last run (the evidence of its check).
    proof: Option<ProofSet>,
    /// The rounds of the prover in the last run.
    pub proof_rounds: u32,
    /// The SAT queries of the prover in the last run.
    pub proof_queries: u32,
    /// The register bits of the last run that were proved to hold their reset value and
    /// replaced by it.
    pub replaced: u32,
    /// The gates folded by the constants of the last run.
    pub folded: u32,
    /// Test hook: claims added to those of the rounds, wrong ones included.
    #[doc(hidden)]
    pub extra_claims: Vec<(BModuleId, NodeId, bool)>,
    /// Test hook: port hypotheses added to those of the rounds, wrong ones included.
    #[doc(hidden)]
    pub extra_hyps: Vec<Hyp>,
}

impl SeqConstprop {
    /// A pass for the ports `inputs`.
    #[must_use]
    pub fn new(inputs: HoldInputs) -> SeqConstprop {
        SeqConstprop {
            inputs,
            ..SeqConstprop::default()
        }
    }

    /// The pass with the prover and the rewrite on, `opts` giving the budget of every query,
    /// and the self-check that goes with it.
    #[must_use]
    pub fn proving(inputs: HoldInputs, opts: CheckOpts) -> (SeqConstprop, HoldRefinement) {
        let pass = SeqConstprop {
            inputs: inputs.clone(),
            opts: Some(opts),
            ..SeqConstprop::default()
        };
        let refinement = HoldRefinement { inputs, opts };
        (pass, refinement)
    }

    /// The claims of the last run that were proved and applied, by module and node, with their
    /// value; empty when the pass only analysed.
    #[must_use]
    pub fn proven(&self) -> Vec<(BModuleId, NodeId, bool)> {
        self.proof
            .as_ref()
            .map(|s| {
                s.claims
                    .iter()
                    .zip(0u32..)
                    .flat_map(|(cs, m)| cs.iter().map(move |&(n, v)| (BModuleId::new(m), n, v)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The notes of the last run: the table notes first, then one note per module and code.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        self.notes.clone()
    }
}

impl SeqConstprop {
    /// The description of the pass. The claim proof of the check is the one of
    /// `HoldRefinement`; a claim that is undecided in the pass is dropped (`SYN0913`).
    pub const META: PassMeta = PassMeta::new(
        "seq_constprop",
        "Replace the registers that only hold their reset value by that constant",
        IrKind::Bit,
    )
    .with_parts(&[craft_api::fact::Fact::Bit], &[craft_api::fact::Fact::Bit])
    .with_knobs(&[
        "synth",
        "run.self_check",
        "equiv.resets",
        "equiv.clock",
        "equiv.reset_steps",
        "check",
        "sat",
    ])
    .with_codes(&[
        "SYN0901", "SYN0902", "SYN0903", "SYN0904", "SYN0905", "SYN0906", "SYN0907", "SYN0908",
        "SYN0909", "SYN0910", "SYN0911", "SYN0912", "SYN0913", "SYN0914", "SYN0915", "SYN0916",
        "SYN0948",
    ])
    .with_metrics(&["rounds", "dirty_round_<k>"])
    .with_phases(&[
        "facts", "fixpoint", "proof", "rewrite", "reprove", "rebuild",
    ])
    .with_facts(
        &[craft_api::fact::Fact::Bit],
        &[],
        &[craft_api::fact::Fact::Netlist],
    )
    .with_gate("synth.seq_constprop")
    .with_after(&["legalize_dff"])
    .with_check(CheckKind::Claims {
        in_pass: InPassRule::DropUndecided,
        conflicts: "sat.inproc_conflicts",
    });
}

impl Pass<BitSubject> for SeqConstprop {
    type Evidence = Option<ProofSet>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    #[allow(clippy::too_many_lines, reason = "one pass in phases, each commented")]
    fn run(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
    ) -> Result<Option<ProofSet>, Diagnostic> {
        env.job.check()?;
        let ir = &subject.ir;
        self.notes.clear();
        self.modules.clear();
        self.claims.clear();
        self.hyps.clear();
        self.rounds = RoundStats::default();
        self.facts = Facts::default();
        self.proof_rounds = 0;
        self.proof_queries = 0;
        self.replaced = 0;
        self.folded = 0;
        self.proof = None;
        if self.inputs.resets.is_empty() {
            self.notes.push(Diagnostic::new(
                SYN0903,
                "`equiv.resets` is empty: no register is claimed to hold its reset value",
            ));
            return Ok(None);
        }
        if self.inputs.skip_hold {
            self.notes.push(Diagnostic::new(
                SYN0948,
                "`equiv.reset_steps` is 0, so no reset is forced: no register is claimed to hold \
                 its reset value",
            ));
            return Ok(None);
        }
        let facts_phase = env.live.phase("facts");
        self.notes.extend(table_notes(ir, &self.inputs));
        self.facts = Facts::compute(ir, &self.inputs, &subject.kept);
        let mods = ir.modules();
        let (facts, ir_ref) = (&self.facts, ir);
        let counts = craft_kernel::try_map(&mods, |_, &m| Ok(classify_module(ir_ref, facts, m)))?;
        drop(facts_phase);
        let fixpoint_phase = env.live.phase("fixpoint");
        let opts = rounds::Options {
            limit: self.round_limit,
            measure: self.measure,
            ..rounds::Options::default()
        };
        let done = rounds::rounds(ir_ref, facts, opts)?;
        drop(fixpoint_phase);
        for (&d, name) in done.stats.dirty.iter().zip(0u32..) {
            env.events.metric(
                None,
                &format!("synth.seq_constprop.dirty_round_{name}"),
                f64::from(d),
            );
        }
        env.events.metric(
            None,
            "synth.seq_constprop.rounds",
            f64::from(done.stats.rounds),
        );
        let holds = done.claims;
        for (((&m, c), h), &partial) in mods.iter().zip(counts).zip(&holds).zip(&done.partial) {
            let name = ir.module_name(m).to_owned();
            for (code, n, what) in [
                (
                    SYN0904,
                    c.other,
                    "register bits whose reset is not a listed reset port at its active level",
                ),
                (
                    SYN0909,
                    c.synchroniser,
                    "register bits whose reset comes from a synchroniser flop",
                ),
                (
                    SYN0910,
                    c.kept,
                    "register bits whose reset enters through a kept boundary",
                ),
                (
                    SYN0902,
                    partial,
                    "register bits that hold in some instances of this shared module but not in all",
                ),
                (
                    SYN0905,
                    h.not_top_clock,
                    "register bits with a synchronous reset whose clock is not the top clock port through pins",
                ),
                (
                    SYN0906,
                    h.cone_unsafe,
                    "register bits with a synchronous reset whose step-0 cone reaches state or a cell input that step 0 does not override",
                ),
                (
                    SYN0907,
                    h.latches,
                    "latches that hold one value (latches are not claimed)",
                ),
                (
                    SYN0908,
                    h.clock_gates,
                    "clock gates that hold one value (clock gates are not claimed)",
                ),
            ] {
                if n > 0 {
                    self.notes.push(
                        Diagnostic::new(code, format!("module {name}: {n} {what}"))
                            .with_payload(serde_json::json!({ "module": name, "registers": n })),
                    );
                }
            }
            self.modules.push((name, c));
        }
        self.claims = holds;
        self.hyps = done.hyps;
        self.rounds = done.stats;
        if let Some(opts) = self.opts {
            apply::run_proof(self, subject, env, &opts)?;
        }
        Ok(self.proof.clone())
    }
}

/// `SYN0911` and `SYN0916`: the listed names that no top has.
pub(crate) fn table_notes(ir: &BitIr, inputs: &HoldInputs) -> Vec<Diagnostic> {
    let mut notes = Vec::new();
    {
        let mut roots: Vec<BModuleId> = ir.modules();
        for m in ir.modules() {
            for i in ir.insts_of(m) {
                let c = ir.inst_callee(i);
                roots.retain(|&r| r != c);
            }
        }
        let has = |name: &str| {
            roots.iter().any(|&m| {
                ir.ports_of(m).into_iter().any(|p| {
                    let info = ir.port_info(p);
                    info.dir == BitPortDir::In && ir.str(info.name) == name
                })
            })
        };
        let tops: Vec<&str> = roots.iter().map(|&m| ir.module_name(m)).collect();
        let tops = tops.join(", ");
        for (name, _) in &inputs.resets {
            if !has(name) {
                notes.push(
                    Diagnostic::new(
                        SYN0911,
                        format!(
                            "`equiv.resets` names `{name}`, which the top ({tops}) has no input port of: no claim comes from it"
                        ),
                    )
                    .with_payload(serde_json::json!({ "port": name })),
                );
            }
        }
        if let Some(clock) = &inputs.clock
            && !has(clock)
        {
            notes.push(
                Diagnostic::new(
                    SYN0916,
                    format!(
                        "`equiv.clock` names `{clock}`, which the top ({tops}) has no input port of: no synchronous reset is claimed"
                    ),
                )
                .with_payload(serde_json::json!({ "port": clock })),
            );
        }
    }
    notes
}

/// The kind of the reset of the register with control literals `async_ctrl` and `sync_ctrl`.
#[must_use]
pub fn reset_kind(
    ir: &BitIr,
    facts: &Facts,
    m: BModuleId,
    async_ctrl: Option<Lit>,
    sync_ctrl: Option<Lit>,
) -> ResetKind {
    let live = |l: Option<Lit>| l.filter(|l| l.node().raw() != 0);
    let (a, s) = (live(async_ctrl), live(sync_ctrl));
    let listed = |l: Lit| facts.of_lit(ir, m, l).reset.is_some_and(|r| !r.inverted);
    if a.is_some_and(listed) || s.is_some_and(listed) {
        return ResetKind::Listed;
    }
    let Some(l) = a.or(s) else {
        return ResetKind::None;
    };
    if facts.of_lit(ir, m, l).via_kept {
        return ResetKind::Kept;
    }
    if from_synchroniser(ir, facts, m, l, SYNC_DEPTH) {
        return ResetKind::Synchroniser;
    }
    ResetKind::Other
}

/// Whether `l` is the output of a register that, through registers only, takes a reset port as
/// its data or its control.
fn from_synchroniser(ir: &BitIr, facts: &Facts, m: BModuleId, l: Lit, depth: u32) -> bool {
    let n = l.node();
    if depth == 0 || ir.node_kind(n) != NodeKind::Dff {
        return false;
    }
    let Some(seq) = ir.seq_of(n) else {
        return false;
    };
    let info = ir.seq_info(seq);
    let on_reset = |l: Lit| facts.of_lit(ir, m, l).reset.is_some();
    info.async_ctrl.is_some_and(|(c, _)| on_reset(c))
        || info.sync_ctrl.is_some_and(|(c, _)| on_reset(c))
        || on_reset(info.data)
        || from_synchroniser(ir, facts, m, info.data, depth - 1)
}

/// The registers of `m` by the kind of their reset.
fn classify_module(ir: &BitIr, facts: &Facts, m: BModuleId) -> ModuleResets {
    let mut out = ModuleResets::default();
    for n in ir.nodes_of(m) {
        if ir.node_kind(n) != NodeKind::Dff {
            continue;
        }
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let k = reset_kind(
            ir,
            facts,
            m,
            info.async_ctrl.map(|c| c.0),
            info.sync_ctrl.map(|c| c.0),
        );
        match k {
            ResetKind::None => out.none += 1,
            ResetKind::Listed => out.listed += 1,
            ResetKind::Other => out.other += 1,
            ResetKind::Synchroniser => out.synchroniser += 1,
            ResetKind::Kept => out.kept += 1,
        }
    }
    out
}
