//! DAG-aware cut rewriting with the library of 4-input AIG subgraphs: a port of ABC `rewrite`.
//!
//! Source: ABC `src/base/abci/abcRewrite.c` (`Abc_NtkRewrite`, `Abc_NtkStartCutManForRewrite`),
//! `src/opt/rwr/rwrEva.c` (`Rwr_NodeRewrite`, `Rwr_CutEvaluate`), `rwrMan.c`, `rwrUtil.c`
//! (`Rwr_ManLoadFromArray`, `s_RwtAigSubgraphs`, here `rwr_data.rs`), `rwrDec.c`
//! (`Rwr_ManPreprocess`, `Rwr_TravCollect_rec`), `src/bool/dec/decAbc.c`
//! (`Dec_GraphToNetworkCount`, `Dec_GraphUpdateNetwork`, `Dec_GraphToNetwork`), `decGraph`
//! helpers in `dec.h`, `src/misc/extra/extraUtilMisc.c` (`Extra_Truth4VarNPN`,
//! `Extra_Permutations`, `Extra_TruthPermute`, `Extra_TruthPolarize`), all of `YosysHQ/abc` at
//! `6c5104934c90eb3cdef9ea063318f7588908a185`. The method is Mishchenko, Chatterjee and Brayton,
//! "DAG-aware AIG rewriting", DAC 2006.
//!
//! What the pass does. Each AND node, in id order and once, is looked at with its 4-leaf cuts
//! (the cuts after the trivial one, in the order of [`crate::cut::CutOrder::Abc`]). The
//! function of a cut is mapped to its NPN class with the transform of ABC's class table
//! ([`Npn4`], the first transform that `Extra_Truth4VarNPN` found, not the one of
//! [`crate::npn`]); the leaves are permuted and complemented by it; every stored subgraph of
//! the class is priced in the current network: a node of the subgraph that exists already costs
//! nothing unless it is in the maximum fanout-free cone (MFFC) of the root, which is freed by
//! the replacement; with `update_level` a subgraph may not put the root above its required
//! level. The first cut and subgraph with the best gain (strictly better than the ones before
//! it, and at least 0) is taken; it is built, the root is replaced (the fanouts that become
//! equal to other nodes are merged on the way) and the MFFC is deleted. A gain of 0 is taken
//! only with `use_zeros` (`rewrite -z`). Cuts with fewer than 4 leaves are not considered, and
//! neither are cuts with more than two leaves that have no other fanout, as in the source.
//!
//! Restructured against the source: the class table and the subgraph forest are built once in
//! a value ([`Library`]); the network is any [`crate::Storage`] and the cut store
//! [`crate::cut::CutStore`] instead of the ABC network and cut manager; the decomposition
//! graph is a small value type. The checks of ABC that assert internal invariants are tests
//! here. The pass works on AND gates; an XOR row of a session is a leaf of the cuts.

use std::sync::OnceLock;

use crate::cut::{CutParams, CutStore};
use crate::dec::{self, DecShape};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::rwr_data::FOREST;
use crate::window::MffcScratch;

/// The 24 permutations of 4 items in the order of `Extra_Permutations(4)`.
pub(crate) fn permutations4() -> [[u8; 4]; 24] {
    fn rec(res: &mut [[u8; 4]; 24], off: usize, n_fact: usize, n: usize, arr: &mut [u8; 4]) {
        if n == 1 {
            res[off][0] = arr[0];
            return;
        }
        let next = n_fact / n;
        let last = n - 1;
        for cur in 0..n {
            arr.swap(cur, last);
            let at = off + (n - 1 - cur) * next;
            for row in res.iter_mut().skip(at).take(next) {
                row[last] = arr[last];
            }
            rec(res, at, next, n - 1, arr);
            arr.swap(cur, last);
        }
    }
    let mut res = [[0u8; 4]; 24];
    let mut arr = [0, 1, 2, 3];
    rec(&mut res, 0, 24, 4, &mut arr);
    res
}

