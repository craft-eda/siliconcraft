//! The check of `legalize_dff`: the next state of every flop, and the legality of what is left.
//!
//! [`unfolded`] takes a Bit IR to the form in which no flop has an enable or a synchronous
//! control: the data of each flop is its next state, `sync ? v : en ? d : q`, built with the
//! hashed gates of the adders, which fold constants and `x & !x` and know nothing of the fold
//! rules of the pass.
//! [`LegalizeRefinement`] compares the unfolded input with the unfolded result on random
//! patterns (every output of every module, paired by number, as the other Bit IR rewrites),
//! and [`illegal_controls`] lists the flops of the result that keep a control that no usable
//! flop carries.
//!
//! The comparison on patterns is a simulation: a hold condition that is rare (a write enable
//! that a random pattern seldom sets) is hardly hit. So the flops that the rule `holds` changed
//! (the evidence of the run) are also proved exactly: the next state `en ? d : q` of each flop
//! before and after are built on a copy of the result, whose gates are the gates of the input
//! and those of the pass, and their equality is a SAT query over the combinational cone
//! (`clock_gating::prove`, the prover of the other Bit IR passes, a fresh solver for each flop
//! under `sat.inproc_conflicts`), the flops in parallel costed by their cones. A refutation is a
//! mismatch; a query the budget leaves open does not reject the result and is counted
//! ([`LegalizeRefinement::take_open`], the warning `SYN0145`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use craft_api::knob::Knobs;

use craft_api::diag::Diagnostic;
use craft_bit::hash::HashTable;
use craft_bit::{BitIr, Lit, NodeKind, SeqId, SeqInfo, SetReset};
use craft_kernel::{Env, try_map, try_map_costed};
use craft_pass::{Check, Mismatch};
use craft_sat::Budget;
use sc_check::CheckOpts;

use super::{HoldEvidence, async_kind, enable_stays, sync_stays};
use crate::adders::BitSink;
use crate::clock_gating::{RelKind, Relation, Verdict, cone_cost, prove};
use crate::codes::{SYN0139, SYN0145};
use crate::dce::BitSubject;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;
use crate::rewrite::bit_check::simulate;

/// The next state of the flop `info` as one literal on `sink`: `sync ? v : en ? d : q` (the
/// enable only, without `with_sync`). The one fold of a flop into its data: the next-state
/// oracle of the check of the pass and the cut of the import of the map are built from it.
///
/// # Errors
/// The error of the sink.
pub(crate) fn next_state<S: GateSink>(
    sink: &mut S,
    info: &SeqInfo,
    with_sync: bool,
) -> Result<Lit, S::Error> {
    let mut d = info.data;
    if let Some(en) = info.en {
        d = sink.mux(en, d, Lit::new(info.node, false))?;
    }
    if let (true, Some((g, sr))) = (with_sync, info.sync_ctrl) {
        let v = if sr == SetReset::Set {
            Lit::TRUE
        } else {
            Lit::FALSE
        };
        d = sink.mux(g, v, d)?;
    }
    Ok(d)
}

