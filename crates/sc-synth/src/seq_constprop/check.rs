//! The hold step of `synth.check` (#305, J5).
//!
//! The stage `dce` with `synth.seq_constprop` on removes registers that only hold their
//! reset value, so the netlist lacks registers that the frozen Word IR has and that something
//! reads. `hold_golden` shows that the golden side may be compared without them: it proves,
//! on the Bit IR lowered from the frozen Word IR, that each of them holds its reset value, and
//! substitutes the constant for it, as the pass does.
//!
//! - The hint is the set of registers that the netlist lacks, read or not (the pass replaced an
//!   unread one by its constant before it removed it, and the netlist has the constants that
//!   this propagated across the modules, so the golden side must be specialised the same way),
//!   and that pass the
//!   base of the prover (`Prover::base_value`); the claimed value is the reset value. A
//!   register without a reset is never a hint.
//! - The hypotheses and the claims come from the rounds across modules on the golden side. The
//!   claims that are not a hint are held at `x` in the rounds again (and in every run of
//!   Houdini), so no hypothesis rests on a register that the netlist keeps and the golden side
//!   does not replace.
//! - The set is proved by the shared prover with Houdini ([`super::apply`]); the proven claims
//!   are substituted and the constants propagated across the modules with the checked
//!   propagation (`verify_premises`, the reference and `check_propagation`). The comparison
//!   then proceeds as before: `drop_unread` removes the substituted registers, and an output
//!   that differs is `CHK0001`.
//! - A register that is not proved is not replaced, so it stays `SYN0530`.
//!
//! The prover relies on the verifier refusing loops through logic and recursion in the
//! hierarchy; the golden side is verified here for those two codes first.
//!
//! The rounds, the proof and the propagation are the passes of the stage `dce`, so they
//! run in parallel per module and per round. The serial parts are the merge of the verdicts
//! per round and the propagation (edit-sized, see `apply.rs`). The result does not depend on
//! the thread count. Memory: the rounds hold one byte per node of every module, a proof task
//! the cone of one query.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::{BModuleId, BitIr, NodeId, NodeKind};
use sc_check::CheckOpts;
use sc_db::DpRegionTable;
use sc_kernel::Job;

use super::apply::{HoudiniIn, houdini, substitute_checked};
use super::facts::{Facts, HoldInputs};
use super::prove::{Hyp, ProofSet, Prover};
use super::rounds::{Options, rounds};
use crate::codes::SYN0536;

thread_local! {
    static APART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test fault of the hold step: the candidates are read from the golden side with the enable and
/// the data of each flop apart, as before they were one function. Per thread; never set by a flow.
#[doc(hidden)]
pub fn set_candidates_apart(on: bool) {
    APART.with(|a| a.set(on));
}

fn candidates_apart() -> bool {
    APART.with(std::cell::Cell::get)
}

/// What the hold step of `synth.check` is given.
#[derive(Copy, Clone, Debug)]
pub struct HoldCheck<'a> {
    /// The reset ports and the clock port of the run.
    pub inputs: &'a HoldInputs,
    /// The modules that the lowering takes as tops (`specialise::tops_in`).
    pub tops: &'a [BModuleId],
    /// Test hook: claims (module name, register name, value) added to the hint of the netlist's
    /// lacking registers. They pass the same base as the hint, and the prover decides them.
    #[doc(hidden)]
    pub extra: &'a [(String, String, bool)],
    /// Where the registers of each module are (the occurrences in the flat body with
    /// `hier.mode = flat`, those of the shared copy with `shared`): the register correspondence
    /// step expands the recorded rows of a module over them.
    pub occurrences: Option<&'a crate::scorr::check::Placement>,
}

/// What the hold step did.
#[derive(Clone, Debug, Default)]
pub struct Held {
    /// The registers substituted.
    pub registers: u64,
    /// The rounds of the prover.
    pub rounds: u32,
    /// The notes: `SYN0536` per module, and `SYN0913`.
    pub notes: Vec<Diagnostic>,
    /// The registers substituted, by module and node, with their constant.
    pub replaced: Vec<(BModuleId, NodeId, bool)>,
    /// The claims that were started and not proved (dropped by the rounds).
    pub dropped: u32,
}