/// `Extra_TruthPolarize` for 4 variables: the variables of `pol` negated.
pub(crate) fn polarize(mut t: u32, pol: u32) -> u32 {
    const SIGNS: [u32; 4] = [0xAAAA_AAAA, 0xCCCC_CCCC, 0xF0F0_F0F0, 0xFF00_FF00];
    for (v, &s) in SIGNS.iter().enumerate() {
        if pol & (1 << v) != 0 {
            let c0 = (t & !s) << (1 << v);
            let c1 = (t & s) >> (1 << v);
            t = c0 | c1;
        }
    }
    t
}

/// `Extra_TruthPermute` for 4 variables (not reversed).
pub(crate) fn permute(t: u32, perm: [u8; 4]) -> u32 {
    let mut r = 0;
    for m in 0..16u32 {
        if t & (1 << m) != 0 {
            let mut p = 0;
            for (v, &pv) in perm.iter().enumerate() {
                if m & (1 << v) != 0 {
                    p |= 1u32 << pv;
                }
            }
            r |= 1 << p;
        }
    }
    r
}

/// The class table of ABC for 4-variable functions: canonical form, phase, permutation and
/// class number of each of the 65536 functions (`Extra_Truth4VarNPN`).
#[derive(Debug)]
pub struct Npn4 {
    canon: Vec<u16>,
    phase: Vec<u8>,
    perm: Vec<u8>,
    map: Vec<u8>,
    perms: [[u8; 4]; 24],
}

impl Npn4 {
    /// Builds the table, the same loops in the same order as `Extra_Truth4VarNPN`.
    #[must_use]
    pub fn new() -> Npn4 {
        let perms = permutations4();
        let mut canon = vec![0u16; 1 << 16];
        let mut phase = vec![0u8; 1 << 16];
        let mut perm = vec![0u8; 1 << 16];
        let mut map = vec![0u8; 1 << 16];
        let mut n_classes = 1u8;
        for t in 1u32..(1 << 15) {
            if canon[t as usize] != 0 {
                let c = canon[t as usize];
                let m = map[usize::from(c)];
                map[t as usize] = m;
                map[(!t & 0xFFFF) as usize] = m;
                continue;
            }
            map[t as usize] = n_classes;
            n_classes += 1;
            for base in [t, !t & 0xFFFF] {
                for i in 0..16u32 {
                    let ph = polarize(base, i);
                    for (k, p) in perms.iter().enumerate() {
                        let mut q = permute(ph, *p);
                        if canon[q as usize] == 0 {
                            canon[q as usize] = u16::try_from(t).unwrap_or(0);
                            phase[q as usize] = u8::try_from(i).unwrap_or(0);
                            perm[q as usize] = u8::try_from(k).unwrap_or(0);
                            q = !q & 0xFFFF;
                            canon[q as usize] = u16::try_from(t).unwrap_or(0);
                            phase[q as usize] = u8::try_from(i | 16).unwrap_or(0);
                            perm[q as usize] = u8::try_from(k).unwrap_or(0);
                        }
                    }
                }
            }
        }
        phase[0xFFFF] = 16;
        Npn4 {
            canon,
            phase,
            perm,
            map,
            perms,
        }
    }

    /// The canonical function of `f`.
    #[must_use]
    pub fn canonical(&self, f: u16) -> u16 {
        self.canon[usize::from(f)]
    }

    /// The class number of `f` (`pMap`); 0 to 221.
    #[must_use]
    pub fn class(&self, f: u16) -> u8 {
        self.map[usize::from(f)]
    }

    /// The phase of `f`: bit `i` negates leaf `i`, bit 4 negates the output.
    #[must_use]
    pub fn phase(&self, f: u16) -> u8 {
        self.phase[usize::from(f)]
    }

    /// The permutation of `f`: graph leaf `i` is cut leaf `perm[i]`.
    #[must_use]
    pub fn perm(&self, f: u16) -> [u8; 4] {
        self.perms[usize::from(self.perm[usize::from(f)])]
    }
}

impl Default for Npn4 {
    fn default() -> Npn4 {
        Npn4::new()
    }
}

/// An edge of a decomposition graph: node index (the first 4 are the leaves) and complement.
type Edge = (u8, bool);

/// A decomposition graph (`Dec_Graph_t`) over 4 leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graph {
    konst: bool,
    root: Edge,
    nodes: Vec<[Edge; 2]>,
}

