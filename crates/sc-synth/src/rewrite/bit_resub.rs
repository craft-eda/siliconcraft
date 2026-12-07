//! `resub` of ABC on the whole stored body, through the rewrite driver.
//!
//! [`ResubGen`] is the generator of [`BitTarget`] that calls the read-only decision of the port,
//! [`sc_logic::resub::evaluate`], the same function the serial loop of the port
//! ([`sc_logic::resub::resub_in`]) calls for each root. There is no second copy of the cut, the
//! divisors, the simulation, the tries or the level rule: `resub` here only chooses the node a
//! decision is asked for, in which wave, and what is applied. The host is the one of `rewrite`
//! and `refactor`: the same wave, claims, retries, revalidation at the splice and levels; only
//! the decision and its footprint are new. The options are completed by one function
//! ([`ResubParams::completed`]) that the serial loop uses too.
//!
//! **View.** The window of a root is the one `Abc_NtkResubstitute` makes (`abcResub.c`,
//! `berkeley-abc/abc`; the cut manager is `Abc_NtkManCutStart(nCutMax, 100000, 100000, 100000)`,
//! so no fanout stops the cut): the reconvergence-driven cut of at most `K` leaves
//! ([`sc_logic::cut::reconv_cut`], `Abc_NodeFindCut`) and its cone, the MFFC above the cut
//! (`Abc_NodeMffcLabel`), and the divisors of `Abc_ManResubCollectDivs`: the leaves, the cone
//! outside the MFFC, and then the fanouts of the divisors that are not outputs, whose level is at
//! most the required level of the root, whose two fanins are divisors already and neither of
//! which is the root. A node with more than 100 fanouts brings no fanout, the divisors fill at
//! most the 150 places of the simulation store (`ABC_RS_DIV1_MAX`) less `K`, and a root with
//! more than 1000 fanouts is skipped. So the divisors are not only the cone: the fanouts add
//! nodes outside it. There is no other cap and no depth limit. ABC makes the window of each
//! root when it visits it and keeps no store of cuts or divisors from root to root, so making
//! the window of each root in its decision is the behaviour of the port and not a departure. The
//! decision reads the session as the wave starts and nothing else is shared between the
//! decisions of a wave.
//!
//! **Level rule.** ABC's: the required level of the root (`Abc_ObjRequiredLevel`) bounds the
//! divisors, so the new root is not above it. The session keeps the reverse levels current
//! through the `replace` of each splice, so they are read-only while a wave is decided. At the
//! splice the level of the new root over the divisors as they are then is compared with the
//! required level of the root then.
//!
//! **Footprints.** A decision reads the leaves of its cut, the cone between them and the root,
//! and every divisor its graph uses, inside the cone or outside it. It writes the root and the
//! MFFC above the leaves (the whole MFFC for a constant). The splice revalidates as for
//! `rewrite`: the root is still a root of the port, the leaves and the divisors are alive (a
//! divisor that an earlier splice freed is caught here), no loop is closed, the fanout limit
//! holds and the gain is priced again with the rule of the port ([`resub::Candidate::price`]: no
//! divisor in the cone that is freed, the level rule, the MFFC measured again; `accepts`: at
//! least `-M`, 0 with `-z`).
//!
//! **Named departure from the serial loop**: the order of the edits, as for `rewrite`: the
//! decisions of a wave see the session as the wave starts, the edits go in the order gain
//! descending and then root id, a decision that meets an earlier edit of its wave is made again
//! in a later wave, and a decision the splice refuses is dropped.
//!
//! **Cost.** Parallel: the decisions (`sc_kernel::try_map`). Serial: the seeds (one scan of the
//! ids), the claims and the splices, each edit-sized. Memory: the session and, per thread at
//! work, one scratch of MFFC labels and divisor marks (sparse maps sized by the window it works
//! on, never by the body), the simulation words of one decision (at most 150 divisors times
//! `2^K / 64` words) and the replacements of one wave.

use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, Ordering};

use sc_api::diag::Diagnostic;
use sc_logic::resub::{self, ResubParams};
use sc_logic::window::{MffcScratch, mffc_cone};
use sc_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};

use super::bit::{BitRepl, BitTarget, BitWindow};

thread_local! {
    /// The scratch of the decisions of the thread, made once for a thread and reused by every
    /// decision on it, as the serial loop reuses its one scratch. The bound is one scratch for
    /// each thread at work, each as large as the largest window it walked.
    static SCRATCH: RefCell<(resub::Scratch, MffcScratch)> =
        RefCell::new((resub::Scratch::new(), MffcScratch::new()));
}

/// The `resub` port as a generator of the Bit target.
#[derive(Debug)]
pub struct ResubGen {
    /// The options of the command, in range.
    pub params: ResubParams,
    /// Test-only: the decisions get the rank of their completion as their gain, so a wave is
    /// applied in the order the threads finished and not in the order the driver resolves.
    pub completion_order: bool,
    done: AtomicI64,
}

impl ResubGen {
    /// The generator for the options `params`, checked as the command checks them
    /// ([`ResubParams::completed`]).
    ///
    /// # Errors
    /// `-K` outside 4 to 16 or `-N` above 3.
    pub fn new(params: ResubParams) -> Result<ResubGen, sc_logic::net::NetError> {
        Ok(ResubGen {
            params: params.completed()?,
            completion_order: false,
            done: AtomicI64::new(0),
        })
    }
}

impl<'a> Generator<BitTarget<'a>> for ResubGen {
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
        let (found, rank, writes, cone) = SCRATCH.with(|s| {
            let (scratch, mffc) = &mut *s.borrow_mut();
            let found = resub::evaluate(net, w.root, self.params, scratch);
            let rank = self
                .completion_order
                .then(|| self.done.fetch_add(1, Ordering::SeqCst));
            let Some(cand) = found else {
                return (None, rank, Vec::new(), Vec::new());
            };
            // the MFFC above the cut for the claims (the whole one for a constant) and the cone
            // it read: the walks that priced the decision, once more
            let bound = if cand.is_const() {
                Vec::new()
            } else {
                cand.cut().to_vec()
            };
            let mut writes = mffc_cone(net, mffc, w.root, &bound);
            writes.sort_unstable();
            let cone = cand.cone(net);
            (Some(cand), rank, writes, cone)
        });
        let Some(cand) = found else {
            return Ok(None);
        };
        let gain = rank.map_or(cand.gain, |k| -k);
        Ok(Some((BitRepl::Resub { cand, cone, writes }, Gain(gain))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}
