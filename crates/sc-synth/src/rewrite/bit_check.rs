//! The check of a rewrite pass on the Bit IR: [`RewriteRefinement`].
//!
//! The nodes of the input keep their numbers; nodes may be added and nodes may be removed (the
//! verifier of the runner refuses a live row that reads a removed one). Every combinational
//! output of every module, paired by number (`sc_check::id_key`), is compared on random
//! patterns of its own seed that no pass uses. Simulation proves nothing; a difference is a
//! fault of the pass and fails the step.
//!
//! [`BitRefinement`](crate::BitRefinement) refuses added nodes, so a pass that adds nodes uses this
//! check.

use sc_api::diag::Diagnostic;
use sc_check::{CheckOpts, OutStatus, check_simulated, comb_cut, id_key, pair};
use sc_kernel::Env;
use sc_pass::{Check, Mismatch};
use sc_sat::Budget;

use crate::sweep::BitSubject;

/// The seed of the patterns: no pass draws from it.
const SEED: u64 = 0x5245_5752_4954_4552;

/// The patterns of one word are the least a check runs.
const WORD: u32 = 64;

/// The check of a rewrite: see the module.
#[derive(Clone, Copy, Debug, Default)]
pub struct RewriteRefinement;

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
        for m in b.modules() {
            let pairs = pair(&comb_cut(b, m), &comb_cut(a, m), &id_key(b), &id_key(a))?;
            let rep = check_simulated((b, m), (a, m), &pairs, &opts)?;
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
}
