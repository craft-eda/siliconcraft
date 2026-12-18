//! The proof and the rewrite of the hold constants, and their self-check (#305).
//!
//! `run_proof` takes the claims R and the port hypotheses H of the rounds across modules, proves them with [`Prover`], replaces every proven register
//! output by its constant (`BitIr::replace_uses_many`), then runs the constant propagation across
//! the modules ([`propagate_port_constants_scoped`], with the modules that got constants as the ones
//! whose gates with a constant fanin are folded) and checks it with `Propagated::verify_premises`,
//! `Propagated::reference` and `check_propagation`: the folding is never trusted. The registers
//! and the cones they kept alive are left for `Dce`.
//!
//! [`HoldRefinement`] is the self-check of the pass. It proves the final set again on the input
//! with the same budget per query (no new search), builds the result again as the input with the
//! proven registers substituted followed by the propagation, and requires it to equal the
//! result of the pass row for row (paired by node ID: the node IDs of the two sides are the
//! same, because both are derived from the input by the same deterministic steps).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_check::CheckOpts;
use sc_kernel::{Env, Job};

use super::SeqConstprop;
use super::facts::HoldInputs;
use super::prove::{Dropped, Hyp, Proof, ProofSet, Prover};
use super::rounds::{Options as RoundOptions, rounds};
use crate::codes::{SYN0901, SYN0912, SYN0914};
use crate::dce::BitSubject;
use crate::specialise::{
    FactScope, Propagated, check_propagation, propagate_port_constants_scoped,
};
use sc_pass::{Check, Mismatch};

/// Replaces the registers of `claims` by their constants in `ir` and propagates the constants
/// across the modules. Returns the Bit IR after the substitution alone (the reference of the
/// propagation) and the propagation.
///
/// # Errors
/// The errors of `BitIr::replace_uses_many`.
pub fn substitute(
    ir: &mut BitIr,
    claims: &[(BModuleId, NodeId, bool)],
    tops: &[BModuleId],
    scope: FactScope<'_>,
) -> Result<(BitIr, Propagated), Diagnostic> {
    let pairs: Vec<(Lit, Lit)> = claims
        .iter()
        .map(|&(_, n, v)| (Lit::new(n, false), if v { Lit::TRUE } else { Lit::FALSE }))
        .collect();
    let span = tracing::info_span!("phase", name = "replace_uses").entered();
    if !pairs.is_empty() {
        ir.replace_uses_many(&pairs)?;
    }
    drop(span);
    let span = tracing::info_span!("phase", name = "copy").entered();
    let before = ir.clone();
    drop(span);
    let modules: Vec<BModuleId> = claims
        .iter()
        .map(|c| c.0)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let _span = tracing::info_span!("phase", name = "propagate").entered();
    let tied = propagate_port_constants_scoped(ir, tops, &modules, scope)?;
    Ok((before, tied))
}

/// What [`houdini`] proves.
pub(super) struct HoudiniIn<'a> {
    pub ir: &'a BitIr,
    pub inputs: &'a HoldInputs,
    pub tops: &'a [BModuleId],
    pub kept: &'a [BModuleId],
    pub opts: &'a CheckOpts,
    pub start: ProofSet,
    /// Registers held at `x` in every run of the rounds, besides the dropped ones: no claim
    /// rests on them (`synth.check` keeps the registers that the netlist has out of the claims).
    pub fixed: &'a [(BModuleId, NodeId)],
    /// Test hooks: claims and hypotheses added to those of the rounds.
    pub extra_claims: &'a [(BModuleId, NodeId, bool)],
    pub extra_hyps: &'a [Hyp],
    pub limit: Option<u64>,
    pub measure: bool,
}

