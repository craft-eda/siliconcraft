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
//! a value ([`Library`]); the network is [`crate::inc::IncAig`] and the cut store
//! [`crate::cut::CutStore`] instead of the ABC network and cut manager; the decomposition
//! graph is a small value type. The checks of ABC that assert internal invariants are tests
//! here. The pass reads and writes AIGs: a network with XOR gates is refused (ABC `strash`
//! makes three ANDs of an XOR; use [`crate::Xag::to_aig`] and [`crate::from_aig`]).

use std::sync::OnceLock;

use crate::cut::{CutParams, CutStore};
use crate::dec::{self, DecShape};
use crate::inc::IncAig;
use crate::net::{Kind, NetError, Xag};
use crate::network::{LocalLit, OutSlot};
use crate::prelude::*;
use crate::rwr_data::FOREST;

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

/// The options of [`rewrite`].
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

struct Best {
    gain: i64,
    graph: usize,
    leaves: [LocalLit; 4],
    compl: bool,
    class: u8,
}

struct Rw<'a, S: Storage> {
    aig: &'a mut S,
    cuts: CutStore,
    lib: &'a Library,
    params: RewriteParams,
    stats: RewriteStats,
}

impl<S: Storage> Rw<'_, S> {
    /// `Rwr_NodeRewrite`: the best cut and subgraph of `node`.
    fn best_for(&mut self, node: u32) -> Option<Best> {
        self.stats.considered += 1;
        let required = if self.params.update_level {
            self.aig.required_level(node)
        } else {
            i64::MAX
        };
        self.cuts.compute_recursive_in(&*self.aig, node);
        let list = self.cuts.get(node).unwrap_or_default();
        let mut best: Option<Best> = None;
        let mut gain_best = -1i64;
        for cut in list.iter().skip(1) {
            if cut.num_leaves() < 4 {
                continue;
            }
            let t = u16::try_from(cut.truth() & 0xFFFF).unwrap_or(0);
            let npn = self.lib.npn();
            let perm = npn.perm(t);
            let phase = npn.phase(t);
            let mut leaves = [LocalLit::FALSE; 4];
            let mut bad = false;
            for i in 0..4 {
                let id = cut.leaves()[usize::from(perm[i])];
                if !self.aig.is_live(id) {
                    bad = true;
                    break;
                }
                leaves[i] = LocalLit::new(id, phase & (1 << i) != 0);
            }
            if bad {
                self.stats.cuts_bad += 1;
                continue;
            }
            self.stats.cuts_good += 1;
            let single = leaves
                .iter()
                .filter(|l| self.aig.num_fanouts(l.node()) == 1)
                .count();
            if single > 2 {
                continue;
            }
            let ids: Vec<u32> = leaves.iter().map(|l| l.node()).collect();
            self.aig.next_trav();
            let saved = i64::from(self.aig.mffc_label(node, &ids));
            // `Rwr_CutEvaluate`
            let class = npn.class(t);
            let mut gain_cur = -1i64;
            let mut graph_best: Option<usize> = None;
            for (gi, g) in self.lib.subgraphs(class).iter().enumerate() {
                let Some(added) = dec::count_new(&*self.aig, node, g, &leaves, saved, required)
                else {
                    continue;
                };
                if gain_cur < saved - added {
                    gain_cur = saved - added;
                    graph_best = Some(gi);
                }
            }
            if let Some(gi) = graph_best.filter(|_| gain_best < gain_cur) {
                gain_best = gain_cur;
                best = Some(Best {
                    gain: gain_cur,
                    graph: gi,
                    leaves,
                    compl: phase & 16 != 0,
                    class,
                });
            }
        }
        best
    }

    fn run(&mut self) {
        let n_ids = self.aig.num_ids();
        for id in 0..n_ids {
            if !self.aig.is_and(id) {
                continue;
            }
            if self.aig.num_fanouts(id) > 1000 || dec::skips_root(&*self.aig, id) {
                continue;
            }
            let Some(best) = self.best_for(id) else {
                continue;
            };
            if !(best.gain > 0 || (best.gain == 0 && self.params.use_zeros)) {
                continue;
            }
            let lib = self.lib;
            let g = &lib.subgraphs(best.class)[best.graph];
            let prov = self.aig.prov(id);
            let new = dec::build(&mut *self.aig, g, &best.leaves, best.compl, prov);
            self.aig.replace(id, new, self.params.update_level);
            for gone in self.aig.take_unhashed() {
                self.cuts.forget(gone);
            }
            self.stats.rewritten += 1;
            self.stats.gained += u32::try_from(best.gain).unwrap_or(0);
        }
    }
}