impl DecShape for Graph {
    fn num_leaves(&self) -> usize {
        4
    }
    fn is_const(&self) -> bool {
        self.konst
    }
    fn root(&self) -> (usize, bool) {
        (usize::from(self.root.0), self.root.1)
    }
    fn num_and(&self) -> usize {
        self.nodes.len()
    }
    fn and_edges(&self, k: usize) -> [(usize, bool); 2] {
        let [a, b] = self.nodes[k];
        [(usize::from(a.0), a.1), (usize::from(b.0), b.1)]
    }
}

impl Graph {
    fn add_and(&mut self, a: Edge, b: Edge) -> Edge {
        self.nodes.push([a, b]);
        (u8::try_from(3 + self.nodes.len()).unwrap_or(u8::MAX), false)
    }

    /// `Dec_GraphAddNodeXor` of type 0: three AND nodes.
    fn add_xor(&mut self, a: Edge, b: Edge) -> Edge {
        let n0 = self.add_and((a.0, !a.1), b);
        let n1 = self.add_and(a, (b.0, !b.1));
        // `Dec_GraphAddNodeOr`: an AND of the complemented edges, the result complemented
        self.nodes.push([(n0.0, !n0.1), (n1.0, !n1.1)]);
        (u8::try_from(3 + self.nodes.len()).unwrap_or(u8::MAX), true)
    }

    /// The number of AND nodes.
    #[must_use]
    pub fn num_nodes(&self) -> usize {
        self.nodes.len()
    }

    /// The function over the 4 leaves (`Dec_GraphDeriveTruth`).
    #[must_use]
    pub fn truth(&self) -> u16 {
        const VARS: [u16; 4] = [0xAAAA, 0xCCCC, 0xF0F0, 0xFF00];
        if self.konst {
            return if self.root.1 { 0 } else { 0xFFFF };
        }
        let mut t: Vec<u16> = VARS.to_vec();
        for [a, b] in &self.nodes {
            let ta = if a.1 {
                !t[usize::from(a.0)]
            } else {
                t[usize::from(a.0)]
            };
            let tb = if b.1 {
                !t[usize::from(b.0)]
            } else {
                t[usize::from(b.0)]
            };
            t.push(ta & tb);
        }
        let r = t[usize::from(self.root.0)];
        if self.root.1 { !r } else { r }
    }
}

#[derive(Clone, Copy)]
struct FNode {
    truth: u16,
    used: bool,
    exor: bool,
    p0: (usize, bool),
    p1: (usize, bool),
}

/// The class table and the stored subgraphs of each class.
#[derive(Debug)]
pub struct Library {
    npn: Npn4,
    classes: Vec<Vec<Graph>>,
}

fn collect(forest: &[FNode], n: usize, memo: &mut [Option<Edge>], g: &mut Graph) -> Edge {
    if forest[n].used {
        return (u8::try_from(n - 1).unwrap_or(0), false);
    }
    if let Some(e) = memo[n] {
        return e;
    }
    let f = forest[n];
    let mut e0 = collect(forest, f.p0.0, memo, g);
    e0.1 ^= f.p0.1;
    let mut e1 = collect(forest, f.p1.0, memo, g);
    e1.1 ^= f.p1.1;
    let e = if f.exor {
        g.add_xor(e0, e1)
    } else {
        g.add_and(e0, e1)
    };
    memo[n] = Some(e);
    e
}

