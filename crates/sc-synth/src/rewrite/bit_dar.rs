//! The rewrite and refactor steps of `&dc2` (`Dar_ManRewrite` and `Dar_ManRefactor`: `rw`, `rwz`,
//! `rf` and `rfz`) on the whole stored body, through the rewrite driver.
//!
//! The two generators share the driver, the sites and the departures; the rewrite step is
//! described first, the refactor step ([`DarRefactorGen`]) at the end of this text.
//!
//! [`DarRewriteGen`] is the generator of [`BitTarget`] that calls the read-only decision of the
//! port, [`sc_logic::dar::evaluate_set`], the same function the serial loop of the port
//! ([`sc_logic::dar`]) calls for each root, over the cut sets of the target (the bank of
//! [`sc_logic::dar_cut::DarBank`], filled by level in parallel and refreshed before each wave).
//! The splice prices again with `Eval::price` on the session as it is (the match of the leaves,
//! the MFFC label, the numbers with the root rule, the level bound under the required level now,
//! the gain, the rule of roles), builds the subgraph and replaces the root.
//!
//! **Sites.** Every gate something reads, lowest level at the start of the round first and by id
//! inside a level ([`BitTarget::dar_sites`]): a topological order, as the id order of the serial
//! loop is after its copy.
//!
//! **Named departures from the serial loop** (design page "Bit optimisation"):
//!
//! - (a) the order of the edits: a wave reads the session as it starts and is applied by gain
//!   and then id; a site that loses a claim goes back to the end of the queue; a decision that
//!   the splice refuses is dropped and counted (`refused_at_splice`), not tried again in the step;
//! - (b) the sets are made at the fill or the refresh, not at the visit: a set is not made again
//!   when only the references of its leaves changed;
//! - (c) no restart of the cut memory;
//! - (d) the signature bit of a leaf is the session id (`abc_id`) of the node, so a new gate has
//!   the signature its id gives;
//! - (e) the session `replace`: the root dies and the cascade merges at once, against
//!   `Aig_ObjReplace` with buffers;
//! - (f) the visit order is (level, id), not id;
//! - (i) the first gate made in the step is no site (the serial loop visits it);
//! - (j) no copy in the order of a walk from the outputs after the step: dangling gates go by
//!   the cleanup and duplicates by the cascade.
//!
//! Each has a test-only switch that removes it (`tests/it/dar_host.rs`).
//!
//! **Cost.** Parallel: the fill of the bank, the scan for the sites and the decisions
//! (`sc_kernel::try_map`). Serial: the claims, the splices and the refresh, each edit-sized.
//! Memory: the session, the bank (about 232 bytes per live gate) and, per thread at work, one
//! `Eval` and one MFFC scratch sized by the cone, and the replacements of one wave.
//!
//! **The refactor step.** [`DarRefactorGen`] calls [`sc_logic::dar_refactor::evaluate`], the
//! decision the serial loop calls for each root (both mark rules: `Aig_NodeMffcSupp` for a window
//! of 12 leaves or fewer, `Aig_NodeMffcLabelCut` above), over the session as the wave starts. It
//! has no bank (the window is made at the decision, as ABC makes it at the visit). A decision
//! reads the leaves of its cut and the cone between them and the root, and writes the root and
//! its MFFC above the leaves (the whole MFFC for a constant). The splice prices again with
//! [`sc_logic::dar_refactor::price`] on the session as it is (the same mark rule made again, the
//! level limit the required level now, `NodeMax` = saved - !z) and takes the decision when the gain
//! is above 0, 0 with `-z`, or the cone is a constant. It uses the price and the fanout cap of
//! `refactor` nowhere (`Dar_ManRefactor` has no fanout cap). Departures (a), (e), (f), (i) and
//! (j) are those of the rewrite step; (b), (c) and (d) do not apply (no cut sets, no restart).
//! Serial parts: the claims, the splices; parallel: the sites and the decisions.

use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, Ordering};

use sc_api::diag::Diagnostic;
use sc_logic::algo::aigmffc::AigMffc;
use sc_logic::dar::{self, DarDecision, RwrParams};
use sc_logic::dar_lib::Eval;
use sc_logic::dar_refactor::{self, RefactorParams};
use sc_logic::window::{MffcScratch, mffc_cone};
use sc_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};

use super::bit::{BitRepl, BitTarget, BitWindow};

thread_local! {
    /// The scratch of the decisions of the thread, made once and reused by every decision on it.
    static SCRATCH: RefCell<(Eval, AigMffc, MffcScratch)> =
        RefCell::new((Eval::new(), AigMffc::new(), MffcScratch::new()));
}

