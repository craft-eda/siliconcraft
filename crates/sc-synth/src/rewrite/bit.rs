//! The Bit IR as a target of the generic rewrite driver (`sc_pass::rewrite`).
//!
//! [`BitTarget`] rewrites one module of a [`BitIr`] on the stored body: it opens one session
//! ([`sc_logic::BitNet`], the stored rows with the reader lists and the table of the gates) and
//! every edit goes through the body's own `replace` in the serial apply step, so there is no
//! second edit path and no round-end sweep. Within a wave the edits apply in the order the
//! driver resolves the claims: gain descending, then site. The cascade of `replace` redirects
//! the readers, folds the gates that become constant or equal to another gate and frees the
//! nodes that lose their last reader. The reader index is the session's fanouts, kept true by
//! every edit, so nothing scans the module for readers. [`BitTarget::finish`] checks the loops
//! the edits may have made, writes the session back with one parallel commit and checks the
//! touched rows ([`BitIr::verify_rows`]).
//!
//! A site is an AND gate (its local id in the session; an XOR row is a leaf of the cuts, as in
//! every port over [`sc_logic::Storage`]) and a window is the root with its cuts. The window
//! holds no MFFC: a graph frees the MFFC above its cut (the walk stops at the leaves, as in
//! `Rwr_NodeRewrite`), so its size is the cut's; only a root that is constant over a cut has the
//! whole MFFC found, by [`BitFold`], because the literal frees all of it. The cuts of a root are
//! `sc_logic::cut::CutStore` cuts (mockturtle order) of a sparse store, made from the session as
//! it is when the wave is prepared: the nodes `depth` levels below the root are inputs, a fanin
//! of another region tag is a leaf (`Network::cut_tag`), so no cut crosses the boundary of an
//! arithmetic region, and the store holds the sets of the window only.
//!
//! A replacement ([`BitRepl`]) is an existing literal, or a decomposition graph over the leaves
//! of the window ([`BitGraph`]). A generator decides in
//! `Generator::rewrite`, which runs in parallel over the shared target and never writes it: it
//! prices new gates with [`price_graph`] (a per-call [`MffcScratch`] sized by the cone, and
//! `sc_logic::dec::count_new`). Gates are built only at the splice, by `sc_logic::dec::build`.
//!
//! The layout is `Claims` and nothing else. The read set of a window is the leaves of its cut or
//! graph; the write set is the root with its MFFC (bounded by the leaves for a graph). The target splices in place, so the claims are those of a wave and a site that loses
//! a claim is made again in a later wave of the round, until no site is left. The driver asks
//! [`Target::closes_cycle`] before a splice. The splice revalidates what the wave decided on
//! the session as it is then, each check a step of its own, and a check that fails drops the
//! site and writes nothing: the root is still a live site no role holds; every leaf of a graph
//! is alive (a constant reads none); no loop (the driver's check, just before); the gain of a graph is priced again with
//! the level rule and is still above 0.
//!
//! The next round is seeded from the dirty sites: the readers of the replaced root, every gate
//! whose operands the cascade set (`BitBody::touched_since` of a mark taken before the splice)
//! and the nodes that lost a reader, each with the levels above them that `BitCfg::levels`
//! says.
//!
//! [`BitFold`] is the first generator (a replacement by a literal), a constant fold over a cut: a root whose function over
//! one of its cuts is a constant is replaced by the constant. It is the skeleton that the
//! rewrite rules of the Bit optimisation plug into.
//!
//! A kept module is refused ([`BitTarget::open`], `SYN1714`): its interface is a boundary of the
//! hierarchy and no rewrite may change the function of its outputs by a replacement it does not
//! prove. [`fold_constants`] checks every module against `kept` before it opens the first, so a
//! refusal writes nothing.
//!
//! Serial: the open of the session (parallel inside, see `sc_bit::BitBody`), claim resolution,
//! the splices (inherently ordered: each edit changes what the next one reads), the loop check
//! of `finish` (bounded by the levels of the session) and the write-back (parallel inside).
//! The splice is edit-sized: the gates of one graph and one `replace`. Parallel: the cuts, MFFCs
//! and the decision of every window (`sc_kernel::try_map`). Memory: the session (per node of the
//! module, see `sc_bit::BitBody`), plus, for the windows of one wave, the sparse cut sets, the
//! replacements and one scratch of the width of its cone for each thread at work (at most
//! threads times the largest cone, plus one wave of windows); nothing is sized by the design.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Committed, NodeId};
use sc_kernel::try_map;
use sc_logic::algo::aigmffc::AigMffc;
use sc_logic::cut::{Cut, CutOrder, CutParams, CutStore};
use sc_logic::dar::{self, DarRwr};
#[cfg(any(test, feature = "testing"))]
use sc_logic::dar_cut::Cuts;
use sc_logic::dar_cut::{DarBank, Set as DarSet};
use sc_logic::dar_lib::Eval as DarEval;
use sc_logic::dar_refactor::{
    self, Decision as DarRefactorDecision, Scratch as DarRefactorScratch,
};
use sc_logic::dec;
use sc_logic::factor::DecGraph;
use sc_logic::refactor;
use sc_logic::resub;
use sc_logic::rwr::{Candidate, CutBank};
use sc_logic::window::{MffcScratch, mffc_cone};
use sc_logic::{
    AigOps, BitNet, Edit, Fanouts, KernelPar, LocalLit, Network, OpenReport, Reader, Storage,
};
use sc_pass::rewrite::{
    Edits, Fail, Footprint, Gain, Generator, Layout, Priority, RoundCfg, Seeding, Step, Target,
    drive, run_round,
};

use super::bit_loops::loops_from;
use crate::codes::SYN1714;

/// The settings of a Bit target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitCfg {
    /// The most leaves of a cut (2 to 6).
    pub k: u8,
    /// The cuts kept per node.
    pub keep: u16,
    /// The levels of the cone of a root that the cuts are enumerated over.
    pub depth: u32,
    /// The levels above an edit that the dirty walk covers.
    pub levels: u32,
}

impl Default for BitCfg {
    fn default() -> Self {
        BitCfg {
            k: 4,
            keep: 8,
            depth: 4,
            levels: 2,
        }
    }
}

/// One site with what a rewrite reads: see the module. Nodes are local ids of the session.
#[derive(Debug)]
pub struct BitWindow {
    /// The root.
    pub root: u32,
    /// The cuts of the root without the trivial one. The window holds nothing else: the nodes a
    /// replacement frees are found by the generator that makes it, bounded by the cut it uses
    /// ([`price_graph`]) or, for a constant, over the whole cone ([`BitTarget::mffc`]).
    pub cuts: Vec<Cut>,
}