impl Library {
    /// Loads the forest (`Rwr_ManLoadFromArray`) and derives the graph of each stored
    /// subgraph (`Rwr_ManPreprocess`).
    #[must_use]
    pub fn new() -> Library {
        let npn = Npn4::new();
        let mut forest: Vec<FNode> = [0x0000u16, 0xAAAA, 0xCCCC, 0xF0F0, 0xFF00]
            .into_iter()
            .map(|truth| FNode {
                truth,
                used: true,
                exor: false,
                p0: (0, false),
                p1: (0, false),
            })
            .collect();
        for pair in FOREST.chunks(2) {
            let (e0, e1) = (usize::from(pair[0]), usize::from(pair[1]));
            if e0 == 0 && e1 == 0 {
                break;
            }
            let exor = e0 & 1 == 1;
            let e0 = e0 >> 1;
            let p0 = (e0 >> 1, e0 & 1 == 1);
            let p1 = (e1 >> 1, e1 & 1 == 1);
            let (t0, t1) = (forest[p0.0].truth, forest[p1.0].truth);
            let truth = if exor {
                t0 ^ t1
            } else {
                (if p0.1 { !t0 } else { t0 }) & (if p1.1 { !t1 } else { t1 })
            };
            forest.push(FNode {
                truth,
                used: false,
                exor,
                p0,
                p1,
            });
        }
        let mut classes: Vec<Vec<Graph>> = vec![Vec::new(); 222];
        for n in 5..forest.len() {
            let t = forest[n].truth;
            if t != npn.canonical(t) {
                continue;
            }
            let g = if t == 0 {
                Graph {
                    konst: true,
                    root: (0, true),
                    nodes: Vec::new(),
                }
            } else if t == 0x00FF {
                Graph {
                    konst: false,
                    root: (3, true),
                    nodes: Vec::new(),
                }
            } else {
                let mut g = Graph {
                    konst: false,
                    root: (0, false),
                    nodes: Vec::new(),
                };
                let mut memo = vec![None; forest.len()];
                let root = collect(&forest, n, &mut memo, &mut g);
                g.root = root;
                g
            };
            classes[usize::from(npn.class(t))].push(g);
        }
        Library { npn, classes }
    }

    /// The shared library (built on first use).
    #[must_use]
    pub fn get() -> &'static Library {
        static L: OnceLock<Library> = OnceLock::new();
        L.get_or_init(Library::new)
    }

    /// The class table.
    #[must_use]
    pub fn npn(&self) -> &Npn4 {
        &self.npn
    }

    /// The stored subgraphs of class number `class`, in the order of ABC.
    #[must_use]
    pub fn subgraphs(&self, class: u8) -> &[Graph] {
        &self.classes[usize::from(class)]
    }
}

impl Default for Library {
    fn default() -> Library {
        Library::new()
    }
}

/// The options of [`rewrite_in`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RewriteParams {
    /// Keep the levels: a replacement may not put a node above its required level (`-l`, on by
    /// default in ABC `rewrite`).
    pub update_level: bool,
    /// Take replacements without gain (`-z`).
    pub use_zeros: bool,
}

impl Default for RewriteParams {
    fn default() -> RewriteParams {
        RewriteParams {
            update_level: true,
            use_zeros: false,
        }
    }
}

/// The counts of a run (`Rwr_ManPrintStats`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RewriteStats {
    /// Nodes looked at.
    pub considered: u32,
    /// Nodes replaced.
    pub rewritten: u32,
    /// The sum of the gains of the replaced nodes.
    pub gained: u32,
    /// Cuts with a leaf that is no longer in the network.
    pub cuts_bad: u32,
    /// Cuts evaluated.
    pub cuts_good: u32,
    /// The bytes of the cut sets at the end of the run.
    pub cut_bytes: sc_bit::Bytes,
}

/// The replacement [`evaluate`] chose for a root: the library subgraph, over which leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The root to replace.
    pub root: u32,
    /// The gain in nodes.
    pub gain: i64,
    graph: usize,
    leaves: [LocalLit; 4],
    compl: bool,
    class: u8,
    update_level: bool,
    use_zeros: bool,
}

impl Candidate {
    /// The nodes the candidate reads: the leaves of its cut.
    #[must_use]
    pub fn support(&self) -> Vec<u32> {
        self.leaves.iter().map(|l| l.node()).collect()
    }

    /// Whether a gain of `gain` nodes is taken: positive, or zero with `use_zeros`.
    #[must_use]
    pub fn accepts(&self, gain: i64) -> bool {
        gain > 0 || (gain == 0 && self.use_zeros)
    }

    /// Builds the subgraph over the leaves of the candidate (hashed, so a gate that exists is
    /// reused) and gives the literal that takes the place of the root. The first half of
    /// [`apply`]; the caller replaces the root.
    pub fn build<S: Storage>(&self, aig: &mut S) -> LocalLit {
        let g = &Library::get().subgraphs(self.class)[self.graph];
        let prov = aig.prov(self.root);
        dec::build(aig, g, &self.leaves, self.compl, prov)
    }