/// Proves that the registers of `hint` (the golden registers that the netlist lacks and that
/// something reads) hold their reset value, and substitutes them in `gold`.
///
/// # Errors
/// A loop through logic or a recursion in `gold` (`BIT0103`, `BIT0111`), `SYN0912` (a refuted
/// claim), `SYN0915`, the errors of the checked propagation, `KRN0002` and `KRN0003`.
#[allow(clippy::too_many_lines, reason = "one step in phases, each commented")]
pub(crate) fn hold_golden(
    gold: &mut BitIr,
    hint: &[(BModuleId, NodeId)],
    (hc, kept): (&HoldCheck<'_>, &[BModuleId]),
    (regions, libs): (&DpRegionTable, Option<&sc_db::LibSet>),
    opts: &CheckOpts,
    job: &Job,
) -> Result<Held, Vec<Diagnostic>> {
    if hc.inputs.resets.is_empty() {
        return Ok(Held::default());
    }
    let table = super::table_notes(gold, hc.inputs);
    if hint.is_empty() && hc.extra.is_empty() {
        return Ok(Held {
            notes: table,
            ..Held::default()
        });
    }
    let loops: Vec<Diagnostic> = sc_bit::verify_with(gold, regions, libs)
        .diags
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .filter(|d| matches!(d.code().as_str(), "BIT0103" | "BIT0111"))
        .collect();
    if !loops.is_empty() {
        return Err(loops);
    }
    let one = |d: Diagnostic| vec![d];
    // The candidates are read from a copy with the enable of each flop in its data (one next
    // state function, hashed as on the netlist side after `legalize_dff`); the claims are
    // proved on `gold`, with its controls on the flops. The rounds read the enable and the data
    // apart otherwise, and miss a register whose data is the complement of its enable.
    let cand = if candidates_apart() {
        gold.clone()
    } else {
        crate::legalize_dff::unfolded_enables(gold).map_err(one)?
    };
    let cfacts = Facts::compute(&cand, hc.inputs, kept);
    let first = rounds(&cand, &cfacts, Options::default()).map_err(one)?;
    let from_rounds: Vec<(BModuleId, NodeId, bool)> = first
        .claims
        .iter()
        .filter_map(|c| c.module.map(|m| (m, &c.claims)))
        .flat_map(|(m, cs)| cs.iter().map(move |&(n, v)| (m, n, v)))
        .collect();
    // The hint: lacking, passing the base; the value is the reset value.
    let (allowed, extras, forced) = {
        let prover = Prover::new(gold, hc.inputs, (hc.tops, kept), opts);
        let mut bad: BTreeMap<u32, Option<_>> = BTreeMap::new();
        let mut value_of = |m: BModuleId, n: NodeId| {
            let slot = bad.entry(m.raw()).or_default();
            prover.base_value(m, n, slot)
        };
        let hinted: BTreeMap<(BModuleId, NodeId), bool> = hint
            .iter()
            .filter_map(|&(m, n)| value_of(m, n).map(|v| ((m, n), v)))
            .collect();
        let mut allowed = Vec::new();
        let mut forced = Vec::new();
        for &(m, n, v) in &from_rounds {
            if hinted.get(&(m, n)) == Some(&v) {
                allowed.push((m, n, v));
            } else {
                forced.push((m, n));
            }
        }
        forced.sort();
        let mut extras = Vec::new();
        for (mname, rname, v) in hc.extra {
            let Some((m, n)) = find_register(gold, mname, rname) else {
                continue;
            };
            if prover
                .base(m, n, *v, bad.entry(m.raw()).or_default())
                .is_ok()
            {
                extras.push((m, n, *v));
            }
        }
        (allowed, extras, forced)
    };
    let second = if forced.is_empty() {
        first
    } else {
        rounds(
            &cand,
            &cfacts,
            Options {
                forced_regs: &forced,
                ..Options::default()
            },
        )
        .map_err(one)?
    };
    let allowed: BTreeSet<(BModuleId, NodeId, bool)> = allowed.into_iter().collect();
    let claims: Vec<(BModuleId, NodeId, bool)> = second
        .claims
        .iter()
        .filter_map(|c| c.module.map(|m| (m, &c.claims)))
        .flat_map(|(m, cs)| cs.iter().map(move |&(n, v)| (m, n, v)))
        .filter(|c| allowed.contains(c))
        .chain(extras.iter().copied())
        .collect();
    let hyps: Vec<Hyp> = second
        .hyps
        .iter()
        .map(|p| Hyp {
            module: p.module,
            output: p.output,
            index: p.pin as usize,
            value: p.value,
        })
        .collect();
    let start = ProofSet::new(&claims, &hyps);
    if start.claims.iter().all(Vec::is_empty) {
        return Ok(Held {
            notes: table,
            ..Held::default()
        });
    }
    let start_count = start.all_claims().len();
    let proof = houdini(
        job,
        HoudiniIn {
            ir: gold,
            inputs: hc.inputs,
            tops: hc.tops,
            kept,
            opts,
            start,
            fixed: &forced,
            extra_claims: &extras,
            extra_hyps: &[],
            limit: None,
            measure: false,
        },
    )
    .map_err(one)?;
    let mut held = Held {
        registers: 0,
        rounds: proof.rounds,
        notes: table,
        replaced: Vec::new(),
        dropped: 0,
    };
    held.notes.extend(proof.notes);
    let proven = proof.set.all_claims();
    held.dropped = u32::try_from(start_count.saturating_sub(proven.len())).unwrap_or(u32::MAX);
    if proven.is_empty() {
        return Ok(held);
    }
    substitute_checked(gold, &proven, (hc.tops, kept), opts, job, true)?;
    held.registers = proven.len() as u64;
    held.replaced.clone_from(&proven);
    for m in gold.modules() {
        let n = proven.iter().filter(|c| c.0 == m).count();
        if n == 0 {
            continue;
        }
        let name = gold.module_name(m);
        held.notes.push(
            Diagnostic::new(
                SYN0536,
                format!(
                    "module {name}: {n} registers that the netlist lacks were proved to hold their reset value, in {} Houdini rounds",
                    proof.rounds
                ),
            )
            .with_payload(serde_json::json!({
                "module": name,
                "registers": n,
                "rounds": proof.rounds,
            })),
        );
    }
    Ok(held)
}

/// The register `reg` of the module `module` (by name), a flop.
fn find_register(ir: &BitIr, module: &str, reg: &str) -> Option<(BModuleId, NodeId)> {
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == module)?;
    ir.nodes_of(m)
        .into_iter()
        .find(|&n| {
            ir.node_kind(n) == NodeKind::Dff
                && ir.seq_of(n).is_some_and(|s| ir.str(ir.seq_name(s)) == reg)
        })
        .map(|n| (m, n))
}