/// Proves `start` with the shared prover, Houdini style: an item that is not decided is dropped
/// and the rounds across modules run again with the dropped items unknown.
pub(super) fn houdini(job: &Job, p: HoudiniIn<'_>) -> Result<Proof, Diagnostic> {
    let prover = Prover::new(p.ir, p.inputs, (p.tops, p.kept), p.opts);
    let mut regs: BTreeSet<(BModuleId, NodeId)> = p.fixed.iter().copied().collect();
    let mut ports: BTreeSet<(BModuleId, bool, u32)> = BTreeSet::new();
    let (extra_c, extra_h) = (p.extra_claims, p.extra_hyps);
    let (ir, limit, measure) = (p.ir, p.limit, p.measure);
    // The rounds across modules again with every dropped item unknown (a register held at
    // `x`, a port bit delivered as `x`), so a claim or hypothesis that rested on a dropped
    // one is no longer found. It replaces the tainted-module rule: no refutation can rest
    // on a dropped item.
    let mut rerun =
        |set: &ProofSet, dropped: &[Dropped]| -> Result<ProofSet, Diagnostic> {
            for d in dropped {
                match *d {
                    Dropped::Claim(m, n) => {
                        regs.insert((m, n));
                    }
                    Dropped::Hyp(m, o, i) => {
                        ports.insert((m, o, u32::try_from(i).unwrap_or(u32::MAX)));
                    }
                }
            }
            let (fr, fp): (Vec<_>, Vec<_>) = (
                regs.iter().copied().collect(),
                ports.iter().copied().collect(),
            );
            let done = rounds(
                ir,
                prover.facts(),
                RoundOptions {
                    limit,
                    measure,
                    forced_regs: &fr,
                    forced_ports: &fp,
                },
            )?;
            let mut cs: Vec<(BModuleId, NodeId, bool)> = done
                .claims
                .iter()
                .filter_map(|c| c.module.map(|m| (m, &c.claims)))
                .flat_map(|(m, cs)| cs.iter().map(move |&(n, v)| (m, n, v)))
                .collect();
            // A hook claim has no known dependencies: it stays only while no hypothesis was
            // dropped, as it may rest on one.
            cs.extend(extra_c.iter().copied().filter(|e| {
                ports.is_empty() && set.claims_of(e.0).binary_search(&(e.1, e.2)).is_ok()
            }));
            let mut hs: Vec<Hyp> = done
                .hyps
                .iter()
                .map(|p| Hyp {
                    module: p.module,
                    output: p.output,
                    index: p.pin as usize,
                    value: p.value,
                })
                .collect();
            hs.extend(
                extra_h
                    .iter()
                    .copied()
                    .filter(|e| set.hyps.binary_search(e).is_ok()),
            );
            Ok(ProofSet::new(&cs, &hs))
        };
    prover.prove(p.start, job, &mut rerun)
}

/// Replaces the claims in `ir`, propagates the constants across the modules and checks the
/// propagation: `verify_premises`, the reference and `check_propagation`, which run only with
/// `checked` (`run.self_check`, or always for the sign-off of `synth.check`). Returns the
/// propagation.
///
/// # Errors
/// The errors of the steps; the diagnostics of `check_propagation` all, in order.
pub(crate) fn substitute_checked(
    ir: &mut BitIr,
    claims: &[(BModuleId, NodeId, bool)],
    tops: &[BModuleId],
    scope: FactScope<'_>,
    opts: &CheckOpts,
    job: &Job,
    checked: bool,
) -> Result<Propagated, Vec<Diagnostic>> {
    let (subst, tied) = substitute(ir, claims, tops, scope).map_err(|d| vec![d])?;
    if !checked {
        return Ok(tied);
    }
    let span = tracing::info_span!("phase", name = "premises").entered();
    tied.verify_premises(ir, tops).map_err(|d| vec![d])?;
    drop(span);
    let span = tracing::info_span!("phase", name = "reference").entered();
    let reference = tied.reference_from(subst).map_err(|d| vec![d])?;
    drop(span);
    let _span = tracing::info_span!("phase", name = "check_propagation").entered();
    check_propagation(&reference, ir, &tied, opts, job)?;
    Ok(tied)
}

/// The filter of the verifier that the prover needs: a Bit IR without a loop through logic or a
/// recursion (`BIT0103`, `BIT0111`). It runs whatever `run.self_check` says, as it does for the
/// golden side of `synth.check`.
fn loop_filter(subject: &BitSubject) -> Result<(), Diagnostic> {
    let found = sc_bit::verify_with(&subject.ir, &subject.regions, subject.libs.as_deref())
        .diags
        .into_iter()
        .find(|d| {
            d.severity() == sc_api::diag::Severity::Error
                && matches!(d.code().as_str(), "BIT0103" | "BIT0111")
        });
    found.map_or(Ok(()), Err)
}

/// The first of `diags` as the error, the others emitted in order.
fn first_and_emit_rest(env: &mut Env, mut diags: Vec<Diagnostic>) -> Diagnostic {
    let first = diags.remove(0);
    for d in diags {
        env.emit(d);
    }
    first
}

/// R and H of the rounds across modules, with the test hooks added, as the set the prover starts
/// from.
fn start_set(h: &SeqConstprop) -> ProofSet {
    let claims: Vec<(BModuleId, NodeId, bool)> = h
        .claims
        .iter()
        .filter_map(|c| c.module.map(|m| (m, &c.claims)))
        .flat_map(|(m, cs)| cs.iter().map(move |&(n, v)| (m, n, v)))
        .chain(h.extra_claims.iter().copied())
        .collect();
    let hyps: Vec<Hyp> = h
        .hyps
        .iter()
        .map(|p| Hyp {
            module: p.module,
            output: p.output,
            index: p.pin as usize,
            value: p.value,
        })
        .chain(h.extra_hyps.iter().copied())
        .collect();
    ProofSet::new(&claims, &hyps)
}