    /// Whether the replacement keeps the levels (`replace` updates them).
    #[must_use]
    pub fn update_level(&self) -> bool {
        self.update_level
    }
}

/// The state of the evaluations that ABC keeps in the network and the manager: the cut store
/// (priority cuts kept from root to root, as `Rwr_Man` does), the MFFC labels and the counts. The
/// caller owns it and passes it by `&mut`; [`evaluate`] reads the network through `&S` only. The
/// serial loop uses one scratch for the whole run, so the cut store carries the cuts of the nodes
/// above a root from one root to the next, in the order of ABC.
pub struct Scratch {
    cuts: CutStore,
    mffc: MffcScratch,
    stats: RewriteStats,
}

impl Scratch {
    /// The scratch of a run: the cut store of ABC `rewrite` with the inputs that have readers
    /// as cut points.
    #[must_use]
    pub fn new<S: Storage>(aig: &S) -> Scratch {
        let mut cuts = CutStore::new(CutParams::abc_rewrite());
        for i in 0..aig.num_inputs() {
            let node = aig.input_node(i);
            if aig.num_fanouts(node) > 0 {
                cuts.set_input(node);
            }
        }
        Scratch {
            cuts,
            mffc: MffcScratch::new(),
            stats: RewriteStats::default(),
        }
    }

    /// The cut sets of `node` as the serial loop makes them: at the first visit, and kept after it.
    pub fn cut_set<S: Storage>(&mut self, aig: &S, node: u32) -> Option<&[crate::cut::Cut]> {
        self.cuts.compute_recursive_in(aig, node);
        self.cuts.get(node)
    }

    /// The bytes of the cut sets the walks of this scratch made (for the measurements).
    #[must_use]
    pub fn cut_bytes(&self) -> sc_bit::Bytes {
        self.cuts.footprint()
    }

    /// The counts so far (`considered`, `cuts_bad`, `cuts_good` come from the evaluations).
    #[must_use]
    pub fn stats(&self) -> RewriteStats {
        self.stats
    }

    /// Drops the cuts of nodes the last edit took out of the table (`Abc_AigAndDelete`).
    pub fn forget(&mut self, gone: u32) {
        self.cuts.forget(gone);
    }
}

/// `Rwr_NodeRewrite`: the best cut and subgraph of `root` when its gain is taken (positive, or
/// zero with `use_zeros`), or `None`. Reads the network only; everything it keeps is in `scratch`.
pub fn evaluate<S: Storage>(
    aig: &S,
    root: u32,
    params: RewriteParams,
    scratch: &mut Scratch,
) -> Option<Candidate> {
    if !is_root(aig, root) {
        return None;
    }
    // ABC's lazy cuts: made at the first visit, kept for the roots after it
    scratch.cuts.compute_recursive_in(aig, root);
    let Scratch { cuts, mffc, stats } = scratch;
    decide(aig, root, params, cuts, mffc, stats)
}

/// Whether `root` is a root of the loop: a live AND node, with at most 1000 readers
/// (`Abc_NodeRewrite`), that no guard skips.
fn is_root<S: Storage>(aig: &S, root: u32) -> bool {
    aig.is_and(root) && aig.num_fanouts(root) <= 1000 && !dec::skips_root(aig, root)
}

/// The cut sets of every node of a body, made once and read by every root: ABC's store of the
/// cut manager of `rewrite` (`Abc_NtkStartCutManForRewrite`, `src/base/abci/abcRewrite.c` lines
/// 219 and 220: 4 leaves, 250 cuts kept at a node), shared by the roots of a walk. The serial
/// loop makes the sets of a node at its first visit ([`Scratch`]); the bank makes them all
/// before the walk, in parallel by level ([`CutBank::fill`]), and is read-only while the
/// decisions of a wave are made ([`evaluate_in`]).
///
/// After the edits of a wave the bank follows the serial loop ([`CutBank::refresh`]): the sets of
/// the nodes out of the table of gates are dropped (`Abc_AigAndDelete`) and the sets that name
/// nodes the edits removed are made again from their fanins, as the lazy computation at the next
/// visit does (`Abc_NodeGetCutsRecursive`). The work follows the edits.
pub struct CutBank {
    cuts: CutStore,
}

