//! The Bit IR as a target of the generic rewrite driver (`sc_pass::rewrite`).
//!
//! [`BitTarget`] rewrites one module of a [`BitIr`]. A site is a gate (`NodeId`), a window is
//! the root with its cuts, enumerated for the sites of one wave from the current IR by the cut
//! layer ([`enumerate_nodes`], one call per wave over the cone of its sites, bounded by
//! [`BitCfg::depth`]), and its MFFC. A replacement is a literal. The layout is `Claims`: the
//! read set of a window is the leaves of its cut and the write set is the root with its MFFC.
//!
//! Splices do not edit the IR. A splice records the pair `(root, literal)`; at the end of the
//! round one [`BitIr::replace_uses_many`] redirects every use and one [`BitIr::kill_nodes`]
//! removes the freed nodes, so every window of a round, in any wave, reads the IR of the round
//! start and the sweep removes each node once. This is sound for the replacements the driver
//! hosts, which are node equivalences `t == r`: no live function changes at a splice.
//!
//! [`BitFold`] is the first generator, a constant fold over a cut: a root whose function over
//! one of its cuts is a constant is replaced by the constant. It is the skeleton that the
//! rewrite rules of the Bit optimisation plug into.
//!
//! Serial: the index of the readers (one pass over the module per round, `reads_of`), claim
//! resolution, the splice records and the end-of-round sweep. Parallel: the cone walk, the
//! cuts, the MFFC and the fold of every window (`sc_kernel::try_map`). Memory: the index (per
//! node, the reader list), plus the cuts, windows and replacements of one wave.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_kernel::try_map;
use sc_pass::rewrite::{
    Edits, Fail, Footprint, Gain, Generator, Layout, Priority, RoundCfg, Seeding, Step, Target,
    drive, run_round,
};

use crate::map::{Cut, enumerate_nodes};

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
    /// Whether the round tracks the dirty sites (builds the reader index after the sweep).
    pub track: bool,
}

impl Default for BitCfg {
    fn default() -> Self {
        BitCfg {
            k: 4,
            keep: 8,
            depth: 4,
            mffc_limit: 1024,
            levels: 2,
            track: true,
        }
    }
}

/// One site with what a rewrite reads: see the module.
#[derive(Debug)]
pub struct BitWindow {
    /// The root.
    pub root: NodeId,
    /// The cuts of the root without the trivial one.
    pub cuts: Vec<Cut>,
    /// The nodes freed when the root is replaced, ascending, the root included.
    pub mffc: Vec<NodeId>,
}

/// What a rewrite makes: the literal that takes the place of the root, and the cut that
/// proves it.
#[derive(Clone, Copy, Debug)]
pub struct BitRepl {
    /// The literal that takes the place of the root.
    pub lit: Lit,
    /// The cut over which the root equals the literal.
    pub cut: Cut,
}

/// What a splice records.
#[derive(Debug)]
pub struct BitSpliced {
    /// The root.
    pub root: NodeId,
    /// The gates that read the root at the start of the round.
    pub readers: Vec<NodeId>,
    /// The nodes freed.
    pub mffc: Vec<NodeId>,
    /// The nodes that lost a reader and stay: the fanins of the freed nodes outside the MFFC.
    pub fell: Vec<NodeId>,
}

/// One module of a [`BitIr`] as the target of a round.
pub struct BitTarget<'a> {
    ir: &'a mut BitIr,
    module: BModuleId,
    cfg: BitCfg,
    /// The live nodes of the module, ascending.
    nodes: Vec<NodeId>,
    /// For each of `nodes`: the gates that read it and the number of other reads.
    reads: Vec<(Vec<NodeId>, u32)>,
    fresh: bool,
    pending: Vec<(Lit, Lit)>,
    freed: Vec<u32>,
}