/// What a rewrite makes: an existing literal, or a graph of new gates. Nothing is built while
/// the replacement is made: a graph is built at the splice ([`dec::build`], hashing, so a gate
/// that exists is reused).
#[derive(Clone, Debug)]
pub enum BitRepl {
    /// The literal that takes the place of the root, and the cut over which the root equals it.
    Lit {
        /// The literal that takes the place of the root.
        lit: LocalLit,
        /// The cut over which the root equals the literal.
        cut: Cut,
        /// The root and its whole MFFC, ascending, as the generator found it: a literal does not
        /// read the cone it frees, so no cut bounds it.
        writes: Vec<u32>,
    },
    /// A decomposition graph over `leaves` (and its complement), which takes the place of the
    /// root.
    Graph(BitGraph),
    /// The subgraph of the library of `rewrite` that `sc_logic::rwr::evaluate_in` chose, over the
    /// leaves of its cut, with the root and its MFFC above the leaves as the generator read them.
    Rwr {
        /// The decision of the port.
        cand: Candidate,
        /// The root and its MFFC above the leaves, ascending, as the decision priced it.
        writes: Vec<u32>,
    },
    /// A cut of the `dar` rewriting that is a constant or one other node: this literal replaces
    /// the root, which frees its whole MFFC.
    DarLit {
        /// The literal that takes the place of the root.
        lit: LocalLit,
        /// The root and its whole MFFC, ascending, as the generator found it.
        writes: Vec<u32>,
    },
    /// The subgraph of the library of `dc2` that `sc_logic::dar::evaluate_in` chose, over the
    /// leaves of its cut.
    DarRwr {
        /// The decision of the port.
        cand: DarRwr,
        /// The root and its MFFC above the leaves, ascending, as the decision priced it.
        writes: Vec<u32>,
    },
    /// The graph that `sc_logic::dar_refactor::evaluate` chose (the refactoring of `&dc2`), over
    /// the leaves of the cut of its window.
    DarRefactor {
        /// The decision of the port.
        cand: Box<DarRefactorDecision>,
        /// The nodes of the cone between the root and the leaves (what the decision read), ascending.
        cone: Vec<u32>,
        /// The root and its MFFC above the leaves (the whole one for a constant), ascending.
        writes: Vec<u32>,
    },
    /// The graph that `sc_logic::refactor::evaluate` chose, over the leaves of the reconvergence
    /// driven cut of the root.
    Refactor {
        /// The decision of the port.
        cand: refactor::Candidate,
        /// The cone between the root and the leaves, root included, ascending: what the
        /// decision read besides the leaves (empty for a constant, which reads nothing).
        cone: Vec<u32>,
        /// The root and its MFFC above the leaves (the whole MFFC for a constant), ascending.
        writes: Vec<u32>,
    },
    /// The graph that `sc_logic::resub::evaluate` chose, over the divisors of its window: the
    /// leaves of the reconvergence driven cut, the cone above it and the nodes outside the cone
    /// whose fanins are divisors already.
    Resub {
        /// The decision of the port.
        cand: resub::Candidate,
        /// The cone between the root and the leaves, root included, ascending: what the decision
        /// read besides the leaves and the divisors.
        cone: Vec<u32>,
        /// The root and its MFFC above the leaves (the whole MFFC for a constant), ascending.
        writes: Vec<u32>,
    },
}

/// A decomposition graph over nodes of the session, priced when it was made.
#[derive(Clone, Debug)]
pub struct BitGraph {
    /// The graph: its leaf `i` is `leaves[i]`.
    pub graph: DecGraph,
    /// The literals of the leaves of the graph.
    pub leaves: Vec<LocalLit>,
    /// Whether the root of the graph is complemented when it takes the place of the root.
    pub compl: bool,
    /// The root and its MFFC above the leaves, ascending, as priced: what the splice frees.
    pub writes: Vec<u32>,
}

/// The price of a graph on the session as it is: [`price_graph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphPrice {
    /// The nodes the replacement frees (the MFFC of the root above the leaves, root included).
    pub saved: i64,
    /// The nodes the graph adds.
    pub added: i64,
    /// The root and its MFFC above the leaves, ascending.
    pub writes: Vec<u32>,
}

impl GraphPrice {
    /// What the replacement gains: the nodes it frees minus the nodes it adds.
    #[must_use]
    pub fn gain(&self) -> i64 {
        self.saved - self.added
    }
}

/// The price of replacing `root` by `graph` over `leaves` on the session as it is: the MFFC
/// above the leaves (`scratch`, per thread; the walk stops at the leaves, as `Abc_NodeMffcLabelAig`
/// does for `Rwr_NodeRewrite`, so its size is the cut's and not the design's) and the gates the
/// graph adds (those that exist already cost nothing). `None` when the graph would add more gates
/// than it frees, when a gate would be the root, or when the level rule fails. Reads the session
/// only.
///
/// The level rule is stricter than the one of ABC. `Rwr_NodeRewrite` passes the required level
/// of the root (`Abc_ObjRequiredLevel`) to `Dec_GraphToNetworkCount` when it updates levels,
/// else infinity. We pass the level of the root: no gate of the graph is above it, so a
/// replacement never makes the root later. A session keeps no reverse levels, so it has no
/// required level to give. The design page names this departure.
#[must_use]
pub fn price_graph<N: Storage>(
    net: &N,
    scratch: &mut MffcScratch,
    root: u32,
    graph: &DecGraph,
    leaves: &[LocalLit],
) -> Option<GraphPrice> {
    let ids: Vec<u32> = leaves.iter().map(|l| l.node()).collect();
    let writes = mffc_cone(net, scratch, root, &ids);
    let saved = i64::try_from(writes.len()).unwrap_or(i64::MAX);
    let level_max = i64::from(net.level(root));
    let added = dec::count_new(net, scratch, root, graph, leaves, saved, level_max)?;
    Some(GraphPrice {
        saved,
        added,
        writes: {
            let mut w = writes;
            w.sort_unstable();
            w
        },
    })
}