impl CutBank {
    /// The sets of every gate of `aig`: the inputs and the XOR rows of a session get the cut of
    /// themselves, then the gates of each level are made in parallel from the sets of the levels
    /// below (a gate reads only fanins of a lower level) and stored in id order, so the bank does
    /// not depend on the thread count. Memory: one set for each gate (the work of the walk, as in
    /// the serial loop, which makes a set for each root it visits) and, while a level is made, the
    /// sets of that level.
    ///
    /// # Errors
    /// The error of the parallel map (none is raised by the cut computation itself).
    pub fn fill<S: Storage + Sync>(aig: &S) -> Result<CutBank, sc_api::diag::Diagnostic> {
        let mut cuts = CutStore::new(CutParams::abc_rewrite());
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        for id in 0..aig.num_ids() {
            if aig.cut_gate(id).is_some() {
                if aig.is_live(id) {
                    let l = aig.level(id) as usize;
                    if by_level.len() <= l {
                        by_level.resize_with(l + 1, Vec::new);
                    }
                    by_level[l].push(id);
                }
            } else if matches!(aig.obj(id), crate::storage::Obj::Input) {
                cuts.set_input(id);
            }
        }
        for ids in by_level {
            let made = sc_kernel::try_map(&ids, |_, &n| Ok(cuts.compute_set(aig, n)))?;
            for (&n, set) in ids.iter().zip(made) {
                if let Some((set, hits)) = set {
                    cuts.store(n, set, hits);
                }
            }
        }
        Ok(CutBank { cuts })
    }

    /// Follows the edits of a wave. `gone` are the nodes they took out of the table of gates (the
    /// nodes of `take_unhashed`) and `frontier` the gates whose operands they set or that they
    /// made (the readers of a replaced root, the gates the cascade rewired, the new gates).
    ///
    /// The serial loop makes the sets of a node at its visit, from the sets of its fanins after
    /// the earlier edits (`Abc_NodeGetCutsRecursive`), and drops those of the nodes out of the
    /// table (`Abc_AigAndDelete`). This does the same before the next wave: the sets of `gone` are
    /// dropped, and the gates of the frontier, the live nodes of `gone` and, from them upward, the
    /// readers of every gate whose set changed are made again from the sets of their fanins,
    /// level by level, the gates of a level in parallel. A set names a dead leaf only if it is in
    /// the closure of the frontier (a cut of a gate has a leaf of a fanin's cut, so the first
    /// gates that name a leaf are its readers), so afterwards every set is the one a fill of the
    /// body as it is would make. The work follows the edits: a gate is made again only if a set
    /// below it changed. Returns the number of gates made again.
    ///
    /// # Errors
    /// The error of the parallel map (none is raised by the cut computation itself).
    pub fn refresh<S: Storage + Sync>(
        &mut self,
        aig: &S,
        gone: &[u32],
        frontier: &[u32],
    ) -> Result<usize, sc_api::diag::Diagnostic> {
        use std::collections::{BTreeMap, BTreeSet};
        for &n in gone {
            self.cuts.forget(n);
        }
        let mut work: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for &n in frontier.iter().chain(gone) {
            if !aig.is_live(n) {
                continue;
            }
            if aig.cut_gate(n).is_some() {
                work.entry(aig.level(n)).or_default().insert(n);
            } else if matches!(aig.obj(n), crate::storage::Obj::Input) {
                // an XOR row of the session that left the table: a leaf again
                self.cuts.set_input(n);
            }
        }
        let mut redone = 0;
        while let Some((_, nodes)) = work.pop_first() {
            let ids: Vec<u32> = nodes.into_iter().collect();
            let made = sc_kernel::try_map(&ids, |_, &n| Ok(self.cuts.compute_set(aig, n)))?;
            for (&n, set) in ids.iter().zip(made) {
                let Some((set, hits)) = set else { continue };
                let changed = self.cuts.get(n) != Some(&set[..]);
                self.cuts.store(n, set, hits);
                redone += 1;
                if changed {
                    for r in aig.fanouts(n) {
                        if let crate::network::Reader::Gate(g) = r
                            && aig.cut_gate(g).is_some()
                            && aig.is_live(g)
                        {
                            work.entry(aig.level(g)).or_default().insert(g);
                        }
                    }
                }
            }
        }
        Ok(redone)
    }