/// Reads `x` into the mutable network with the ids of ABC: the constant, the inputs, the
/// outputs, then the AND nodes in the order of `x`.
///
/// The AND nodes keep the order of `x`, the nodes no output reads are left out: ABC hands the
/// result of a command on in the order its nodes were made (`Abc_AigCleanup` leaves gaps, no
/// walk from the outputs), so the next pass visits them in that order.
///
/// # Errors
///
/// A [`NetError`] when a live gate is an XOR gate: the node passes work on AIGs.
pub fn to_inc(x: &Xag) -> Result<IncAig, NetError> {
    let mut live = vec![false; x.num_nodes() as usize];
    for n in x.reachable() {
        live[n as usize] = true;
    }
    let n = x.num_inputs();
    let mut a = IncAig::new(n);
    // the outputs are made first, as ABC does (`Storage::abc_id`)
    let slots: Vec<OutSlot> = (0..x.outputs().len()).map(|_| a.add_output()).collect();
    let mut map: Vec<LocalLit> = vec![LocalLit::FALSE; x.num_nodes() as usize];
    // the constant 0 of the Xag is the constant object
    map[0] = LocalLit::FALSE;
    for i in 0..n {
        map[(1 + i) as usize] = a.input(i);
    }
    for (id, g) in x.gates() {
        if !live[id as usize] {
            continue;
        }
        if g.kind != Kind::And {
            return Err(NetError(
                "the node passes work on AIGs: the network has an XOR gate".to_owned(),
            ));
        }
        let f = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
        map[id as usize] = a.and(f(g.fanins[0]), f(g.fanins[1]));
    }
    for (slot, o) in slots.into_iter().zip(x.outputs()) {
        a.set_output(slot, map[o.node() as usize].not_if(o.is_compl()));
    }
    Ok(a)
}

/// Writes the network back as a hashed [`Xag`] of the nodes the outputs read.
#[must_use]
pub fn from_inc(a: &IncAig) -> Xag {
    let n = a.num_inputs();
    let mut x = Xag::new(n);
    let mut map: Vec<LocalLit> = vec![LocalLit::FALSE; a.num_ids() as usize];
    map[0] = LocalLit::FALSE;
    for i in 0..n {
        map[(1 + i) as usize] = x.input(i);
    }
    let conv = |map: &[LocalLit], l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
    for id in a.dfs() {
        if let Some(f) = a.fanins(id) {
            let (p, q) = (conv(&map, f[0]), conv(&map, f[1]));
            map[id as usize] = x.and(p, q);
        }
    }
    for k in 0..a.num_outputs() {
        let l = conv(&map, a.output(k));
        x.add_output(l);
    }
    x
}

/// Rewrites `x` (`Abc_NtkRewrite`): one pass over the nodes.
///
/// # Errors
/// A network with an XOR gate.
pub fn rewrite(x: &Xag, params: RewriteParams) -> Result<(Xag, RewriteStats), NetError> {
    let (aig, stats) = rewrite_net(to_inc(x)?, params);
    Ok((from_inc(&aig), stats))
}

/// [`rewrite`] on the network in memory, as ABC runs it: the nodes are visited in the order of
/// their ids, and the result has the ids of `Abc_NtkReassignIds` (the order a command hands to
/// the next one).
#[must_use]
pub fn rewrite_net(mut aig: IncAig, params: RewriteParams) -> (IncAig, RewriteStats) {
    let stats = rewrite_in(&mut aig, params);
    (aig, stats)
}

/// [`rewrite_net`] on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or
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
    let mut cuts = CutStore::new(CutParams::abc_rewrite());
    for i in 0..aig.num_inputs() {
        let node = aig.input_node(i);
        if aig.num_fanouts(node) > 0 {
            cuts.set_input(node);
        }
    }
    let mut rw = Rw {
        aig,
        cuts,
        lib: Library::get(),
        params,
        stats: RewriteStats::default(),
    };
    rw.run();
    rw.aig.renumber();
    rw.stats.cut_bytes = rw.cuts.footprint();
    rw.stats
}
