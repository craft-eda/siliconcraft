//! `refactor` of ABC on the whole stored body, through the rewrite driver.
//!
//! [`RefactorGen`] is the generator of [`BitTarget`] that calls the read-only decision of the
//! port, [`sc_logic::refactor::evaluate`], the same function the serial loop of the port
//! ([`sc_logic::refactor::refactor_in`]) calls for each root. There is no second copy of the cut,
//! the cone function, the factoring, the gain rule or the level rule: `refactor` here only
//! chooses the node a decision is asked for, in which wave, and what is applied. The host is the
//! one of `rewrite` ([`super::RewriteGen`]): the same wave, claims, retries, revalidation at the
//! splice and levels; only the decision and its footprint are new.
//!
//! **View.** The window of a root is the reconvergence-driven cut of the port
//! ([`sc_logic::cut::reconv_cut`], `Abc_NodeFindCut` of `abcReconv.c`) of at most
//! `node_size_max` = 10 leaves (`Abc_CommandRefactor`, `-N 10`), stopping at a fanin with more
//! than 2 fanouts that brings two new leaves (`Abc_NtkManCutStart(.., 2, 1000)`), and its cone;
//! there is no other cap and no depth limit (`nConeSizeMax` = 16 of ABC bounds only the
//! containing cone of the don't-care variant, which the port does not have). ABC makes the cut of
//! each root when it visits it, there is no store of cuts that is kept from root to root (unlike
//! `rewrite`), so making the cut of each window is the behaviour of the port and not a departure.
//! The decision reads the session as the wave starts and nothing else is shared between the
//! decisions of a wave.
//!
//! **Level rule.** ABC's, as for `rewrite`: a replacement may not put the root above its required
//! level (`Abc_ObjRequiredLevel`); the session keeps the reverse levels current through the
//! `replace` of each splice, so they are read-only while a wave is decided.
//!
//! **Footprints.** A decision reads the leaves of its cut and the cone between them and the root,
//! and writes the root and the MFFC above the leaves (a constant cone has no leaves: it reads
//! nothing and frees the whole MFFC). The splice revalidates exactly as for `rewrite`: the root
//! is still a root of the port, the leaves are alive, no loop is closed and the gain is priced
//! again with the rule of the port (`refactor::Candidate::price`, `accepts`: at least `-M`, 0 with
//! `-z`, the constant always).
//!
//! **Named departure from the serial loop**: the order of the edits, as for `rewrite`: the
//! decisions of a wave see the session as the wave starts, the edits go in the order gain
//! descending and then root id, a decision that meets an earlier edit of its wave is made again
//! in a later wave, and a decision the splice refuses is dropped.
//!
//! **Cost.** Parallel: the decisions (`sc_kernel::try_map`). Serial: the seeds (one scan of the
//! ids), the claims and the splices, each edit-sized. Memory: the session and, per thread at work,
//! one scratch of the cone marks and one of the MFFC, each sized by the cone of the window it
//! works on (sparse maps, never by the body), and the replacements of one wave.

use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, Ordering};

use sc_api::diag::Diagnostic;
use sc_logic::refactor::{self, RefactorParams};
use sc_logic::window::{MffcScratch, mffc_cone};
use sc_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};

use super::bit::{BitRepl, BitTarget, BitWindow};

thread_local! {
    /// The scratch of the decisions of the thread: the cone marks and the MFFC labels, sparse maps
    /// that a decision clears. Made once for a thread and reused by every decision on it, as the
    /// serial loop reuses its one scratch, so a decision allocates nothing in the steady state.
    /// The bound is one scratch for each thread at work, each as large as the largest cone it
    /// walked and never as large as the body.
    static SCRATCH: RefCell<(refactor::Scratch, MffcScratch)> =
        RefCell::new((refactor::Scratch::new(), MffcScratch::new()));
}

/// The `refactor` port as a generator of the Bit target.
#[derive(Debug)]
pub struct RefactorGen {
    /// The options of the command (`-z` is `use_zeros`; the levels are kept by default).
    pub params: RefactorParams,
    /// Test-only: the decisions get the rank of their completion as their gain, so a wave is
    /// applied in the order the threads finished and not in the order the driver resolves.
    pub completion_order: bool,
    done: AtomicI64,
}

impl RefactorGen {
    /// The generator for the options `params`, completed as the command completes them (`-z` and
    /// `-M 0` agree).
    #[must_use]
    pub fn new(params: RefactorParams) -> RefactorGen {
        let mut params = params;
        if params.use_zeros {
            params.min_saved = 0;
        }
        if params.min_saved == 0 {
            params.use_zeros = true;
        }
        RefactorGen {
            params,
            completion_order: false,
            done: AtomicI64::new(0),
        }
    }
}

impl<'a> Generator<BitTarget<'a>> for RefactorGen {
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
        let rank_of = || {
            self.completion_order
                .then(|| self.done.fetch_add(1, Ordering::SeqCst))
        };
        let (found, rank, writes, cone) = SCRATCH.with(|s| {
            let (scratch, mffc) = &mut *s.borrow_mut();
            let found = refactor::evaluate(net, w.root, self.params, scratch);
            let rank = rank_of();
            let Some(cand) = found else {
                return (None, rank, Vec::new(), Vec::new());
            };
            // the MFFC above the cut for the claims (the whole one for a constant) and the cone
            // it read: the walks that priced the decision, once more
            let bound = if cand.is_const() {
                Vec::new()
            } else {
                cand.support()
            };
            let mut writes = mffc_cone(net, mffc, w.root, &bound);
            writes.sort_unstable();
            let cone = if cand.is_const() {
                Vec::new()
            } else {
                cand.cone(net)
            };
            (Some(cand), rank, writes, cone)
        });
        let Some(cand) = found else {
            return Ok(None);
        };
        let gain = rank.map_or(cand.gain, |k| -k);
        Ok(Some((BitRepl::Refactor { cand, cone, writes }, Gain(gain))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}