    /// The sets of `node`, `None` when it has none.
    #[must_use]
    pub fn get(&self, node: u32) -> Option<&[crate::cut::Cut]> {
        self.cuts.get(node)
    }

    /// The bytes of the sets.
    #[must_use]
    pub fn footprint(&self) -> sc_bit::Bytes {
        self.cuts.footprint()
    }
}

/// [`evaluate`] over the sets of a [`CutBank`]: the same decision (one copy of
/// `Rwr_NodeRewrite`), reading the bank and the network only, so any number of roots can be
/// decided at once. `mffc` is the scratch of the caller's thread.
pub fn evaluate_in<S: Storage>(
    aig: &S,
    root: u32,
    params: RewriteParams,
    bank: &CutBank,
    mffc: &mut MffcScratch,
) -> Option<Candidate> {
    evaluate_in_counted(aig, root, params, bank, mffc, &mut RewriteStats::default())
}

/// [`evaluate_in`] that adds what the decision looked at to `stats` (`considered`, `cuts_bad`,
/// `cuts_good`), for the thread's own counts.
pub fn evaluate_in_counted<S: Storage>(
    aig: &S,
    root: u32,
    params: RewriteParams,
    bank: &CutBank,
    mffc: &mut MffcScratch,
    stats: &mut RewriteStats,
) -> Option<Candidate> {
    if !is_root(aig, root) {
        return None;
    }
    decide(aig, root, params, &bank.cuts, mffc, stats)
}

/// `Rwr_NodeRewrite` over the cut sets in `cuts`: the one copy of the decision.
fn decide<S: Storage>(
    aig: &S,
    root: u32,
    params: RewriteParams,
    cuts: &CutStore,
    mffc: &mut MffcScratch,
    stats: &mut RewriteStats,
) -> Option<Candidate> {
    let lib = Library::get();
    stats.considered += 1;
    let required = level_limit(aig, root, params.update_level);
    let list = cuts.get(root).unwrap_or_default();
    let mut best: Option<Candidate> = None;
    let mut gain_best = -1i64;
    for cut in list.iter().skip(1) {
        if cut.num_leaves() < 4 {
            continue;
        }
        let t = u16::try_from(cut.truth() & 0xFFFF).unwrap_or(0);
        let npn = lib.npn();
        let perm = npn.perm(t);
        let phase = npn.phase(t);
        let mut leaves = [LocalLit::FALSE; 4];
        let mut bad = false;
        for i in 0..4 {
            let id = cut.leaves()[usize::from(perm[i])];
            if !aig.is_live(id) {
                bad = true;
                break;
            }
            leaves[i] = LocalLit::new(id, phase & (1 << i) != 0);
        }
        if bad {
            stats.cuts_bad += 1;
            continue;
        }
        stats.cuts_good += 1;
        let single = leaves
            .iter()
            .filter(|l| aig.num_fanouts(l.node()) == 1)
            .count();
        if single > 2 {
            continue;
        }
        let ids: Vec<u32> = leaves.iter().map(|l| l.node()).collect();
        let saved = i64::from(mffc.label(aig, root, &ids));
        // `Rwr_CutEvaluate`
        let class = npn.class(t);
        let mut gain_cur = -1i64;
        let mut graph_best: Option<usize> = None;
        for (gi, g) in lib.subgraphs(class).iter().enumerate() {
            let Some(added) = dec::count_new(aig, mffc, root, g, &leaves, saved, required) else {
                continue;
            };
            if gain_cur < saved - added {
                gain_cur = saved - added;
                graph_best = Some(gi);
            }
        }
        if let Some(gi) = graph_best.filter(|_| gain_best < gain_cur) {
            gain_best = gain_cur;
            best = Some(Candidate {
                root,
                gain: gain_cur,
                graph: gi,
                leaves,
                compl: phase & 16 != 0,
                class,
                update_level: params.update_level,
                use_zeros: params.use_zeros,
            });
        }
    }
    best.filter(|b| b.gain > 0 || (b.gain == 0 && params.use_zeros))
}