impl<'a> BitTarget<'a> {
    /// The target of `module` of `ir`.
    #[must_use]
    pub fn new(ir: &'a mut BitIr, module: BModuleId, cfg: BitCfg) -> BitTarget<'a> {
        BitTarget {
            ir,
            module,
            cfg,
            nodes: Vec::new(),
            reads: Vec::new(),
            fresh: false,
            pending: Vec::new(),
            freed: Vec::new(),
        }
    }

    /// The IR.
    #[must_use]
    pub fn ir(&self) -> &BitIr {
        self.ir
    }

    /// Builds the index of the readers from the IR as it is.
    fn refresh(&mut self) {
        self.nodes = self.ir.nodes_of(self.module);
        self.reads = self.ir.reads_of(&self.nodes);
        self.fresh = true;
    }

    fn at(&self, n: NodeId) -> Option<usize> {
        self.nodes.binary_search(&n).ok()
    }

    fn is_gate(&self, n: NodeId) -> bool {
        n.raw() != 0
            && self.ir.is_alive(n)
            && self.ir.node_module(n) == Some(self.module)
            && matches!(self.ir.node_kind(n), NodeKind::And | NodeKind::Xor)
    }

    /// The reads of `n`: the gates and the other reads.
    fn refs(&self, n: NodeId) -> u32 {
        self.at(n).map_or(0, |i| {
            u32::try_from(self.reads[i].0.len())
                .unwrap_or(u32::MAX)
                .saturating_add(self.reads[i].1)
        })
    }

    /// The gates of the cone of `root` up to `depth` levels, the root included.
    fn cone(&self, root: NodeId) -> Vec<NodeId> {
        let mut seen: Vec<NodeId> = vec![root];
        let mut frontier = vec![root];
        for _ in 0..self.cfg.depth {
            let mut next = Vec::new();
            for &n in &frontier {
                for l in self.ir.fanins(n) {
                    let f = l.node();
                    if self.is_gate(f) && !seen.contains(&f) {
                        seen.push(f);
                        next.push(f);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        seen
    }

    /// The MFFC of `root` on the reference counts of the round start, `None` above the limit.
    fn mffc(&self, root: NodeId) -> Option<Vec<NodeId>> {
        let mut local: BTreeMap<u32, u32> = BTreeMap::new();
        let mut out = vec![root];
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            for l in self.ir.fanins(n) {
                let f = l.node();
                if !self.is_gate(f) {
                    continue;
                }
                let c = local.entry(f.raw()).or_insert_with(|| self.refs(f));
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
}

impl Target for BitTarget<'_> {
    type Site = NodeId;
    type Window = BitWindow;
    type Replacement = BitRepl;
    type Spliced = BitSpliced;

    fn prepare(&mut self, _first: usize, sites: &[NodeId]) -> Result<Vec<Option<BitWindow>>, Fail> {
        // The cones of the sites of the wave, in parallel; the cuts of their union in one call
        // of the cut layer (parallel inside), so a node shared by two cones is cut once.
        let cones = try_map(sites, |_, &s| {
            Ok(if self.is_gate(s) {
                self.cone(s)
            } else {
                Vec::new()
            })
        })
        .map_err(|d| vec![d])?;
        let mut union: Vec<NodeId> = cones.into_iter().flatten().collect();
        union.sort_unstable();
        union.dedup();
        let cuts = enumerate_nodes(self.ir, self.module, &union, self.cfg.k, self.cfg.keep);
        let this = &*self;
        try_map(sites, |_, &root| {
            if !this.is_gate(root) {
                return Ok(None);
            }
            Ok(this.mffc(root).map(|mffc| BitWindow {
                root,
                cuts: cuts.mappable(root).to_vec(),
                mffc,
            }))
        })
        .map_err(|d| vec![d])
    }

    fn splice(&mut self, w: &BitWindow, r: BitRepl) -> Result<Option<BitSpliced>, Fail> {
        self.pending.push((Lit::new(w.root, false), r.lit));
        self.freed.extend(w.mffc.iter().map(|n| n.raw()));
        let readers = self
            .at(w.root)
            .map(|i| self.reads[i].0.clone())
            .unwrap_or_default();
        let mut fell: Vec<NodeId> = Vec::new();
        for &n in &w.mffc {
            for l in self.ir.fanins(n) {
                let f = l.node();
                if f.raw() != 0 && w.mffc.binary_search(&f).is_err() {
                    fell.push(f);
                }
            }
        }
        fell.sort_unstable();
        fell.dedup();
        Ok(Some(BitSpliced {
            root: w.root,
            readers,
            mffc: w.mffc.clone(),
            fell,
        }))
    }

    fn end_round(&mut self) -> Result<(), Fail> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let pairs = std::mem::take(&mut self.pending);
        self.ir.replace_uses_many(&pairs).map_err(|d| vec![d])?;
        let mut freed = std::mem::take(&mut self.freed);
        freed.sort_unstable();
        freed.dedup();
        let nodes: Vec<NodeId> = freed.into_iter().map(NodeId::new).collect();
        self.ir.kill_nodes(&nodes).map_err(|d| vec![d])?;
        self.fresh = false;
        if self.cfg.track {
            self.refresh();
        }
        Ok(())
    }

    fn edits(&self, s: &BitSpliced, into: &mut Edits) {
        into.rewired.extend(s.readers.iter().map(|n| n.raw()));
        into.fell.extend(s.fell.iter().map(|n| n.raw()));
    }

    fn readers(&self, node: u32, out: &mut Vec<u32>) {
        if let Some(i) = self.at(NodeId::new(node)) {
            out.extend(
                self.reads[i]
                    .0
                    .iter()
                    .filter(|&&r| self.ir.is_alive(r))
                    .map(|r| r.raw()),
            );
        }
    }

    fn site_of(&self, node: u32) -> Option<NodeId> {
        let n = NodeId::new(node);
        self.is_gate(n).then_some(n)
    }
}

/// The mask of the truth table of a cut of `size` leaves.
fn row_mask(size: u8) -> u64 {
    if size >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << size)) - 1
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
        dirty: Option<&[NodeId]>,
    ) -> Result<Vec<(NodeId, Priority)>, Fail> {
        if !t.fresh {
            t.refresh();
        }
        let mut sites: Vec<NodeId> = match dirty {
            None => t.nodes.iter().copied().filter(|&n| t.is_gate(n)).collect(),
            Some(d) => d.iter().copied().filter(|&n| t.is_gate(n)).collect(),
        };
        sites.sort_unstable();
        Ok(sites.into_iter().map(|s| (s, Priority(0))).collect())
    }

    fn rewrite(&self, w: &BitWindow) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        for c in &w.cuts {
            let mask = row_mask(c.size());
            let lit = match c.tt() & mask {
                0 => Lit::FALSE,
                x if x == mask => Lit::TRUE,
                _ => continue,
            };
            let gain = Gain(i64::try_from(w.mffc.len()).unwrap_or(i64::MAX));
            return Ok(Some((BitRepl { lit, cut: *c }, gain)));
        }
        Ok(None)
    }

    fn footprint(&self, w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        into.reads.extend(r.cut.leaves().iter().map(|n| n.raw()));
        into.writes.extend(w.mffc.iter().map(|n| n.raw()));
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
}

/// Folds the constants of every module of `ir` with [`BitFold`], round after round, the first
/// from every gate and each later one from the dirty sites of the one before, until a round
/// does nothing or `limit` rounds have run.
///
/// # Errors
/// The diagnostics of the first failing round.
pub fn fold_constants(
    ir: &mut BitIr,
    cfg: BitCfg,
    round: &RoundCfg,
    limit: u32,
    live: &Live,
) -> Result<FoldReport, Fail> {
    let mut rep = FoldReport::default();
    let g = BitFold { levels: cfg.levels };
    for m in ir.modules() {
        let mut t = BitTarget::new(ir, m, cfg);
        drive(
            limit,
            g.seeding(),
            |_, dirty| -> Result<Step<NodeId>, Fail> {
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
            },
        )?;
    }
    Ok(rep)
}