impl BitRepl {
    /// The nodes the replacement reads, for the claims: the leaves of the cut of a literal, the
    /// leaves of a graph. The constant is left out.
    #[must_use]
    pub fn reads_of_repl(&self) -> Vec<u32> {
        match self {
            BitRepl::Lit { lit, cut, .. } => {
                let mut v = cut.leaves().to_vec();
                if lit.node() != 0 {
                    v.push(lit.node());
                }
                v
            }
            BitRepl::Graph(g) => g
                .leaves
                .iter()
                .map(|l| l.node())
                .filter(|&n| n != 0)
                .collect(),
            BitRepl::Rwr { cand, .. } => cand.support().into_iter().filter(|&n| n != 0).collect(),
            BitRepl::DarLit { lit, .. } => {
                if lit.node() == 0 {
                    Vec::new()
                } else {
                    vec![lit.node()]
                }
            }
            BitRepl::DarRwr { cand, .. } => {
                cand.support().into_iter().filter(|&n| n != 0).collect()
            }
            BitRepl::DarRefactor { cand, cone, .. } => {
                // a constant reads no leaf (`support` is empty)
                let mut v: Vec<u32> = cand.support().into_iter().filter(|&n| n != 0).collect();
                if !cand.is_const() {
                    v.extend_from_slice(cone);
                }
                v.sort_unstable();
                v.dedup();
                v
            }
            BitRepl::Refactor { cand, cone, .. } => {
                if cand.is_const() {
                    return Vec::new();
                }
                let mut v: Vec<u32> = cand.support().into_iter().filter(|&n| n != 0).collect();
                v.extend_from_slice(cone);
                v.sort_unstable();
                v.dedup();
                v
            }
            // the leaves of the cut, the divisors (inside the cone or not) and the cone
            BitRepl::Resub { cand, cone, .. } => {
                let mut v: Vec<u32> = cand.support().into_iter().filter(|&n| n != 0).collect();
                v.extend_from_slice(cone);
                v.sort_unstable();
                v.dedup();
                v
            }
        }
    }

    /// The nodes the new root reads, which a loop check and the alive check look at: the node of
    /// a literal (a constant reads none, so it can neither close a loop nor lose a leaf), the
    /// leaves of a graph.
    #[must_use]
    pub fn reads_of_root(&self) -> Vec<u32> {
        match self {
            BitRepl::Lit { lit, .. } | BitRepl::DarLit { lit, .. } => vec![lit.node()],
            BitRepl::Graph(g) => g.leaves.iter().map(|l| l.node()).collect(),
            BitRepl::Rwr { cand, .. } => cand.support(),
            BitRepl::DarRwr { cand, .. } => cand.support().to_vec(),
            // a constant reads no leaf: it can neither close a loop nor lose a leaf
            BitRepl::DarRefactor { cand, .. } => cand.support(),
            // a constant reads no leaf: it can neither close a loop nor lose a leaf
            BitRepl::Refactor { cand, .. } => {
                if cand.is_const() {
                    Vec::new()
                } else {
                    cand.support()
                }
            }
            BitRepl::Resub { cand, .. } => cand.support(),
        }
    }

    /// The nodes the splice frees: the root and its MFFC (the whole one for a literal, bounded by
    /// the leaves for a graph).
    #[must_use]
    pub fn writes_of_repl(&self) -> &[u32] {
        match self {
            BitRepl::Graph(g) => &g.writes,
            BitRepl::Lit { writes, .. }
            | BitRepl::Rwr { writes, .. }
            | BitRepl::DarLit { writes, .. }
            | BitRepl::DarRwr { writes, .. }
            | BitRepl::DarRefactor { writes, .. }
            | BitRepl::Refactor { writes, .. }
            | BitRepl::Resub { writes, .. } => writes,
        }
    }
}

/// What a splice records.
#[derive(Debug)]
pub struct BitSpliced {
    /// The root.
    pub root: u32,
    /// The gates whose operands the splice set, the cascade included, and the gates that read
    /// the root before it, ascending.
    pub rewired: Vec<u32>,
    /// The nodes the root's MFFC held when the splice priced it again, ascending.
    pub mffc: Vec<u32>,
    /// The nodes that lost a reader and stay: the fanins of the freed nodes outside the MFFC.
    pub fell: Vec<u32>,
    /// The gates the splice made, ascending (a graph; none for a literal).
    pub new: Vec<u32>,
    /// What the splice gained, priced again on the session at the splice.
    pub gain: i64,
}

/// The test-only faults of the splice of the Bit target, all off by default. Each skips one step
/// of the revalidation, so a test can show that the step is what keeps a stale decision out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each fault is its own independent switch of the tests"
)]
pub struct BitFaults {
    /// Step 2 is skipped: a leaf that an earlier splice freed is not noticed.
    pub skip_leaf_alive: bool,
    /// Step 4 is skipped: a replacement of the library is not priced again at the splice.
    pub skip_reprice: bool,
    /// Step 2 is skipped for the divisors of a `resub` decision only (the leaves of its cut are
    /// still asked): a divisor outside the cone that an earlier splice freed is not noticed.
    pub skip_divisor_alive: bool,
    /// The fanout limit of the port is not asked again at the splice of a `refactor` or `resub`
    /// decision (a test builds it; the text of a case cannot hold 1000 readers).
    pub skip_fanout_limit: bool,
    /// Step 4 of a `dar` rewrite prices the subgraph under the required level of the decision,
    /// not the one the session has now.
    pub dar_required_stale: bool,
}

/// One module of a [`BitIr`] as the target of a round: a session on the stored body.
pub struct BitTarget<'a> {
    net: BitNet<&'a mut BitIr>,
    module: BModuleId,
    cfg: BitCfg,
    opened: OpenReport,
    /// Whether a window holds the cuts of its root (a generator that makes its own cuts, as the
    /// `rewrite` port does, takes none).
    cuts: bool,
    /// The cut sets of every gate, for a generator that decides over them
    /// ([`BitTarget::with_cut_bank`]); kept up to date by the splices.
    bank: Option<CutBank>,
    /// What the splices of the wave left for the store: the nodes they took out of the table (the
    /// rewired gates among them) and the nodes they made, the build and the cascade of `replace`
    /// included ([`CutBank::refresh`], before the next wave).
    pending_gone: Vec<u32>,
    pending_new: Vec<u32>,
    faults: BitFaults,
    /// The cut sets of the `dar` rewriting ([`BitTarget::with_dar_bank`]).
    dar: Option<DarSets>,
    dar_eval: DarEval,
    dar_mffc: AigMffc,
    dar_refactor: DarRefactorScratch,
}

/// Where the decisions of the `dar` rewriting read their cut sets.
enum DarSets {
    /// The bank: sets made by level before the first wave and refreshed before each wave.
    Bank(DarBank),
    /// The sets of the serial loop, made at the visit of each root in `prepare` (a test-only
    /// choice: it removes the departure of the sets made before the wave).
    #[cfg(any(test, feature = "testing"))]
    Lazy {
        cuts: Cuts,
        counter: u32,
        recycle_every: u32,
    },
}