/// Proves the claims and rewrites `subject`. The serial parts are the merge of the verdicts per
/// round (see [`Prover`]) and the propagation (a worklist over replaced nodes, edit-sized).
pub(super) fn run_proof(
    h: &mut SeqConstprop,
    subject: &mut BitSubject,
    env: &mut Env,
    opts: &CheckOpts,
) -> Result<(), Diagnostic> {
    h.proof = None;
    let start = start_set(h);
    if start.is_empty() {
        return Ok(());
    }
    loop_filter(subject)?;
    let (tops, kept) = (subject.tops.clone(), subject.kept.clone());
    let proof_phase = env.live.phase("proof");
    let proof = houdini(
        &env.job,
        HoudiniIn {
            ir: &subject.ir,
            inputs: &h.inputs,
            tops: &tops,
            kept: &kept,
            opts,
            start,
            fixed: &[],
            extra_claims: &h.extra_claims,
            extra_hyps: &h.extra_hyps,
            limit: h.round_limit,
            measure: false,
        },
    )?;
    drop(proof_phase);
    h.notes.extend(proof.notes);
    h.proof_rounds = proof.rounds;
    h.proof_queries = proof.queries;
    h.proof = Some(proof.set.clone());
    let claims = proof.set.all_claims();
    if claims.is_empty() {
        return Ok(());
    }
    let _rewrite_phase = env.live.phase("rewrite");
    let checked = crate::self_check_on(&env.knobs)?;
    let scope = FactScope {
        pins: &h.inputs.pins,
        selected: &h.inputs.selected,
    };
    let tied = substitute_checked(
        &mut subject.ir,
        &claims,
        &tops,
        scope,
        opts,
        &env.job,
        checked,
    )
    .map_err(|diags| first_and_emit_rest(env, diags))?;
    let ir = &subject.ir;
    h.replaced = u32::try_from(claims.len()).unwrap_or(u32::MAX);
    h.folded = tied
        .modules
        .iter()
        .map(|x| x.gates)
        .fold(0u32, u32::saturating_add);
    for m in ir.modules() {
        let bits = claims.iter().filter(|c| c.0 == m).count();
        let gates = tied
            .modules
            .iter()
            .find(|x| x.module == m)
            .map_or(0, |x| x.gates);
        if bits == 0 && gates == 0 {
            continue;
        }
        let name = ir.module_name(m);
        h.notes.push(
            Diagnostic::new(
                SYN0901,
                format!(
                    "module {name}: {bits} register bits replaced by their reset constant, {gates} gates folded"
                ),
            )
            .with_payload(serde_json::json!({ "module": name, "registers": bits, "gates": gates })),
        );
    }
    Ok(())
}

/// The self-check of [`SeqConstprop`]; see the module documentation.
#[derive(Debug, Clone)]
pub struct HoldRefinement {
    pub(super) inputs: HoldInputs,
    pub(super) opts: CheckOpts,
}

impl Check<BitSubject> for HoldRefinement {
    type Evidence = Option<ProofSet>;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        evidence: &Option<ProofSet>,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let fail = |what: String| Err(Diagnostic::new(SYN0914, what));
        let Some(set) = evidence.as_ref().filter(|s| !s.is_empty()) else {
            return if before.ir.content_eq(&after.ir) {
                Ok(Vec::new())
            } else {
                fail("the pass proved nothing and still changed the Bit IR".to_owned())
            };
        };
        let (tops, kept) = (&before.tops, &before.kept);
        let reprove_phase = env.live.phase("reprove");
        let prover = Prover::new(&before.ir, &self.inputs, (tops, kept), &self.opts);
        match prover.verify(set, &env.job) {
            Err(d) if *d.code() == SYN0912 => {
                return fail(format!("the final set is not proved again: {}", d.message));
            }
            Err(d) => return Err(d),
            Ok(Err(msg)) => return fail(format!("the final set is not proved again: {msg}")),
            Ok(Ok(())) => {}
        }
        drop(reprove_phase);
        let _rebuild_phase = env.live.phase("rebuild");
        let claims = set.all_claims();
        let mut expect = before.ir.clone();
        if !claims.is_empty() {
            let (subst, tied) = substitute(
                &mut expect,
                &claims,
                tops,
                FactScope {
                    pins: &self.inputs.pins,
                    selected: &self.inputs.selected,
                },
            )?;
            let span = tracing::info_span!("phase", name = "premises").entered();
            tied.verify_premises(&expect, tops)?;
            drop(span);
            let span = tracing::info_span!("phase", name = "reference").entered();
            let reference = tied.reference_from(subst)?;
            drop(span);
            let _span = tracing::info_span!("phase", name = "check_propagation").entered();
            if let Err(diags) = check_propagation(&reference, &expect, &tied, &self.opts, &env.job)
            {
                return Err(diags.into_iter().next().unwrap_or_else(|| {
                    Diagnostic::new(SYN0914, "the propagation check failed".to_owned())
                }));
            }
        }
        let _compare = tracing::info_span!("phase", name = "content_eq").entered();
        if !expect.content_eq(&after.ir) {
            return fail(
                "the result is not the input with the proven registers replaced by their constants followed by the constant propagation"
                    .to_owned(),
            );
        }
        Ok(Vec::new())
    }
}
