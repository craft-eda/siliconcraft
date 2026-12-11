//! The check of a rewrite pass on the Bit IR: [`RewriteRefinement`], and for a pass that
//! compacts the body at its commit [`CompactionRefinement`].
//!
//! The nodes of the input keep their numbers; nodes may be added and nodes may be removed (the
//! verifier of the runner refuses a live row that reads a removed one). Every combinational
//! output of every module, paired by number (`sc_check::id_key`), is compared on random
//! patterns of its own seed that no pass uses. Simulation proves nothing; a difference is a
//! fault of the pass and fails the step.
//!
//! The key of a cut point is a port name and bit, or the number of a register, cell, instance or
//! tri-state row; none of them is a node id, so the pairing of the outputs survives a
//! compaction. The leaves are nodes: the input of the cut that a register output or a port
//! drives has an id before and an id after, and [`CompactionRefinement`] pairs them through the
//! [`NodeMap`] of the pass (the evidence), never by the raw id: an input whose node does not
//! come out of the map as the node of its pair is a mismatch.
//!
//! [`BitRefinement`](crate::BitRefinement) refuses added nodes, so a pass that adds nodes uses this
//! check.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, NodeMap};
use sc_check::{CheckOpts, OutStatus, Pairs, check_simulated, comb_cut, id_key, pair};
use sc_kernel::Env;
use sc_pass::{Check, Mismatch};
use sc_sat::Budget;

use crate::dce::BitSubject;

/// The seed of the patterns: no pass draws from it.
const SEED: u64 = 0x5245_5752_4954_4552;

/// The patterns of one word are the least a check runs.
const WORD: u32 = 64;

/// The check of a rewrite: see the module.
#[derive(Clone, Copy, Debug, Default)]
pub struct RewriteRefinement;

/// What the passes of one run hand to [`CompactionRefinement`]: the map of each module that was
/// compacted, in module order.
pub type Renumbering = Vec<(BModuleId, NodeMap)>;

/// The check of a pass that compacts each module at its commit: [`RewriteRefinement`] and the
/// pairing of the input leaves through the maps of the pass (one for each module, in module
/// order; a module with no map is a mismatch).
#[derive(Clone, Copy, Debug, Default)]
pub struct CompactionRefinement {
    /// Test fault: pair the leaves by their raw ids, which a compaction changes.
    pub pair_by_id: bool,
}

/// Compares every module of `before` and `after` and lets `extra` read the pairs of a module.
pub(crate) fn simulate(
    before: &BitSubject,
    after: &BitSubject,
    env: &Env,
    patterns: u32,
    mut extra: impl FnMut(usize, BModuleId, &Pairs, &mut Vec<Mismatch>),
) -> Result<Vec<Mismatch>, Diagnostic> {
    let _phase = env.live.phase("rewrite_check");
    let opts = CheckOpts {
        sim_words: patterns.div_ceil(WORD).max(1),
        budget: Budget::conflicts(0),
        escalation: 0,
        members: 1,
        local: false,
        seed: SEED,
    };
    let (b, a) = (&before.ir, &after.ir);
    let mut out = Vec::new();
    for (i, m) in b.modules().into_iter().enumerate() {
        let pairs = {
            let _s = tracing::info_span!("chk_comb_pair").entered();
            pair(&comb_cut(b, m), &comb_cut(a, m), &id_key(b), &id_key(a))?
        };
        {
            let _s = tracing::info_span!("chk_extra").entered();
            extra(i, m, &pairs, &mut out);
        }
        let rep = {
            let _s = tracing::info_span!("chk_sim").entered();
            check_simulated((b, m), (a, m), &pairs, &opts)?
        };
        for (point, status) in rep.outputs {
            if let OutStatus::Differs(_) = status {
                let key = (id_key(b))(&point).unwrap_or_default();
                out.push(Mismatch {
                    unit: b.module_name(m).to_owned(),
                    what: key,
                    pattern: 0,
                    before: String::new(),
                    after: String::new(),
                });
            }
        }
    }
    Ok(out)
}

impl Check<BitSubject> for RewriteRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        simulate(before, after, env, patterns, |_, _, _, _| {})
    }
}

impl Check<BitSubject> for CompactionRefinement {
    type Evidence = Renumbering;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        maps: &Renumbering,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let by_id = self.pair_by_id;
        simulate(before, after, env, patterns, |i, m, pairs, out| {
            // the maps are in module order, as the modules are: the i-th map is the i-th module's
            let map = maps.get(i).filter(|(k, _)| *k == m).map(|(_, v)| v);
            let unit = before.ir.module_name(m).to_owned();
            if map.is_none() && !by_id {
                out.push(Mismatch {
                    unit,
                    what: "node map".to_owned(),
                    pattern: 0,
                    before: String::new(),
                    after: "the pass handed no map for this module".to_owned(),
                });
                return;
            }
            for p in &pairs.inputs {
                let expect = if by_id {
                    Some(p.a.1)
                } else {
                    map.and_then(|map| map.lit(p.a.1))
                };
                if expect != Some(p.b.1) {
                    out.push(Mismatch {
                        unit: unit.clone(),
                        what: format!("input {}", p.key),
                        pattern: 0,
                        before: format!("{:?}", p.a.1),
                        after: format!("{:?}, the map gives {expect:?}", p.b.1),
                    });
                }
            }
        })
    }
}