/// `Dar_ManRewrite` as a generator of the Bit target.
#[derive(Debug)]
pub struct DarRewriteGen {
    /// The options of the step.
    pub params: RwrParams,
    /// Test-only: the decisions get the rank of their completion as their gain.
    pub completion_order: bool,
    /// Test-only: the sites are in id order, not by level (the fault `dar_sites_by_id`, and the
    /// switch that removes the departure (f)).
    pub sites_by_id: bool,
    done: AtomicI64,
}

impl DarRewriteGen {
    /// The generator for the options `params`.
    #[must_use]
    pub fn new(params: RwrParams) -> DarRewriteGen {
        DarRewriteGen {
            params,
            completion_order: false,
            sites_by_id: false,
            done: AtomicI64::new(0),
        }
    }
}

impl<'a> Generator<BitTarget<'a>> for DarRewriteGen {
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
        Ok(t.dar_sites(self.sites_by_id))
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
        if !t.has_dar_sets() {
            return Err(Diagnostic::new(
                crate::codes::SYN0001,
                "the Bit target has no `dar` cut sets: make them with `BitTarget::with_dar_bank`",
            ));
        }
        let net = t.net();
        let rank = self
            .completion_order
            .then(|| self.done.fetch_add(1, Ordering::SeqCst));
        let found = SCRATCH.with(|s| {
            let (eval, mffc, scratch) = &mut *s.borrow_mut();
            let d = dar::evaluate_set(net, w.root, self.params, t.dar_set(w.root), eval, mffc)?;
            Some(match d {
                DarDecision::Lit(lit) => {
                    let writes = t.mffc(w.root);
                    let gain = i64::try_from(writes.len()).unwrap_or(i64::MAX);
                    (BitRepl::DarLit { lit, writes }, gain)
                }
                DarDecision::Rwr(cand) => {
                    let mut writes = mffc_cone(net, scratch, w.root, &cand.support());
                    writes.sort_unstable();
                    let gain = i64::from(cand.gain());
                    (BitRepl::DarRwr { cand, writes }, gain)
                }
            })
        });
        Ok(found.map(|(r, g)| (r, Gain(rank.map_or(g, |k| -k)))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}

thread_local! {
    /// The scratch of the refactor decisions of the thread: the MFFC labels of the window walk and
    /// of the pricing (sized by the largest cone and support, never by the body) and the scratch
    /// of the claims' MFFC walk.
    static REF_SCRATCH: RefCell<(dar_refactor::Scratch, MffcScratch)> =
        RefCell::new((dar_refactor::Scratch::new(), MffcScratch::new()));
}

/// `Dar_ManRefactor` as a generator of the Bit target.
#[derive(Debug)]
pub struct DarRefactorGen {
    /// The options of the step.
    pub params: RefactorParams,
    /// Test-only: the decisions get the rank of their completion as their gain.
    pub completion_order: bool,
    /// Test-only: the sites are in id order, not by level (the switch that removes the
    /// departure (f)).
    pub sites_by_id: bool,
    done: AtomicI64,
}

impl DarRefactorGen {
    /// The generator for the options `params`.
    #[must_use]
    pub fn new(params: RefactorParams) -> DarRefactorGen {
        DarRefactorGen {
            params,
            completion_order: false,
            sites_by_id: false,
            done: AtomicI64::new(0),
        }
    }
}

impl<'a> Generator<BitTarget<'a>> for DarRefactorGen {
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
        Ok(t.dar_sites(self.sites_by_id))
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
        let rank = self
            .completion_order
            .then(|| self.done.fetch_add(1, Ordering::SeqCst));
        let found = REF_SCRATCH.with(|s| {
            let (sc, mffc) = &mut *s.borrow_mut();
            let d = dar_refactor::evaluate(net, w.root, self.params, sc)?;
            // the MFFC above the cut for the claims (the whole one for a constant) and the cone
            // the decision read: the walks that priced it, once more
            let mut writes = mffc_cone(net, mffc, w.root, &d.support());
            writes.sort_unstable();
            let cone = if d.is_const() {
                Vec::new()
            } else {
                d.cone(net, w.root)
            };
            let gain = d.gain;
            Some((
                BitRepl::DarRefactor {
                    cand: Box::new(d),
                    cone,
                    writes,
                },
                gain,
            ))
        });
        Ok(found.map(|(r, g)| (r, Gain(rank.map_or(g, |k| -k)))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}
