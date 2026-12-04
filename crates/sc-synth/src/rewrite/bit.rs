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
//! every port over [`sc_logic::Storage`]), a window is the root with its cuts and its MFFC, and
//! a replacement is a literal. The cuts of a root are `sc_logic::cut::CutStore` cuts
//! (mockturtle order) of a sparse store, made from the session as it is when the wave is
//! prepared: the nodes `depth` levels below the root are inputs, a fanin of another region tag
//! is a leaf (`Network::cut_tag`), so no cut crosses the boundary of an arithmetic region, and
//! the store holds the sets of the window only. The layout is `Claims` and nothing else: the
//! read set of a window is the leaves of its cut and the write set is the root with its MFFC,
//! and the driver asks [`Target::closes_cycle`] before a splice. The windows of a wave are made
//! before its splices and proposed in parallel; a splice prices its window again on the session
//! as it is then (the root may be gone, because the cascade of an earlier splice of the wave
//! removed it, or its MFFC may be smaller) and applies it only if the root is still a site.
//!
//! The next round is seeded from the dirty sites: the readers of the replaced root, every gate
//! whose operands the cascade set (`BitBody::touched_since` of a mark taken before the splice)
//! and the nodes that lost a reader, each with the levels above them that `BitCfg::levels`
//! says.
//!
//! [`BitFold`] is the first generator, a constant fold over a cut: a root whose function over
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
//! Parallel: the cuts, MFFCs and the fold of every window (`sc_kernel::try_map`). Memory: the
//! session (per node of the module, see `sc_bit::BitBody`), plus the sparse cut sets, windows
//! and replacements of one wave; nothing is sized by the design.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Committed, NodeId};
use sc_kernel::try_map;
use sc_logic::cut::{Cut, CutOrder, CutParams, CutStore};
use sc_logic::{BitNet, Edit, Fanouts, KernelPar, LocalLit, Network, OpenReport, Reader, Storage};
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
    /// The most nodes of an MFFC; a root with a larger one is left as it is.
    pub mffc_limit: usize,
    /// The levels above an edit that the dirty walk covers.
    pub levels: u32,
}

impl Default for BitCfg {
    fn default() -> Self {
        BitCfg {
            k: 4,
            keep: 8,
            depth: 4,
            mffc_limit: 1024,
            levels: 2,
        }
    }
}

/// One site with what a rewrite reads: see the module. Nodes are local ids of the session.
#[derive(Debug)]
pub struct BitWindow {
    /// The root.
    pub root: u32,
    /// The cuts of the root without the trivial one.
    pub cuts: Vec<Cut>,
    /// The nodes freed when the root is replaced, ascending, the root included, as priced when
    /// the window was made.
    pub mffc: Vec<u32>,
}

/// What a rewrite makes: the literal that takes the place of the root, and the cut that
/// proves it.
#[derive(Clone, Copy, Debug)]
pub struct BitRepl {
    /// The literal that takes the place of the root.
    pub lit: LocalLit,
    /// The cut over which the root equals the literal.
    pub cut: Cut,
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
}

/// One module of a [`BitIr`] as the target of a round: a session on the stored body.
pub struct BitTarget<'a> {
    net: BitNet<&'a mut BitIr>,
    module: BModuleId,
    cfg: BitCfg,
    opened: OpenReport,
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
        Ok(BitTarget {
            net,
            module,
            cfg,
            opened,
        })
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

    /// Whether `n` is a live AND gate that a role does not hold.
    fn is_site(&self, n: u32) -> bool {
        n != 0 && self.net.cut_gate(n).is_some() && !self.net.pinned(n)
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

    /// The MFFC of `root` on the reference counts of the session as it is, `None` above the
    /// limit.
    fn mffc(&self, root: u32) -> Option<Vec<u32>> {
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
                    if out.len() > self.cfg.mffc_limit {
                        return None;
                    }
                    stack.push(f);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// Whether replacing `root` by `lit` closes a loop: `root` is in the fanin cone of the node
    /// of `lit`, so the readers of `root` would read their own fanin. Levels strictly fall along
    /// a fanin edge, so the walk follows only the nodes above the level of `root` and stops at
    /// the others, which cannot reach it: its cost is the part of the cone of `lit` between the
    /// two levels, never the whole cone, and needs no cutoff. The cascade of `replace` does not
    /// end on a loop, so no replacement is made before this answers `false`. The visits go to
    /// the probes of the IR.
    fn closes_loop(&self, root: u32, lit: LocalLit) -> bool {
        let floor = self.net.level(root);
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack = vec![lit.node()];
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
        let this = &*self;
        try_map(sites, |_, &root| {
            if !this.is_site(root) {
                return Ok(None);
            }
            Ok(this.mffc(root).map(|mffc| BitWindow {
                root,
                cuts: window_cuts(&this.net, root, this.cfg),
                mffc,
            }))
        })
        .map_err(|d| vec![d])
    }

    fn splice(&mut self, w: &BitWindow, r: BitRepl) -> Result<Option<BitSpliced>, Fail> {
        // Priced again on the session as it is: an earlier splice of the wave may have freed or
        // replaced the root, or shared a node of its cone.
        if !self.is_site(w.root) {
            return Ok(None);
        }
        let lit = r.lit;
        if lit.node() == w.root || (lit.node() != 0 && self.net.gate_of(lit.node()).is_none()) {
            return Ok(None);
        }
        let Some(mffc) = self.mffc(w.root) else {
            return Ok(None);
        };
        let mut rewired = self.gate_readers(w.root);
        let fell = self.fell(&mffc);
        let mark = self.net.body().touched_mark();
        if self.net.num_fanouts(w.root) == 0 {
            self.net.delete_node(w.root);
        } else {
            self.net.replace(w.root, lit, true);
        }
        rewired.extend(self.net.body().touched_since(mark));
        rewired.sort_unstable();
        rewired.dedup();
        Ok(Some(BitSpliced {
            root: w.root,
            rewired,
            mffc,
            fell,
        }))
    }

    fn closes_cycle(&self, w: &BitWindow, r: &BitRepl) -> bool {
        self.closes_loop(w.root, r.lit)
    }

    fn edits(&self, s: &BitSpliced, into: &mut Edits) {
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
        let sites: Vec<u32> = match dirty {
            None => (1..t.net.num_ids()).filter(|&n| t.is_site(n)).collect(),
            Some(d) => d.iter().copied().filter(|&n| t.is_site(n)).collect(),
        };
        Ok(sites.into_iter().map(|s| (s, Priority(0))).collect())
    }

    fn rewrite(&self, w: &BitWindow) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        for c in &w.cuts {
            let mask = row_mask(c.num_leaves());
            let lit = match c.truth() & mask {
                0 => LocalLit::FALSE,
                x if x == mask => LocalLit::TRUE,
                _ => continue,
            };
            let gain = Gain(i64::try_from(w.mffc.len()).unwrap_or(i64::MAX));
            return Ok(Some((BitRepl { lit, cut: *c }, gain)));
        }
        Ok(None)
    }

    fn footprint(&self, w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.cut.leaves().iter().copied());
        into.writes.extend(w.mffc.iter().copied());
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
