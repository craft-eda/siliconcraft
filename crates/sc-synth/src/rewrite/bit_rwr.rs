//! `rewrite` of ABC on the whole stored body, through the rewrite driver.
//!
//! [`RewriteGen`] is the generator of [`BitTarget`] that calls the read-only decision of the
//! port, [`craft_logic::rwr::evaluate_in`], the same function the serial loop of the port calls
//! for each root. There is no second copy of the cut enumeration, the MFFC walk, the gain rule or
//! the subgraph choice: `rewrite` here only chooses the node a decision is asked for, in which
//! wave, and what is applied.
//!
//! **View.** A root sees its whole cone. The cut sets are one store ([`craft_logic::rwr::CutBank`],
//! the cut manager of ABC's `rewrite` shared by its roots), made lazily: before a wave the bank
//! makes the sets that the sites of the wave lack, down to the sets it holds, in rounds of
//! independent nodes in parallel,
//! and the decisions of the wave only read; after each splice the sets of the nodes the edit took
//! out of the table are dropped and the sets above it are marked stale, made again from what is
//! stale when a site reads them, so every set a decision reads is the one a fill of the body as it
//! is makes ([`BitTarget::with_cut_bank`]). A
//! set is freed when every gate that reads the node has a set and the node is below the first site
//! of the wave. The MFFC is walked above each cut, and the price reads the whole session (a gate
//! that exists is reused wherever it is). Windows and waves are scheduling: a wave is
//! `RoundCfg::claim_wave` roots in id order, decided in parallel on the session and the store as
//! the wave starts, and applied one by one.
//!
//! **Level rule.** The rule is ABC's: a replacement may not put the root above its required level
//! (`Abc_ObjRequiredLevel`). The session starts its reverse levels before the round
//! (`start_reverse_levels`, by level in parallel) and every `replace` of the serial
//! splice step updates levels and reverse levels (`update_level`), in the order the driver
//! resolves the claims, so the required times are current for every wave, depend on the edits and
//! their order only, and are read-only while a wave is decided. The cost of keeping them is the
//! `replace` update, the size of the edit.
//!
//! **Named departures from the serial loop** (design page "Bit optimisation"):
//!
//! - the sets are made before the wave and read-only while it is decided, so a set shows the edits
//!   of the waves before it and not those of the roots before it in the same wave;
//! - the order of the edits: ABC visits the nodes in id order and each decision sees the edits of
//!   the nodes before it. Here the decisions of a wave see the session as the wave starts, the
//!   edits of a wave go in the order gain descending and then root id, a decision whose
//!   footprint meets an earlier edit of its wave is made again in a later wave, and a decision
//!   that the revalidation of the splice refuses is dropped (the round is one pass over the
//!   roots, as the command is).
//!
//! **Footprints.** A decision reads the leaves of its cut and writes its root and the MFFC above
//! the leaves, so two decisions meet only when one frees what the other reads or frees.
//!
//! **Cost.** Parallel: the sets of a wave by round of independent nodes (a chain of dependent
//! nodes is serial, and consecutive ids are often one) and the decisions (`craft_kernel::try_map`).
//! Serial:
//! the seeds (one scan of the ids), the claims, the splices, the walk that finds the nodes whose
//! sets are made (one visit for each node made) and the update of the store after each splice,
//! each edit-sized. Memory: the session, the sets of the frontier of the walk (the nodes with a
//! reader above the first site of the wave) and, per thread at work, one MFFC scratch sized by the
//! cone it walks, and the replacements of one wave.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_logic::rwr::{self, RewriteParams};
use craft_logic::window::{MffcScratch, mffc_cone};
use craft_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};

use super::bit::{BitRepl, BitTarget, BitWindow};

/// The `rewrite` port as a generator of the Bit target.
#[derive(Debug)]
pub struct RewriteGen {
    /// The options of the command (`-z` is `use_zeros`; the levels are kept by default).
    pub params: RewriteParams,
    /// Test-only: the decisions get the rank of their completion as their gain, so a wave is
    /// applied in the order the threads finished and not in the order the driver resolves.
    pub completion_order: bool,
    done: AtomicI64,
    cuts_bad: AtomicU64,
}

impl RewriteGen {
    /// The generator for the options `params`.
    #[must_use]
    pub fn new(params: RewriteParams) -> RewriteGen {
        RewriteGen {
            params,
            completion_order: false,
            done: AtomicI64::new(0),
            cuts_bad: AtomicU64::new(0),
        }
    }
}

impl RewriteGen {
    /// The cuts the decisions skipped because a leaf was no longer alive.
    #[must_use]
    pub fn cuts_bad(&self) -> u64 {
        self.cuts_bad.load(Ordering::Relaxed)
    }
}

impl<'a> Generator<BitTarget<'a>> for RewriteGen {
    fn layout(&self) -> Layout {
        Layout::Claims
    }

    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }

    fn seeds(
        &self,
        t: &mut BitTarget<'a>,
        _dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Fail> {
        Ok(t.port_sites())
    }

    /// The generator checks nothing of its own: the splice revalidates and the pass has its check.
    fn checks(&self) -> bool {
        false
    }

    fn rewrite(
        &self,
        t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        let net = t.net();
        let Some(bank) = t.cut_bank() else {
            return Err(Diagnostic::new(
                crate::codes::SYN0001,
                "the Bit target has no cut sets: make them with `BitTarget::with_cut_bank`",
            ));
        };
        let mut mffc = MffcScratch::new();
        let mut stats = rwr::RewriteStats::default();
        let found = rwr::evaluate_in(net, w.root, self.params, bank, &mut mffc, &mut stats);
        self.cuts_bad
            .fetch_add(u64::from(stats.cuts_bad), Ordering::Relaxed);
        let rank = self
            .completion_order
            .then(|| self.done.fetch_add(1, Ordering::SeqCst));
        let Some(cand) = found else {
            return Ok(None);
        };
        // the MFFC above the cut, for the claims: the walk that priced the decision, once more
        let mut writes = mffc_cone(net, &mut mffc, w.root, &cand.support());
        writes.sort_unstable();
        let gain = rank.map_or(cand.gain, |k| -k);
        Ok(Some((BitRepl::Rwr { cand, writes }, Gain(gain))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}