/// The level the graph of a replacement of `root` may not be above.
fn level_limit<S: Storage>(aig: &S, root: u32, update_level: bool) -> i64 {
    if update_level {
        // `Abc_ObjRequiredLevel`: needs the reverse levels of the network
        aig.required_level(root)
    } else {
        i64::MAX
    }
}

/// The gain of `cand` on the network as it is now, or `None` when the root or a leaf is no longer
/// alive or the subgraph no longer fits (a gate would be the root, or would be above the required
/// level). The MFFC and the pricing are measured again; nothing is written to the network.
pub fn revalidate<S: Storage>(aig: &S, cand: &Candidate, scratch: &mut Scratch) -> Option<i64> {
    if !cand.alive(aig) {
        return None;
    }
    cand.price(aig, &mut scratch.mffc)
}

impl Candidate {
    /// Whether the root is a live AND node and every leaf is alive: the first step of
    /// [`revalidate`], for a caller that asks the two steps one by one.
    #[must_use]
    pub fn alive<S: Storage>(&self, aig: &S) -> bool {
        aig.is_live(self.root)
            && aig.is_and(self.root)
            && self.leaves.iter().all(|l| aig.is_live(l.node()))
    }

    /// The gain of the candidate on the network as it is now: the MFFC and the pricing measured
    /// again. `None` when the subgraph no longer fits (a gate would be the root, or would be above
    /// the level bound). The root and the leaves must be alive ([`Candidate::alive`]); nothing is
    /// written to the network.
    pub fn price<S: Storage>(&self, aig: &S, mffc: &mut MffcScratch) -> Option<i64> {
        let required = level_limit(aig, self.root, self.update_level);
        let ids: Vec<u32> = self.leaves.iter().map(|l| l.node()).collect();
        let saved = i64::from(mffc.label(aig, self.root, &ids));
        let g = &Library::get().subgraphs(self.class)[self.graph];
        let added = dec::count_new(aig, mffc, self.root, g, &self.leaves, saved, required)?;
        Some(saved - added)
    }
}

/// Builds the subgraph of the candidate over its leaves and replaces the root by it (the fanouts
/// that become equal to other nodes are merged on the way, the MFFC is deleted). The edit of
/// `Dec_GraphUpdateNetwork`, nothing else: the caller forgets the cuts of the nodes
/// `take_unhashed` returns.
pub fn apply<S: Storage>(aig: &mut S, cand: &Candidate) {
    let new = cand.build(aig);
    aig.replace(cand.root, new, cand.update_level);
}

/// `Abc_NtkRewrite` on the network in memory, as ABC runs it: the nodes are visited in the order of
/// their ids, and the result has the ids of `Abc_NtkReassignIds` (the order a command hands to
/// the next one).
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn rewrite_net(
    mut aig: crate::inc::IncAig,
    params: RewriteParams,
) -> (crate::inc::IncAig, RewriteStats) {
    let stats = rewrite_in(&mut aig, params);
    (aig, stats)
}

/// `Abc_NtkRewrite` on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or
/// on the session of a Bit IR module ([`crate::BitNet`]).
///
/// The walk over the ids is the loop of ABC and is inherently ordered: a replacement changes
/// what the nodes after it see. A node that nothing reads and a role holds is no root
/// ([`dec::skips_root`]). Cuts stay inside one region tag, gates are built in the tag and with
/// the origin of the root, and an XOR row of a session is a leaf of the cuts. On an `IncAig`
/// there are no roles, tags or XOR rows, so none of this changes its result.
pub fn rewrite_in<S: Storage>(aig: &mut S, params: RewriteParams) -> RewriteStats {
    // `Abc_AigCleanup`, the first step of the command
    aig.cleanup();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let mut scratch = Scratch::new(&*aig);
    let n_ids = aig.num_ids();
    for id in 0..n_ids {
        let Some(cand) = evaluate(&*aig, id, params, &mut scratch) else {
            continue;
        };
        apply(aig, &cand);
        for gone in aig.take_unhashed() {
            scratch.forget(gone);
        }
        scratch.stats.rewritten += 1;
        scratch.stats.gained += u32::try_from(cand.gain).unwrap_or(0);
    }
    aig.renumber();
    scratch.stats.cut_bytes = scratch.cuts.footprint();
    scratch.stats
}