/// A copy of `ir` in which no flop has an enable or a synchronous control: the controls are in
/// the data (`sync ? v : en ? d : q`, `next_state`).
///
/// # Errors
/// The error of the Bit IR for a literal that is not valid or a full node table.
pub fn unfolded(ir: &BitIr) -> Result<BitIr, Diagnostic> {
    let mut out = ir.clone();
    let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
    for row in 0..ir.seq_count() {
        let seq = SeqId::new(row);
        let Some((m, node)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(node) != NodeKind::Dff {
            continue;
        }
        let info = ir.seq_info(seq);
        if info.en.is_none() && info.sync_ctrl.is_none() {
            continue;
        }
        let table = tables.remove(&m.raw()).unwrap_or_default();
        let mut sink = BitSink::with_table(&mut out, m, None, table);
        let d = next_state(&mut sink, &info, true)?;
        tables.insert(m.raw(), sink.into_table());
        out.set_seq_data(seq, d)?;
        if let Some(clk) = info.clk {
            out.set_dff_controls(&[(seq, clk, None)])?;
        }
        out.set_dff_sync(&[(seq, None)])?;
    }
    Ok(out)
}

/// One `SYN0139` for each flop of `ir` that keeps an enable or a synchronous control that no
/// usable flop of `carriers` carries, in element order.
#[must_use]
pub fn illegal_controls(ir: &BitIr, carriers: &Carriers) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for row in 0..ir.seq_count() {
        let seq = SeqId::new(row);
        let Some((m, node)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(node) != NodeKind::Dff {
            continue;
        }
        let info = ir.seq_info(seq);
        let (clear, preset) = async_kind(&info);
        let what = if info.en.is_some() && !enable_stays(carriers, &info) {
            "an enable"
        } else if info.sync_ctrl.is_some() && !sync_stays(carriers, &info) {
            "a synchronous control"
        } else {
            continue;
        };
        out.push(Diagnostic::new(
            SYN0139,
            format!(
                "module {}: flop {} keeps {what} that no usable flop carries (async clear {clear}, preset {preset})",
                ir.module_name(m),
                ir.str(ir.seq_name(seq)),
            ),
        ));
    }
    out
}

/// The check of the pass: see the module.
#[derive(Clone, Debug)]
pub struct LegalizeRefinement {
    carriers: Carriers,
    /// The flops of the last check whose proof the budget left open: the first flop and the count.
    open: Arc<Mutex<Option<(String, u64)>>>,
}

impl LegalizeRefinement {
    /// The check of a run with `carriers`.
    #[must_use]
    pub fn new(carriers: Carriers) -> LegalizeRefinement {
        LegalizeRefinement {
            carriers,
            open: Arc::new(Mutex::new(None)),
        }
    }

    /// `SYN0145` for the flops of the last check that the exact proof left open (empty when it
    /// decided every one).
    #[must_use]
    pub fn take_open(&self) -> Vec<Diagnostic> {
        let open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        open.into_iter()
            .map(|(first, count)| {
                Diagnostic::new(
                    SYN0145,
                    format!(
                        "legalize_dff: the exact proof of the next state left {count} flops that took their holds open (the first is {first}); the simulation found no difference"
                    ),
                )
                .with_payload(serde_json::json!({"open": count, "first": first}))
            })
            .collect()
    }

    /// The next state of each flop of `evidence`, before and after, proved equal on the cone.
    fn prove_holds(
        &self,
        before: &BitIr,
        after: &BitIr,
        evidence: &HoldEvidence,
        env: &Env,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        if evidence.flops.is_empty() {
            return Ok(Vec::new());
        }
        let sat = craft_sat::SatKnobs::from_values(&env.knobs)?;
        let opts = CheckOpts {
            sim_words: 0,
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: 0,
            members: 1,
            local: false,
            seed: 0,
        };
        // Both next states on a copy of the result: the gates of the input are in it, and a
        // flop reads the same literals.
        let mut ir = after.clone();
        let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
        let mut rels = Vec::with_capacity(evidence.flops.len());
        for &seq in &evidence.flops {
            let Some((m, _)) = after.seq_live(seq) else {
                continue;
            };
            let table = tables.remove(&m.raw()).unwrap_or_default();
            let mut sink = BitSink::with_table(&mut ir, m, None, table);
            let a = next_state(&mut sink, &before.seq_info(seq), false);
            let b = next_state(&mut sink, &after.seq_info(seq), false);
            tables.insert(m.raw(), sink.into_table());
            rels.push((
                seq,
                Relation {
                    m,
                    kind: RelKind::Equal,
                    a: a?,
                    b: b?,
                },
            ));
        }
        let costs = try_map(&rels, |_, (_, r)| Ok(cone_cost(&ir, r)))?;
        let order: Vec<usize> = (0..rels.len()).collect();
        let verdicts = try_map_costed(
            &order,
            |&i| costs[i],
            |_, &i| prove(&ir, &rels[i].1, &opts, &env.job.child(None)).map(|(v, _)| v),
        )?;
        let mut out = Vec::new();
        let mut open: Option<(String, u64)> = None;
        for ((seq, rel), v) in rels.iter().zip(verdicts) {
            let name = after.str(after.seq_name(*seq)).to_owned();
            match v {
                Verdict::Holds => {}
                Verdict::Refuted { why, .. } => out.push(Mismatch {
                    unit: after.module_name(rel.m).to_owned(),
                    what: name,
                    pattern: 0,
                    before: "next state of the input".to_owned(),
                    after: format!("next state of the result differs: {why}"),
                }),
                Verdict::Undecided | Verdict::Loop => {
                    open = Some(match open {
                        Some((first, n)) => (first, n + 1),
                        None => (name, 1),
                    });
                }
            }
        }
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = open;
        Ok(out)
    }
}

impl Check<BitSubject> for LegalizeRefinement {
    type Evidence = HoldEvidence;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        evidence: &HoldEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        // A flop that keeps a control that no usable flop carries is a fault of the pass: the
        // code `SYN0139`, not a difference of function.
        if let Some(d) = illegal_controls(&after.ir, &self.carriers)
            .into_iter()
            .next()
        {
            return Err(d);
        }
        let mut out: Vec<Mismatch> = Vec::new();
        let mut b = before.clone();
        let mut a = after.clone();
        b.ir = unfolded(&before.ir)?;
        a.ir = unfolded(&after.ir)?;
        out.extend(simulate(&b, &a, env, patterns, |_, _, _, _| {})?);
        out.extend(self.prove_holds(&before.ir, &after.ir, evidence, env)?);
        Ok(out)
    }
}
