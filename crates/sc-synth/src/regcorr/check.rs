//! The register correspondence step of `synth.check`.
//!
//! `synth.remove_unread` runs [`super::RegisterCorrespondence`], so the netlist lacks flops that
//! the frozen Word IR has and that something reads: the constant and the merged registers. This
//! step shows that the golden side may be compared without them. It takes the flops that the
//! netlist lacks and that something reads (after the hold step has substituted its own), runs the
//! analysis of the pass again on the golden Bit IR with those flops as the only registers that may
//! go (a class keeps a register that the netlist has as its representative), and substitutes
//! what the induction proves; the comparison then proceeds as before and a register that is not
//! proved stays `SYN0530`. Nothing of the pass is trusted: the candidates are found again by
//! simulation and the proof is the induction of `induct.rs` on the golden side.
//!
//! The analysis runs in parallel per module, as in the pass; the merge of the sets and the
//! substitution are one pass over the proved registers.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, NodeId};
use sc_check::CheckOpts;
use sc_kernel::{Job, try_map_costed};

use super::{ModuleSet, Scope, analyse, pairs_of, unread_regs};
use crate::codes::{SYN1104, SYN1105};

/// What the step did.
#[derive(Clone, Debug, Default)]
pub struct Merged {
    /// The registers substituted (constants and merged).
    pub registers: u64,
    /// The notes: `SYN1104` per module.
    pub notes: Vec<Diagnostic>,
}

/// Proves that the flops of `hint` (the golden flops that the netlist lacks) are constants or
/// equal or opposite to a flop that the netlist has, and substitutes them in `gold`.
///
/// # Errors
/// The errors of the job and of the substitution.
pub(crate) fn seq_golden(
    gold: &mut BitIr,
    hint: &[(BModuleId, NodeId)],
    kept: &[BModuleId],
    opts: &CheckOpts,
    job: &Job,
) -> Result<Merged, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let mut by_module: BTreeMap<u32, BTreeSet<NodeId>> = BTreeMap::new();
    for &(m, n) in hint {
        if !kept.contains(&m) {
            by_module.entry(m.raw()).or_default().insert(n);
        }
    }
    if by_module.is_empty() {
        return Ok(Merged::default());
    }
    let mods: Vec<BModuleId> = gold
        .modules()
        .into_iter()
        .filter(|m| by_module.contains_key(&m.raw()))
        .collect();
    let unread = unread_regs(gold, &mods);
    let items: Vec<(BModuleId, u64)> = mods
        .iter()
        .map(|&m| (m, gold.nodes_of(m).len() as u64))
        .collect();
    let ir: &BitIr = gold;
    let done = try_map_costed(
        &items,
        |x| x.1,
        |_, &(m, _)| {
            let scope = Scope {
                unread: unread.clone(),
                removable: by_module.get(&m.raw()).cloned(),
            };
            let child = job.child(None);
            analyse(ir, m, opts, &scope, &child)
        },
    )
    .map_err(one)?;
    let mut sets: Vec<(BModuleId, ModuleSet)> = Vec::new();
    let mut merged = Merged::default();
    for (&(m, _), a) in items.iter().zip(done) {
        let Some(a) = a else { continue };
        job.charge(a.work).map_err(one)?;
        if a.sweep.undecided > 0 {
            merged.notes.push(Diagnostic::new(
                SYN1105,
                format!(
                    "module {}: {} relations of registers that the netlist lacks were not decided within the conflict budget or the round cap",
                    a.sweep.module, a.sweep.undecided
                ),
            ));
        }
        if a.set.is_empty() {
            continue;
        }
        merged.registers += a.set.len() as u64;
        merged.notes.push(
            Diagnostic::new(
                SYN1104,
                format!(
                    "module {}: {} registers that the netlist lacks were proved constant ({}) or merged into another ({}), in {} rounds",
                    a.sweep.module,
                    a.set.len(),
                    a.sweep.proved_const,
                    a.sweep.proved_merge,
                    a.sweep.rounds
                ),
            )
            .with_payload(serde_json::json!({
                "module": a.sweep.module,
                "constants": a.sweep.proved_const,
                "merged": a.sweep.proved_merge,
                "rounds": a.sweep.rounds,
            })),
        );
        sets.push((m, a.set));
    }
    let pairs = pairs_of(&sets);
    if !pairs.is_empty() {
        gold.replace_uses_many(&pairs).map_err(one)?;
    }
    Ok(merged)
}