/// The refusal of a kept module.
fn refuse_kept(ir: &BitIr, module: BModuleId, kept: &[BModuleId]) -> Result<(), Fail> {
    if kept.contains(&module) {
        return Err(vec![Diagnostic::new(
            SYN1714,
            format!(
                "module `{}` is a kept module and the Bit target does not rewrite it",
                ir.module_name(module)
            ),
        )]);
    }
    Ok(())
}

impl<'a> BitTarget<'a> {
    /// Opens the session on `module` of `ir`. `kept` are the modules that are kept boundaries.
    ///
    /// # Errors
    /// `SYN1714` for a kept module; the errors of the open of the session.
    pub fn open(
        ir: &'a mut BitIr,
        module: BModuleId,
        cfg: BitCfg,
        kept: &[BModuleId],
    ) -> Result<BitTarget<'a>, Fail> {
        refuse_kept(ir, module, kept)?;
        let (net, opened) = BitNet::open(ir, module, &KernelPar).map_err(|d| vec![d])?;
        Ok(BitTarget::from_net(net, module, cfg, opened))
    }

    /// The target over a session that is open already (a pass that freezes nodes first).
    #[must_use]
    pub fn from_net(
        net: BitNet<&'a mut BitIr>,
        module: BModuleId,
        cfg: BitCfg,
        opened: OpenReport,
    ) -> BitTarget<'a> {
        BitTarget {
            net,
            module,
            cfg,
            opened,
            cuts: true,
            bank: None,
            pending_gone: Vec::new(),
            pending_new: Vec::new(),
            faults: BitFaults::default(),
            dar: None,
            dar_eval: DarEval::new(),
            dar_mffc: AigMffc::new(),
            dar_refactor: DarRefactorScratch::new(),
        }
    }

    /// The target with the `dar` cut sets of every gate made once in parallel by level and kept up
    /// to date by the refresh before each wave.
    ///
    /// # Errors
    /// The error of the parallel fill.
    pub fn with_dar_bank(mut self) -> Result<BitTarget<'a>, Fail> {
        self.dar = Some(DarSets::Bank(
            DarBank::fill(&self.net).map_err(|d| vec![d])?,
        ));
        Ok(self)
    }

    /// Test-only: the `dar` cut sets are made at the visit of each root, as the serial loop makes
    /// them, with its restart rule every `recycle_every` roots. Exact for waves of one root.
    #[must_use]
    #[cfg(any(test, feature = "testing"))]
    pub fn with_dar_lazy_sets(mut self, recycle_every: u32) -> BitTarget<'a> {
        self.dar = Some(DarSets::Lazy {
            cuts: Cuts::default(),
            counter: 0,
            recycle_every,
        });
        self
    }

    /// The `dar` cut set of `root`, when the target has them.
    #[must_use]
    pub fn dar_set(&self, root: u32) -> Option<&DarSet> {
        match self.dar.as_ref()? {
            DarSets::Bank(b) => b.get(root),
            #[cfg(any(test, feature = "testing"))]
            DarSets::Lazy { cuts, .. } => cuts.get(root),
        }
    }

    /// Whether the target has `dar` cut sets.
    #[must_use]
    pub fn has_dar_sets(&self) -> bool {
        self.dar.is_some()
    }

    /// The sites of a round of the `dar` rewriting: every gate that something reads, lowest level
    /// first and by id inside a level (the priority is the negated level at the start of the
    /// round). The scan is parallel in blocks of ids.
    #[must_use]
    pub fn dar_sites(&self, by_id: bool) -> Vec<(u32, Priority)> {
        let net = &self.net;
        let n = net.num_ids() as usize;
        let grain = sc_kernel::GRAIN;
        let parts: Vec<Vec<(u32, Priority)>> = sc_kernel::map_range(n.div_ceil(grain), |b| {
            (b * grain..((b + 1) * grain).min(n))
                .filter_map(|i| {
                    let id = u32::try_from(i).ok()?;
                    (id != 0 && net.cut_gate(id).is_some() && net.num_fanouts(id) > 0).then(|| {
                        let p = if by_id { 0 } else { -i64::from(net.level(id)) };
                        (id, Priority(p))
                    })
                })
                .collect()
        });
        parts.into_iter().flatten().collect()
    }

    /// The target whose windows hold no cuts: the generator makes its own over the session.
    #[must_use]
    pub fn without_cuts(mut self) -> BitTarget<'a> {
        self.cuts = false;
        self
    }

    /// The target with the cut sets of every gate of the session made once, in parallel by
    /// level ([`CutBank::fill`]), and kept up to date by each splice with the rule of the serial
    /// loop: the sets of the nodes the edit took out of the table are dropped and the nodes it
    /// made get theirs, in work the size of the edit.
    ///
    /// # Errors
    /// The error of the parallel fill.
    pub fn with_cut_bank(mut self) -> Result<BitTarget<'a>, Fail> {
        self.bank = Some(CutBank::fill(&self.net).map_err(|d| vec![d])?);
        Ok(self)
    }

    /// The cut sets of the session, when [`BitTarget::with_cut_bank`] made them.
    #[must_use]
    pub fn cut_bank(&self) -> Option<&CutBank> {
        self.bank.as_ref()
    }

    /// The target with test-only faults.
    #[must_use]
    pub fn with_faults(mut self, faults: BitFaults) -> BitTarget<'a> {
        self.faults = faults;
        self
    }

    /// Checks the loops the edits may have made (see [`BitTarget::finish`]) and gives back the
    /// session, for a caller that commits it itself (with a compaction).
    ///
    /// # Errors
    /// The `BIT0103` diagnostics of a loop, with nothing written.
    pub fn into_checked_net(self) -> Result<BitNet<&'a mut BitIr>, Fail> {
        let touched = self.net.body().touched_since(0);
        let loops = loops_from(&self.net, self.module, &touched);
        if loops.is_empty() {
            Ok(self.net)
        } else {
            Err(loops)
        }
    }

    /// The session.
    #[must_use]
    pub fn net(&self) -> &BitNet<&'a mut BitIr> {
        &self.net
    }

    /// What the open did to the duplicates and the gates with equal operands it found.
    #[must_use]
    pub fn opened(&self) -> OpenReport {
        self.opened
    }

    /// The session, to change: for the tests of the checks at commit.
    #[cfg(feature = "testing")]
    pub fn net_mut(&mut self) -> &mut BitNet<&'a mut BitIr> {
        &mut self.net
    }

    /// Checks the loops the edits may have made (a walk from every gate whose operands were
    /// set, bounded by the levels of the session), writes the session back with one parallel
    /// commit, then checks the touched rows ([`BitIr::verify_rows`]). The gates made in the
    /// session have no row before the commit and are not checked after it (the rules of the
    /// hosted generators make none). Returns what the commit wrote: the roles of the arithmetic
    /// regions that moved or were dropped are in it.
    ///
    /// # Errors
    /// The `BIT0103` diagnostics of a loop, with nothing written; the error of the commit; or
    /// the diagnostics of the check of the rows, after the commit (the caller, the runner of a
    /// pass, restores its input).
    pub fn finish(self) -> Result<Committed, Fail> {
        let touched = self.net.body().touched_since(0);
        let loops = loops_from(&self.net, self.module, &touched);
        if !loops.is_empty() {
            return Err(loops);
        }
        let rows: Vec<NodeId> = self
            .net
            .body()
            .touched_row_ids()
            .into_iter()
            .map(NodeId::new)
            .collect();
        let module = self.module;
        let (ir, committed) = self.net.commit_with(&KernelPar).map_err(|d| vec![d])?;
        let found = ir.verify_rows(module, &rows);
        if found.is_empty() {
            Ok(committed)
        } else {
            Err(found)
        }
    }

    /// Whether `n` is a live AND gate that a role does not hold: a root of a rewrite.
    #[must_use]
    pub fn is_site(&self, n: u32) -> bool {
        n != 0 && self.net.cut_gate(n).is_some() && !self.net.pinned(n)
    }

    /// Whether `n` is a root of the loop of the `rewrite` port: a live AND gate that
    /// `dec::skips_root` does not skip (a node that nothing reads and a role holds, a frozen node).
    /// A node that a role holds and something reads is a root: the role moves to the replacement.
    fn is_port_root(&self, n: u32) -> bool {
        n != 0 && self.net.cut_gate(n).is_some() && !dec::skips_root(&self.net, n)
    }

    /// The sites of a round of the `rewrite` port: every gate that something reads, in id order, all
    /// at one priority. The decision refuses what is no root (the cone of the port's own rules).
    #[must_use]
    pub fn port_sites(&self) -> Vec<(u32, Priority)> {
        (1..self.net.num_ids())
            .filter(|&n| self.net.cut_gate(n).is_some() && self.net.num_fanouts(n) > 0)
            .map(|n| (n, Priority(0)))
            .collect()
    }

    /// The reads of `n`: its readers, gates and slots, and one for a role that holds it.
    fn refs(&self, n: u32) -> usize {
        self.net.num_fanouts(n) + usize::from(self.net.pinned(n))
    }

    /// The live gates that read `n`, ascending.
    fn gate_readers(&self, n: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .net
            .fanouts(n)
            .iter()
            .filter_map(|r| match r {
                Reader::Gate(g) => Some(g),
                Reader::Out(_) => None,
            })
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The sites of a round: every site of the session, or those of `dirty`, all at one
    /// priority.
    #[must_use]
    pub fn sites(&self, dirty: Option<&[u32]>) -> Vec<(u32, Priority)> {
        let sites: Vec<u32> = match dirty {
            None => (1..self.net.num_ids())
                .filter(|&n| self.is_site(n))
                .collect(),
            Some(d) => d.iter().copied().filter(|&n| self.is_site(n)).collect(),
        };
        sites.into_iter().map(|s| (s, Priority(0))).collect()
    }

    /// The whole MFFC of `root` on the reference counts of the session as it is, ascending. Its
    /// size is the number of nodes a replacement of `root` by a literal frees, so the work is
    /// the work of that edit; a generator asks for it only for a root it will replace by a
    /// literal, never for a window.
    #[must_use]
    pub fn mffc(&self, root: u32) -> Vec<u32> {
        let net = &self.net;
        let mut local: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
        let mut out = vec![root];
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            let Some(g) = net.gate_of(n) else { continue };
            for l in g.fanins {
                let f = l.node();
                if f == 0 || net.gate_of(f).is_none() || net.pinned(f) {
                    continue;
                }
                let c = local.entry(f).or_insert_with(|| self.refs(f));
                *c = c.saturating_sub(1);
                if *c == 0 {
                    out.push(f);
                    stack.push(f);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether replacing `root` by something that reads `from` closes a loop: `root` is in the
    /// fanin cone of one of the nodes, so the readers of `root` would read their own fanin.
    /// Levels strictly fall along a fanin edge, so the walk follows only the nodes above the
    /// level of `root` and stops at the others, which cannot reach it: its cost is the part of
    /// the cones between the two levels, never the whole cone, and needs no cutoff. The cascade
    /// of `replace` does not end on a loop, so no replacement is made before this answers
    /// `false`. The visits go to the probes of the IR.
    ///
    /// The floor is sound because the levels of the session are exact before every splice:
    /// each edit goes through `replace` with `update_level`, which sets the level of every gate
    /// in the fanout of the change again (`update_level_int`), and a gate that the cascade merges
    /// into an equal one has the level of that gate (the same operands, so the same level).
    /// A gate is therefore strictly above its fanins, and a path from a leaf to `root` has
    /// strictly rising levels, so a node at or below the level of `root` cannot reach it.
    /// The rule that a graph is no deeper than the root is not needed for this; it keeps the
    /// depth from growing (see `price_graph`). `a_merge_in_the_cascade_keeps_the_levels_exact`
    /// tries a cascade that merges gates.
    fn closes_loop(&self, root: u32, from: &[u32]) -> bool {
        let floor = self.net.level(root);
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack: Vec<u32> = from.to_vec();
        let mut found = false;
        while let Some(n) = stack.pop() {
            if n == root {
                found = true;
                break;
            }
            if n == 0 || self.net.level(n) <= floor || !seen.insert(n) {
                continue;
            }
            if let Some(g) = self.net.gate_of(n) {
                stack.extend(g.fanins.iter().map(|l| l.node()));
            }
        }
        self.net.body().ir().note_visits(seen.len() as u64);
        found
    }

    /// Whether `n` is the constant or a live node.
    fn is_alive(&self, n: u32) -> bool {
        n == 0 || self.net.is_live(n)
    }

    /// Revalidation step 1: the root is a live site (not freed by an earlier splice, no role).
    fn splice_check_root(&self, root: u32, r: &BitRepl) -> bool {
        if matches!(
            r,
            BitRepl::Rwr { .. }
                | BitRepl::DarLit { .. }
                | BitRepl::DarRwr { .. }
                | BitRepl::DarRefactor { .. }
                | BitRepl::Refactor { .. }
                | BitRepl::Resub { .. }
        ) {
            self.is_port_root(root)
        } else {
            self.is_site(root)
        }
    }

    /// Revalidation step 2: every leaf of a graph, or the node of a literal, is alive. The leaves
    /// of the cut of a constant are not asked: the function of the root over them is constant
    /// whatever they became, because a replacement keeps the function of what it replaces.
    fn splice_check_alive(&self, r: &BitRepl) -> bool {
        if self.faults.skip_leaf_alive {
            return true;
        }
        if self.faults.skip_divisor_alive
            && let BitRepl::Resub { cand, .. } = r
        {
            return cand.cut().iter().all(|&n| self.is_alive(n));
        }
        r.reads_of_root().into_iter().all(|n| self.is_alive(n))
    }

    /// Revalidation step 4: the price of a graph on the session as it is, `None` when it no
    /// longer pays (gain not above 0) or the level rule or the root rule fails.
    fn reprice(&self, scratch: &mut MffcScratch, root: u32, g: &BitGraph) -> Option<GraphPrice> {
        price_graph(&self.net, scratch, root, &g.graph, &g.leaves).filter(|p| p.gain() > 0)
    }

    /// The step of the splice that is its own for each kind of replacement: the checks that need
    /// the session as it is, the price, the MFFC the splice frees and the build. `None` drops the
    /// decision. Writes only the gates the build makes.
    fn splice_arm(&mut self, root: u32, r: &BitRepl) -> Option<(Vec<u32>, i64, LocalLit)> {
        Some(match r {
            BitRepl::Lit { lit, .. } => {
                let lit = *lit;
                if lit.node() == root || (lit.node() != 0 && self.net.gate_of(lit.node()).is_none())
                {
                    return None;
                }
                (self.mffc(root), 0, lit)
            }
            BitRepl::Resub { cand, .. } => {
                // the divisors outside the cone the replacement frees, the level rule
                let bound = if cand.is_const() {
                    Vec::new()
                } else {
                    cand.cut().to_vec()
                };
                self.splice_priced(
                    root,
                    self.faults.skip_fanout_limit || resub::fanout_ok(&self.net, root),
                    (
                        cand.gain,
                        |net: &BitNet<&mut BitIr>, sc: &mut MffcScratch| cand.price(net, sc),
                    ),
                    |g| cand.accepts(g),
                    &bound,
                    |net| cand.build(net),
                )?
            }
            BitRepl::Graph(g) => {
                let mut scratch = MffcScratch::new();
                let p = self.reprice(&mut scratch, root, g)?;
                if self.net.num_fanouts(root) == 0 {
                    return None;
                }
                let prov = self.net.prov(root);
                let lit = dec::build(&mut self.net, &g.graph, &g.leaves, g.compl, prov);
                (p.writes.clone(), p.gain(), lit)
            }
            BitRepl::Rwr { cand, .. } => {
                // step 4: priced again on the session as it is (the level rule, the root rule)
                self.splice_priced(
                    root,
                    true,
                    (
                        cand.gain,
                        |net: &BitNet<&mut BitIr>, sc: &mut MffcScratch| cand.price(net, sc),
                    ),
                    |g| cand.accepts(g),
                    &cand.support(),
                    |net| cand.build(net),
                )?
            }
            BitRepl::DarLit { lit, .. } => {
                let lit = *lit;
                // the rule of the serial loop: the node is no other than the root and may take
                // the root over (that it is alive is step 2)
                if lit.node() == root || !dec::may_take_over(&self.net, root, lit.node()) {
                    return None;
                }
                (self.mffc(root), 0, lit)
            }
            BitRepl::DarRwr { cand, .. } => self.splice_dar(root, cand)?,
            BitRepl::DarRefactor { cand, .. } => self.splice_dar_refactor(root, cand)?,
            BitRepl::Refactor { cand, .. } => {
                // a constant frees the whole MFFC, a graph the MFFC above the leaves
                let bound = if cand.is_const() {
                    Vec::new()
                } else {
                    cand.support()
                };
                self.splice_priced(
                    root,
                    self.faults.skip_fanout_limit || refactor::fanout_ok(&self.net, root),
                    (
                        cand.gain,
                        |net: &BitNet<&mut BitIr>, sc: &mut MffcScratch| cand.price(net, sc),
                    ),
                    |g| cand.accepts(g),
                    &bound,
                    |net| cand.build(net),
                )?
            }
        })
    }

    /// The splice of a `dar` rewrite: step 4, the price of the subgraph on the session as it is
    /// (the required level it has now, the root rule), then the build. `None` drops the decision.
    fn splice_dar(&mut self, root: u32, cand: &DarRwr) -> Option<(Vec<u32>, i64, LocalLit)> {
        let mut eval = std::mem::take(&mut self.dar_eval);
        let mut mffc = std::mem::take(&mut self.dar_mffc);
        let required = if self.faults.dar_required_stale {
            cand.required()
        } else {
            dar::required_now(&self.net, root)
        };
        let gain = if self.faults.skip_reprice {
            Some(cand.gain())
        } else {
            cand.price(&self.net, &mut eval, &mut mffc, required)
                .map(|p| p.gain)
        };
        self.dar_mffc = mffc;
        let Some(gain) = gain.filter(|_| self.net.num_fanouts(root) != 0) else {
            self.dar_eval = eval;
            return None;
        };
        let mut scratch = MffcScratch::new();
        let mut writes = mffc_cone(&self.net, &mut scratch, root, &cand.support());
        writes.sort_unstable();
        let lit = cand.build(&mut self.net, &mut eval);
        self.dar_eval = eval;
        Some((writes, i64::from(gain), lit))
    }

    /// The splice of a `dar` refactor: step 4, the window made again on the session as it is by the
    /// same mark rule and priced under the required level it has now (`dar_refactor::price`),
    /// the gain rule of the decision, then the build over the leaves, through the steps every
    /// port shares (`splice_priced`). `None` drops the decision.
    ///
    /// No loop and no change of function: the graph is built over the leaves of the cut only
    /// (`reads_of_root`); every leaf is alive (step 2, `skip_leaf_alive` removes it); the driver
    /// asks `closes_cycle` before the splice, so no leaf reads the root (test
    /// `a_dar_refactor_through_a_leaf_that_reads_the_root_is_dropped_by_the_driver`, with the
    /// price bypassed by `skip_reprice`). The price guards the gain and the level: a window whose
    /// support an earlier edit changed is refused, so a stale gain is never taken.
    fn splice_dar_refactor(
        &mut self,
        root: u32,
        d: &DarRefactorDecision,
    ) -> Option<(Vec<u32>, i64, LocalLit)> {
        let required = if self.faults.dar_required_stale {
            d.required
        } else {
            dar_refactor::required_of(&self.net, root)
        };
        let mut sc = std::mem::take(&mut self.dar_refactor);
        let out = self.splice_priced(
            root,
            true,
            (d.gain, |net: &BitNet<&mut BitIr>, _: &mut MffcScratch| {
                dar_refactor::price(net, root, d, required, &mut sc).map(|p| p.0)
            }),
            |g| d.accepts(g),
            &d.support(),
            |net| dar_refactor::build(net, root, d),
        );
        self.dar_refactor = sc;
        out
    }

    /// The common steps of the splice of a port with its own pricing (`refactor`, `resub`): the
    /// fanout limit of the port, step 4 (the price on the session as it is, with the rule of the
    /// port; `skip_reprice` keeps the gain of the decision), the root still read, the MFFC above
    /// `bound` (the whole one for none) and the build. `None` drops the decision. `priced` is the
    /// gain of the decision and its pricing.
    fn splice_priced<P, A, B>(
        &mut self,
        root: u32,
        fanout_ok: bool,
        priced: (i64, P),
        accepts: A,
        bound: &[u32],
        build: B,
    ) -> Option<(Vec<u32>, i64, LocalLit)>
    where
        P: FnOnce(&BitNet<&'a mut BitIr>, &mut MffcScratch) -> Option<i64>,
        A: FnOnce(i64) -> bool,
        B: FnOnce(&mut BitNet<&'a mut BitIr>) -> LocalLit,
    {
        if !fanout_ok {
            return None;
        }
        let mut scratch = MffcScratch::new();
        let (decided, price) = priced;
        let gain = if self.faults.skip_reprice {
            decided
        } else {
            match price(&self.net, &mut scratch) {
                Some(g) if accepts(g) => g,
                _ => return None,
            }
        };
        if self.net.num_fanouts(root) == 0 {
            return None;
        }
        let mut mffc = mffc_cone(&self.net, &mut scratch, root, bound);
        mffc.sort_unstable();
        let lit = build(&mut self.net);
        Some((mffc, gain, lit))
    }

    /// The fanins of the nodes of `mffc` that are not in it, ascending.
    fn fell(&self, mffc: &[u32]) -> Vec<u32> {
        let mut fell: Vec<u32> = Vec::new();
        for &n in mffc {
            if let Some(g) = self.net.gate_of(n) {
                for l in g.fanins {
                    let f = l.node();
                    if f != 0 && mffc.binary_search(&f).is_err() {
                        fell.push(f);
                    }
                }
            }
        }
        fell.sort_unstable();
        fell.dedup();
        fell
    }
}

/// The mask of the truth table of a cut of `size` leaves.
fn row_mask(size: usize) -> u64 {
    if size >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << size)) - 1
    }
}

/// The cuts of `root` over the session, without the trivial one: the cuts of a sparse store of
/// the window, the nodes `depth` levels below the root its inputs (the constant has the empty
/// cut, an XOR row or a leaf is an input when the walk reaches it, and a fanin of another region
/// tag is a leaf).
fn window_cuts<N: Storage>(net: &N, root: u32, cfg: BitCfg) -> Vec<Cut> {
    let mut store = CutStore::sparse(CutParams {
        k: cfg.k,
        limit: usize::from(cfg.keep) + 1,
        order: CutOrder::Mockturtle,
    });
    store.set_constant(0);
    let mut seen: BTreeSet<u32> = BTreeSet::from([root]);
    let mut level = vec![root];
    for _ in 0..cfg.depth {
        let mut below = Vec::new();
        for &n in &level {
            if let Some((_, f)) = net.cut_gate(n) {
                for l in f {
                    let c = l.node();
                    if c != 0 && seen.insert(c) {
                        below.push(c);
                    }
                }
            }
        }
        level = below;
    }
    for &n in &level {
        if net.cut_gate(n).is_some() {
            store.set_input(n);
        }
    }
    store.compute_recursive_in(net, root);
    store
        .get(root)
        .unwrap_or_default()
        .iter()
        .filter(|c| !c.is_trivial(root))
        .copied()
        .collect()
}

impl Target for BitTarget<'_> {
    type Site = u32;
    type Window = BitWindow;
    type Replacement = BitRepl;
    type Spliced = BitSpliced;

    fn prepare(&mut self, _first: usize, sites: &[u32]) -> Result<Vec<Option<BitWindow>>, Fail> {
        // the sets the edits of the wave made stale, made again before the decisions of this one
        if let Some(bank) = &mut self.bank
            && !(self.pending_gone.is_empty() && self.pending_new.is_empty())
        {
            bank.refresh(&self.net, &self.pending_gone, &self.pending_new);
            self.pending_gone.clear();
            self.pending_new.clear();
        }
        if let Some(DarSets::Bank(bank)) = &mut self.dar
            && !(self.pending_gone.is_empty() && self.pending_new.is_empty())
        {
            bank.refresh(&self.net, &self.pending_gone, &self.pending_new);
            self.pending_gone.clear();
            self.pending_new.clear();
        }
        #[cfg(any(test, feature = "testing"))]
        if let Some(DarSets::Lazy {
            cuts,
            counter,
            recycle_every,
        }) = &mut self.dar
        {
            for &root in sites {
                if self.net.is_and(root) && !dec::skips_root(&self.net, root) {
                    dar::visit_lazy(cuts, &self.net, root, counter, *recycle_every);
                }
            }
        }
        if !self.cuts {
            // the generator decides over the store and refuses what is no root: one parallel map
            // for the wave, the one of its decisions
            return Ok(sites
                .iter()
                .map(|&root| {
                    Some(BitWindow {
                        root,
                        cuts: Vec::new(),
                    })
                })
                .collect());
        }
        let this = &*self;
        try_map(sites, |_, &root| {
            if !this.is_site(root) {
                return Ok(None);
            }
            Ok(Some(BitWindow {
                root,
                cuts: window_cuts(&this.net, root, this.cfg),
            }))
        })
        .map_err(|d| vec![d])
    }

    /// The splice of a replacement, each check of the revalidation its own step. A check that
    /// fails leaves the session as it is and gives `None`: a decision made on the network of the
    /// start of the wave is never applied when an earlier splice of the wave changed what it
    /// read.
    ///
    /// 1. the root is still a live site and no role holds it;
    /// 2. every leaf of a graph, every divisor of a `resub` decision and the node of a literal is
    ///    alive (a constant has none);
    /// 3. no loop: asked by the driver before the splice ([`Target::closes_cycle`]);
    /// 4. the gain of a graph is priced again on the session as it is, with the level rule, and
    ///    the site is dropped when it is no longer positive.
    ///
    /// The splice is serial and edit-sized: it builds the gates of the graph (at most the size
    /// of the cut's graph) and makes one `replace`, whose cascade is the size of what it changes.
    fn splice(&mut self, w: &BitWindow, r: BitRepl) -> Result<Option<BitSpliced>, Fail> {
        if !self.splice_check_root(w.root, &r) {
            return Ok(None);
        }
        if !self.splice_check_alive(&r) {
            return Ok(None);
        }
        let mark = self.net.body().touched_mark();
        let before = self.net.num_ids();
        let Some((mffc, gain, lit)) = self.splice_arm(w.root, &r) else {
            return Ok(None);
        };
        let mut rewired = self.gate_readers(w.root);
        let fell = self.fell(&mffc);
        if self.net.num_fanouts(w.root) == 0 {
            self.net.delete_node(w.root);
        } else {
            self.net.replace(w.root, lit, true);
        }
        // the gates the build and the cascade of `replace` made (a fresh XOR row of the cascade is
        // never logged as touched)
        let new: Vec<u32> = (before..self.net.num_ids()).collect();
        rewired.extend(self.net.body().touched_since(mark));
        rewired.sort_unstable();
        rewired.dedup();
        #[cfg(any(test, feature = "testing"))]
        if let Some(DarSets::Lazy { cuts, .. }) = &mut self.dar {
            cuts.forget_set(w.root);
        }
        if self.bank.is_some() || matches!(self.dar, Some(DarSets::Bank(_))) {
            // every gate whose operands the cascade set was taken out of the table (`replace`
            // logs it in `take_unhashed`, a frozen gate too), so `gone` names the rewired gates
            self.pending_gone.extend(self.net.take_unhashed());
            self.pending_new.extend(new.iter().copied());
        }
        Ok(Some(BitSpliced {
            root: w.root,
            rewired,
            mffc,
            fell,
            new,
            gain,
        }))
    }

    fn closes_cycle(&self, w: &BitWindow, r: &BitRepl) -> bool {
        self.closes_loop(w.root, &r.reads_of_root())
    }

    fn splices_in_place(&self) -> bool {
        true
    }

    fn edits(&self, s: &BitSpliced, into: &mut Edits) {
        into.new.extend(s.new.iter().copied());
        into.rewired.extend(s.rewired.iter().copied());
        into.fell.extend(s.fell.iter().copied());
    }

    fn readers(&self, node: u32, out: &mut Vec<u32>) {
        out.extend(
            self.net
                .fanouts(node)
                .iter()
                .filter_map(|r| match r {
                    Reader::Gate(g) => Some(g),
                    Reader::Out(_) => None,
                })
                .filter(|&g| self.net.gate_of(g).is_some()),
        );
    }

    fn site_of(&self, node: u32) -> Option<u32> {
        self.is_site(node).then_some(node)
    }
}

/// The constant fold over a cut: a root that is constant over one of its cuts is replaced by
/// the constant.
#[derive(Clone, Copy, Debug)]
pub struct BitFold {
    /// The levels above an edit that the dirty walk covers.
    pub levels: u32,
}

impl<'a> Generator<BitTarget<'a>> for BitFold {
    fn layout(&self) -> Layout {
        Layout::Claims
    }

    fn seeding(&self) -> Seeding {
        Seeding::DirtyAfterFirst
    }

    fn levels(&self) -> u32 {
        self.levels
    }

    fn seeds(
        &self,
        t: &mut BitTarget<'a>,
        dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Fail> {
        Ok(t.sites(dirty))
    }

    fn rewrite(
        &self,
        t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        for c in &w.cuts {
            let mask = row_mask(c.num_leaves());
            let lit = match c.truth() & mask {
                0 => LocalLit::FALSE,
                x if x == mask => LocalLit::TRUE,
                _ => continue,
            };
            // Only a root that is constant over a cut pays for its whole MFFC.
            let writes = t.mffc(w.root);
            let gain = Gain(i64::try_from(writes.len()).unwrap_or(i64::MAX));
            return Ok(Some((
                BitRepl::Lit {
                    lit,
                    cut: *c,
                    writes,
                },
                gain,
            )));
        }
        Ok(None)
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        // A literal does not read the cone it frees: the whole MFFC of the root goes. A graph
        // reads its leaves and frees the MFFC above its leaves.
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}

/// What [`fold_constants`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoldReport {
    /// The rounds that did something.
    pub rounds: u32,
    /// The splices over all rounds.
    pub spliced: usize,
    /// The windows dropped for a conflict of claims over all rounds.
    pub conflicts: usize,
    /// The gates with equal operands that the open of a session replaced by their value.
    pub ties: usize,
    /// The gates that the open of a session merged into the gate that had their key.
    pub merged: usize,
    /// The roles of arithmetic regions that a commit moved to the replacement of their node (a
    /// role that moves to a constant is counted here).
    pub roles_moved: u32,
    /// The roles of arithmetic regions that a commit dropped.
    pub roles_dropped: u32,
}

/// Folds the constants of every module of `ir` with [`BitFold`], round after round, the first
/// from every gate and each later one from the dirty sites of the one before, until a round
/// does nothing or `limit` rounds have run. Each module is one session, written back once.
///
/// # Errors
/// `SYN1714` for a module in `kept`, before any module is opened; the diagnostics of the first
/// failing round or commit.
pub fn fold_constants(
    ir: &mut BitIr,
    kept: &[BModuleId],
    cfg: BitCfg,
    round: &RoundCfg,
    limit: u32,
    live: &Live,
) -> Result<FoldReport, Fail> {
    let modules = ir.modules();
    for &m in &modules {
        refuse_kept(ir, m, kept)?;
    }
    let mut rep = FoldReport::default();
    let g = BitFold { levels: cfg.levels };
    for m in modules {
        let mut t = BitTarget::open(ir, m, cfg, kept)?;
        rep.ties += t.opened().ties as usize;
        rep.merged += t.opened().merged as usize;
        drive(limit, g.seeding(), |_, dirty| -> Result<Step<u32>, Fail> {
            let o = run_round(&mut t, &g, live, dirty, round)?;
            rep.spliced += o.spliced;
            rep.conflicts += o.conflicts;
            if o.spliced == 0 && o.conflicts == 0 {
                return Ok(Step::End {
                    stop: "fixpoint",
                    counted: false,
                });
            }
            rep.rounds += 1;
            Ok(Step::Go(o.dirty))
        })?;
        let c = t.finish()?;
        rep.roles_moved += c.moved;
        rep.roles_dropped += c.roles_dropped;
    }
    Ok(rep)
}
