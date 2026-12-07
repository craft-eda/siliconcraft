//! ABC `resub`: resubstitution of each node by the divisors of its window, with truth tables.
//!
//! Source: ABC `src/base/abci/abcResub.c` (`Abc_NtkResubstitute`, `Abc_ManResubEval`,
//! `Abc_ManResubSimulate`, `Abc_ManResubDivsS`, `Abc_ManResubDivsD`, `Abc_ManResubDivs0`,
//! `Abc_ManResubDivs1`, `Abc_ManResubDivs12`, `Abc_ManResubDivs2`, `Abc_ManResubDivs3`, the
//! `Abc_ManResubQuit*` graph makers), the command in `src/base/abcc/abcResub.c`
//! (`Abc_CommandResubstitute`: `-K`, `-N`, `-M`, `-z`, `-l`) and `bool/dec/decAbc.c`
//! (`Dec_GraphToNetwork`, `Dec_GraphUpdateNetwork`), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! For each AND node, in id order and once: a reconvergence-driven cut of at most `K` leaves
//! ([`crate::cut::reconv_cut`]), the MFFC above it and the divisors ([`crate::window`]), the
//! truth tables of the divisors over the leaves, then the tries in the order of ABC: the constant,
//! one divisor, one gate of two unate divisors (`N >= 1`), a gate of three (`N >= 2`), two
//! gates (`N >= 2`) and three gates (`N >= 3`). The first function found is built and replaces
//! the node when it saves at least `min_saved` nodes. Divisors above the level that the node may
//! have (`update_level`) are not used.
//!
//! Restructured against the source: the simulation words are `u64` (the bits above `2^K` repeat
//! the pattern of the leaves, which gives the same decisions), the gate checks are written on
//! literals (a divisor with a polarity) instead of one branch for each combination of
//! complements, and the marks are epochs. The observability don't-cares (`-F`), the dump of
//! problems (`-P`, `-D`) and the statistics print are not ported; the care set of ABC is all
//! ones without `-F`. With `min_saved` 0 (`-z`) the result equals `min_saved` 1, because every
//! form that is found saves at least one node (the tries stop before they could save none).

use crate::cut::reconv_cut;
use crate::dec::{self, DecShape, build};
use crate::net::NetError;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::storage::Storage;
use crate::window::{
    DivLimits, Divisors, Marks, MffcScratch, collect_divisors, cone_between, mffc_cone,
};

/// `ABC_RS_DIV1_MAX`: the size of the simulation store, so the most divisors.
const DIV1_MAX: usize = 150;
/// `ABC_RS_DIV2_MAX`: the most pairs of divisors of one kind.
const DIV2_MAX: usize = 500;
/// The fanouts of a node with more fanouts than this are not divisors.
const DIV_FANOUT_STOP: usize = 100;
/// The nodes with more fanouts are skipped (`Abc_NtkResubstitute`).
const NODE_FANOUT_MAX: usize = 1000;
/// `ABC_INFINITY`: the required level without the level rule.
const INFINITY: i64 = 1_000_000_000;

/// The options of [`resub_in`]; the defaults are those of the ABC command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResubParams {
    /// The most leaves of the cut (`-K`, 4 to 16).
    pub cut_max: u32,
    /// The most nodes of the new function (`-N`, 0 to 3).
    pub steps_max: u32,
    /// The least number of saved nodes (`-M`; 0 with `-z`).
    pub min_saved: i64,
    /// Keep the levels (`-l` turns it off).
    pub update_level: bool,
}

impl Default for ResubParams {
    fn default() -> ResubParams {
        ResubParams {
            cut_max: 8,
            steps_max: 1,
            min_saved: 1,
            update_level: true,
        }
    }
}

impl ResubParams {
    /// The options of the recipe: `-K cut_max -N steps_max`.
    #[must_use]
    pub fn new(cut_max: u32, steps_max: u32) -> ResubParams {
        ResubParams {
            cut_max,
            steps_max,
            ..ResubParams::default()
        }
    }

    /// The same with `-z`.
    #[must_use]
    pub fn zeros(self) -> ResubParams {
        ResubParams {
            min_saved: 0,
            ..self
        }
    }

    /// The options checked against the ranges of `Abc_CommandResubstitute` (`-K` 4 to 16, `-N`
    /// 0 to 3). The one copy of the rule, used by the serial loop and the host.
    ///
    /// # Errors
    /// `cut_max` outside `4..=16` or `steps_max` above 3.
    pub fn completed(self) -> Result<ResubParams, NetError> {
        if !(4..=16).contains(&self.cut_max) || self.steps_max > 3 {
            return Err(NetError("resub: K is 4 to 16 and N is 0 to 3".to_owned()));
        }
        Ok(self)
    }
}

/// Whether `root` has few enough fanouts to be resubstituted (`Abc_NtkResubstitute`: more than
/// 1000 are skipped). The decision and the splice of the host both ask.
#[must_use]
pub fn fanout_ok<S: Storage>(aig: &S, root: u32) -> bool {
    aig.num_fanouts(root) <= NODE_FANOUT_MAX
}

/// The counts of a run (`Abc_ManResubPrint`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ResubStats {
    /// Nodes looked at.
    pub considered: u32,
    /// Nodes replaced.
    pub replaced: u32,
    /// The sum of the gains of the replaced nodes.
    pub gained: u32,
    /// Nodes found constant.
    pub constants: u32,
    /// Nodes found equal to a divisor.
    pub divisors: u32,
    /// One OR gate of two divisors.
    pub or1: u32,
    /// One AND gate of two divisors.
    pub and1: u32,
    /// An OR of three divisors.
    pub or2: u32,
    /// An AND of three divisors.
    pub and2: u32,
    /// A divisor in an OR with an AND of two.
    pub or_and: u32,
    /// A divisor in an AND with an OR of two.
    pub and_or: u32,
    /// An OR of two ANDs of two divisors.
    pub or_2ands: u32,
}

/// A divisor with a polarity: `idx` is its place in the divisor list.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct DLit {
    idx: usize,
    c: bool,
}

impl DLit {
    fn not(self) -> DLit {
        DLit {
            idx: self.idx,
            c: !self.c,
        }
    }
}

/// An edge of the graph: a node (the leaves first) and a complement.
type Edge = (usize, bool);

/// `Dec_Graph_t`: leaves (nodes of the network) and AND nodes over them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Graph {
    konst: bool,
    leaves: Vec<u32>,
    nodes: Vec<[Edge; 2]>,
    root: Edge,
}

impl Graph {
    fn constant(one: bool) -> Graph {
        Graph {
            konst: true,
            leaves: Vec::new(),
            nodes: Vec::new(),
            root: (0, !one),
        }
    }

    fn and(&mut self, a: Edge, b: Edge) -> Edge {
        self.nodes.push([a, b]);
        (self.leaves.len() + self.nodes.len() - 1, false)
    }

    /// `Dec_GraphAddNodeOr`: an AND of the complements, complemented.
    fn or(&mut self, a: Edge, b: Edge) -> Edge {
        self.nodes.push([(a.0, !a.1), (b.0, !b.1)]);
        (self.leaves.len() + self.nodes.len() - 1, true)
    }

    fn gate(&mut self, a: Edge, b: Edge, or: bool) -> Edge {
        if or { self.or(a, b) } else { self.and(a, b) }
    }
}

impl DecShape for Graph {
    fn num_leaves(&self) -> usize {
        self.leaves.len()
    }

    fn is_const(&self) -> bool {
        self.konst
    }

    fn root(&self) -> Edge {
        self.root
    }

    fn num_and(&self) -> usize {
        self.nodes.len()
    }

    fn and_edges(&self, k: usize) -> [Edge; 2] {
        self.nodes[k]
    }
}

/// The state of one evaluation (`Abc_ManRes_t`).
struct Eval<'a, S: Storage> {
    aig: &'a S,
    divs: Divisors,
    nw: usize,
    /// The simulation of every divisor and the MFFC, normalised to a zero in bit 0.
    sims: Vec<u64>,
    /// The bit 0 of the node before the normalisation (`fPhase`).
    phase: Vec<bool>,
    root: usize,
    n_mffc: i64,
    required: i64,
    up1: Vec<DLit>,
    un1: Vec<DLit>,
    b1: Vec<DLit>,
    up2: Vec<[DLit; 2]>,
    un2: Vec<[DLit; 2]>,
    stats: &'a mut ResubStats,
}

fn mask(c: bool) -> u64 {
    if c { u64::MAX } else { 0 }
}

impl<S: Storage> Eval<'_, S> {
    fn word(&self, idx: usize, w: usize) -> u64 {
        self.sims[idx * self.nw + w]
    }

    fn lw(&self, l: DLit, w: usize) -> u64 {
        self.word(l.idx, w) ^ mask(l.c)
    }

    fn r(&self, w: usize) -> u64 {
        self.word(self.root, w)
    }

    fn all(&self, f: impl Fn(usize) -> bool) -> bool {
        (0..self.nw).all(f)
    }

    /// The function of a pair as `Abc_ManResubDivs2` and `Divs3` read it: the AND of the two
    /// literals, except that two complemented literals stand for the OR of the divisors.
    fn pair(&self, p: [DLit; 2], w: usize) -> u64 {
        if p[0].c && p[1].c {
            self.word(p[0].idx, w) | self.word(p[1].idx, w)
        } else {
            self.lw(p[0], w) & self.lw(p[1], w)
        }
    }

    fn level(&self, l: DLit) -> u32 {
        self.aig.level(self.divs.nodes[l.idx])
    }

    fn edge(&self, i: usize, l: DLit) -> Edge {
        (i, self.phase[l.idx] ^ l.c)
    }

    fn reg(&self, i: usize, l: DLit) -> Edge {
        (i, self.phase[l.idx])
    }

    fn start(&self, lits: &[DLit]) -> Graph {
        Graph {
            konst: false,
            leaves: lits.iter().map(|l| self.divs.nodes[l.idx]).collect(),
            nodes: Vec::new(),
            root: (0, false),
        }
    }

    /// The end of the `Abc_ManResubQuit*` makers: the root phase complements the graph.
    fn finish(&self, mut g: Graph, root: Edge) -> Graph {
        g.root = root;
        if self.phase[self.root] {
            g.root.1 = !g.root.1;
        }
        g
    }

    fn simulate(&mut self, n_leaves: usize) {
        // The variable words of the leaves: leaf `j < 6` is the pattern of the variable, a
        // higher leaf is all ones in the words whose index has bit `j - 6` set.
        const VARS: [u64; 6] = [
            0xAAAA_AAAA_AAAA_AAAA,
            0xCCCC_CCCC_CCCC_CCCC,
            0xF0F0_F0F0_F0F0_F0F0,
            0xFF00_FF00_FF00_FF00,
            0xFFFF_0000_FFFF_0000,
            0xFFFF_FFFF_0000_0000,
        ];
        let total = self.divs.nodes.len();
        let nw = self.nw;
        self.sims = vec![0; total * nw];
        // The divisors by node number, sorted: the position of a fanin (a window of at most
        // the store of the divisors, never an array of the network).
        let mut pos: Vec<(u32, usize)> = self
            .divs
            .nodes
            .iter()
            .enumerate()
            .map(|(j, &n)| (n, j))
            .collect();
        pos.sort_unstable();
        let find = |n: u32| {
            pos.binary_search_by_key(&n, |&(id, _)| id)
                .map(|i| pos[i].1)
        };
        #[allow(clippy::needless_range_loop)] // `j` also indexes `VARS`, `sims` and the leaf test
        for j in 0..total {
            let n = self.divs.nodes[j];
            if j < n_leaves {
                for w in 0..nw {
                    self.sims[j * nw + w] = if j < 6 {
                        VARS[j]
                    } else if (w >> (j - 6)) & 1 == 1 {
                        u64::MAX
                    } else {
                        0
                    };
                }
                continue;
            }
            let f = self.aig.and_fanins(n).unwrap_or([LocalLit::FALSE; 2]);
            let at = |l: LocalLit| {
                find(l.node()).unwrap_or_else(|_| {
                    panic!("{n} {f:?} nodes {:?} leaves {n_leaves}", self.divs.nodes)
                })
            };
            let (a, b) = (at(f[0]), at(f[1]));
            for w in 0..nw {
                self.sims[j * nw + w] = (self.sims[a * nw + w] ^ mask(f[0].is_compl()))
                    & (self.sims[b * nw + w] ^ mask(f[1].is_compl()));
            }
        }
        // normalise
        self.phase = vec![false; total];
        for j in 0..total {
            let ph = self.sims[j * nw] & 1 == 1;
            self.phase[j] = ph;
            if ph {
                for w in 0..nw {
                    self.sims[j * nw + w] = !self.sims[j * nw + w];
                }
            }
        }
    }

    /// `Abc_ManResubQuit`.
    fn quit(&self) -> Option<Graph> {
        if !self.all(|w| self.r(w) == 0) {
            return None;
        }
        Some(Graph::constant(self.phase[self.root]))
    }

    /// `Abc_ManResubDivs0`.
    fn divs0(&self) -> Option<Graph> {
        for j in 0..self.divs.count {
            if self.all(|w| self.word(j, w) == self.r(w)) {
                let l = DLit { idx: j, c: false };
                let mut g = self.start(&[l]);
                let e = self.edge(0, l);
                g.root = e;
                return Some(self.finish(g, e));
            }
        }
        None
    }

    /// `Abc_ManResubDivsS`.
    fn divs_s(&mut self) {
        self.up1.clear();
        self.un1.clear();
        self.b1.clear();
        for j in 0..self.divs.count {
            let d = DLit { idx: j, c: false };
            if i64::from(self.level(d)) > self.required - 1 {
                continue;
            }
            if self.all(|w| self.lw(d, w) & !self.r(w) == 0) {
                self.up1.push(d);
                continue;
            }
            if self.all(|w| self.lw(d.not(), w) & !self.r(w) == 0) {
                self.up1.push(d.not());
                continue;
            }
            if self.all(|w| !self.lw(d, w) & self.r(w) == 0) {
                self.un1.push(d);
                continue;
            }
            if self.all(|w| self.lw(d, w) & self.r(w) == 0) {
                self.un1.push(d.not());
                continue;
            }
            self.b1.push(d);
        }
    }

    /// `Abc_ManResubDivsD`.
    fn divs_d(&mut self) {
        self.up2.clear();
        self.un2.clear();
        let b = self.b1.clone();
        let lim = self.required - 2;
        for (i, &o0) in b.iter().enumerate() {
            if i64::from(self.level(o0)) > lim {
                continue;
            }
            for &o1 in &b[i + 1..] {
                if i64::from(self.level(o1)) > lim {
                    continue;
                }
                let (d0, d1) = (o0.idx, o1.idx);
                let wd = |s: &Eval<'_, S>, x: usize, w: usize| s.word(x, w);
                if self.up2.len() < DIV2_MAX {
                    let nr = |s: &Eval<'_, S>, w: usize| !s.r(w);
                    if self.all(|w| wd(self, d0, w) & wd(self, d1, w) & nr(self, w) == 0) {
                        self.up2.push([o0, o1]);
                    }
                    if self.all(|w| !wd(self, d0, w) & wd(self, d1, w) & nr(self, w) == 0) {
                        self.up2.push([o0.not(), o1]);
                    }
                    if self.all(|w| wd(self, d0, w) & !wd(self, d1, w) & nr(self, w) == 0) {
                        self.up2.push([o0, o1.not()]);
                    }
                    if self.all(|w| (wd(self, d0, w) | wd(self, d1, w)) & nr(self, w) == 0) {
                        self.up2.push([o0.not(), o1.not()]);
                    }
                }
                if self.un2.len() < DIV2_MAX {
                    if self.all(|w| !(wd(self, d0, w) & wd(self, d1, w)) & self.r(w) == 0) {
                        self.un2.push([o0, o1]);
                    }
                    if self.all(|w| !(!wd(self, d0, w) & wd(self, d1, w)) & self.r(w) == 0) {
                        self.un2.push([o0.not(), o1]);
                    }
                    if self.all(|w| !(wd(self, d0, w) & !wd(self, d1, w)) & self.r(w) == 0) {
                        self.un2.push([o0, o1.not()]);
                    }
                    if self.all(|w| !(wd(self, d0, w) | wd(self, d1, w)) & self.r(w) == 0) {
                        self.un2.push([o0.not(), o1.not()]);
                    }
                }
            }
        }
    }

    /// `Abc_ManResubQuit1`.
    fn quit1(&self, o0: DLit, o1: DLit, or: bool) -> Graph {
        let mut g = self.start(&[o0, o1]);
        let e = g.gate(self.edge(0, o0), self.edge(1, o1), or);
        self.finish(g, e)
    }

    /// `Abc_ManResubQuit21`.
    fn quit21(&self, o: [DLit; 3], or: bool) -> Graph {
        let mut g = self.start(&o);
        let e = g.gate(self.edge(0, o[0]), self.edge(1, o[1]), or);
        let e = g.gate(self.edge(2, o[2]), e, or);
        self.finish(g, e)
    }

    /// The gate of a pair in the graph: an OR of the plain divisors for two complemented
    /// literals, else an AND of the literals (`Abc_ManResubQuit2`, `Quit3`).
    fn pair_edge(&self, g: &mut Graph, i: usize, p: [DLit; 2]) -> Edge {
        if p[0].c && p[1].c {
            g.or(self.reg(i, p[0]), self.reg(i + 1, p[1]))
        } else {
            g.and(self.edge(i, p[0]), self.edge(i + 1, p[1]))
        }
    }

    /// `Abc_ManResubQuit2`.
    fn quit2(&self, o: [DLit; 3], or: bool) -> Graph {
        let mut g = self.start(&o);
        let e0 = self.edge(0, o[0]);
        let prev = self.pair_edge(&mut g, 1, [o[1], o[2]]);
        let e = g.gate(e0, prev, or);
        self.finish(g, e)
    }

    /// `Abc_ManResubQuit3`.
    fn quit3(&self, p0: [DLit; 2], p1: [DLit; 2], or: bool) -> Graph {
        let mut g = self.start(&[p0[0], p0[1], p1[0], p1[1]]);
        let a = self.pair_edge(&mut g, 0, p0);
        let b = self.pair_edge(&mut g, 2, p1);
        let e = g.gate(a, b, or);
        self.finish(g, e)
    }

    /// `Abc_ManResubDivs1`.
    fn divs1(&mut self) -> Option<Graph> {
        let up = self.up1.clone();
        for (i, &o0) in up.iter().enumerate() {
            for &o1 in &up[i + 1..] {
                if self.all(|w| self.lw(o0, w) | self.lw(o1, w) == self.r(w)) {
                    self.stats.or1 += 1;
                    return Some(self.quit1(o0, o1, true));
                }
            }
        }
        let un = self.un1.clone();
        for (i, &o0) in un.iter().enumerate() {
            for &o1 in &un[i + 1..] {
                if self.all(|w| self.lw(o0, w) & self.lw(o1, w) == self.r(w)) {
                    self.stats.and1 += 1;
                    return Some(self.quit1(o0, o1, false));
                }
            }
        }
        None
    }

    /// The three divisors of a triple ordered as `Quit21` wants them: the one of the highest
    /// level last; `None` when two share the highest level (ABC skips the triple).
    fn order3(&self, o: [DLit; 3]) -> Option<[DLit; 3]> {
        let lv = [self.level(o[0]), self.level(o[1]), self.level(o[2])];
        let max = lv[0].max(lv[1]).max(lv[2]);
        let at: Vec<usize> = (0..3).filter(|&k| lv[k] == max).collect();
        if at.len() != 1 {
            return None;
        }
        let m = at[0];
        let rest: Vec<DLit> = (0..3).filter(|&k| k != m).map(|k| o[k]).collect();
        Some([rest[0], rest[1], o[m]])
    }

    /// `Abc_ManResubDivs12`.
    fn divs12(&mut self) -> Option<Graph> {
        let up = self.up1.clone();
        for i in 0..up.len() {
            for k in i + 1..up.len() {
                for j in k + 1..up.len() {
                    let o = [up[i], up[k], up[j]];
                    if self.all(|w| {
                        self.lw(o[0], w) | self.lw(o[1], w) | self.lw(o[2], w) == self.r(w)
                    }) && let Some(q) = self.order3(o)
                    {
                        self.stats.or2 += 1;
                        return Some(self.quit21(q, true));
                    }
                }
            }
        }
        let un = self.un1.clone();
        for i in 0..un.len() {
            for k in i + 1..un.len() {
                for j in k + 1..un.len() {
                    let o = [un[i], un[k], un[j]];
                    if self.all(|w| {
                        self.lw(o[0], w) & self.lw(o[1], w) & self.lw(o[2], w) == self.r(w)
                    }) && let Some(q) = self.order3(o)
                    {
                        self.stats.and2 += 1;
                        return Some(self.quit21(q, false));
                    }
                }
            }
        }
        None
    }

    /// `Abc_ManResubDivs2`.
    fn divs2(&mut self) -> Option<Graph> {
        let (up1, up2) = (self.up1.clone(), self.up2.clone());
        for &o0 in &up1 {
            for &p in &up2 {
                if self.all(|w| self.lw(o0, w) | self.pair(p, w) == self.r(w)) {
                    self.stats.or_and += 1;
                    return Some(self.quit2([o0, p[0], p[1]], true));
                }
            }
        }
        let (un1, un2) = (self.un1.clone(), self.un2.clone());
        for &o0 in &un1 {
            for &p in &un2 {
                if self.all(|w| self.lw(o0, w) & self.pair(p, w) == self.r(w)) {
                    self.stats.and_or += 1;
                    return Some(self.quit2([o0, p[0], p[1]], false));
                }
            }
        }
        None
    }

    /// `Abc_ManResubDivs3` (the AND-of-ORs half is commented out in ABC).
    fn divs3(&mut self) -> Option<Graph> {
        let up2 = self.up2.clone();
        for (i, &p0) in up2.iter().enumerate() {
            for &p1 in &up2[i + 1..] {
                if self.all(|w| self.pair(p0, w) | self.pair(p1, w) == self.r(w)) {
                    self.stats.or_2ands += 1;
                    return Some(self.quit3(p0, p1, true));
                }
            }
        }
        None
    }

    /// `Abc_ManResubEval` after the divisors: the graph and its gain.
    fn run(&mut self, steps: u32) -> Option<(Graph, i64)> {
        if let Some(g) = self.quit() {
            self.stats.constants += 1;
            return Some((g, self.n_mffc));
        }
        if let Some(g) = self.divs0() {
            self.stats.divisors += 1;
            return Some((g, self.n_mffc));
        }
        if steps == 0 || self.n_mffc == 1 {
            return None;
        }
        self.divs_s();
        if let Some(g) = self.divs1() {
            return Some((g, self.n_mffc - 1));
        }
        if steps == 1 || self.n_mffc == 2 {
            return None;
        }
        if let Some(g) = self.divs12() {
            return Some((g, self.n_mffc - 2));
        }
        self.divs_d();
        if let Some(g) = self.divs2() {
            return Some((g, self.n_mffc - 2));
        }
        if steps == 2 || self.n_mffc == 3 {
            return None;
        }
        self.divs3().map(|g| (g, self.n_mffc - 3))
    }
}

/// The replacement [`evaluate`] chose for a root: the graph over its divisors.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The root to replace.
    pub root: u32,
    /// The gain in nodes.
    pub gain: i64,
    graph: Graph,
    /// The divisors the graph reads.
    lits: Vec<LocalLit>,
    /// The leaves of the reconvergence-driven cut the MFFC was measured above.
    cut: Vec<u32>,
    /// The MFFC above the cut that `evaluate` measured, root last.
    mffc: Vec<u32>,
    /// The nodes the graph adds (the MFFC measured above the cut minus the gain).
    added: i64,
    /// The fewest nodes a replacement must save (`-M`).
    min_saved: i64,
    update_level: bool,
}

impl Candidate {
    /// The nodes the candidate reads: the leaves of its cut and its divisors.
    #[must_use]
    pub fn support(&self) -> Vec<u32> {
        let mut v = self.cut.clone();
        v.extend(self.lits.iter().map(|l| l.node()));
        v
    }

    /// The MFFC above the cut as `evaluate` measured it, root last: the nodes the replacement
    /// frees (a constant frees the whole MFFC, which this is not).
    #[must_use]
    pub fn mffc(&self) -> &[u32] {
        &self.mffc
    }

    /// The leaves of the cut the MFFC was measured above.
    #[must_use]
    pub fn cut(&self) -> &[u32] {
        &self.cut
    }

    /// Whether the graph is a constant.
    #[must_use]
    pub fn is_const(&self) -> bool {
        self.graph.konst
    }

    /// Whether a gain of `gain` nodes is taken: at least `-M` and at least 1. With `-z` (`-M` 0)
    /// the port still saves a node (every form it finds does, see the module doc), and a
    /// repriced gain of 0 could rebuild the root itself.
    #[must_use]
    pub fn accepts(&self, gain: i64) -> bool {
        gain >= self.min_saved.max(1)
    }

    /// The nodes of the cone between the root and the leaves of its cut, root included, the
    /// leaves left out, ascending. The walk costs the size of the cone, which the cut bounds.
    #[must_use]
    pub fn cone<S: Storage>(&self, aig: &S) -> Vec<u32> {
        cone_between(aig, self.root, &self.cut)
    }

    /// Whether the root is a live AND node and every leaf of the cut and every divisor is alive.
    #[must_use]
    pub fn alive<S: Storage>(&self, aig: &S) -> bool {
        aig.is_live(self.root)
            && aig.is_and(self.root)
            && self.cut.iter().all(|&l| aig.is_live(l))
            && self.lits.iter().all(|l| aig.is_live(l.node()))
    }

    /// The level of the new root over the divisors as they are now.
    fn graph_level<S: Storage>(&self, aig: &S) -> i64 {
        let mut lv: Vec<i64> = self
            .lits
            .iter()
            .map(|l| i64::from(aig.level(l.node())))
            .collect();
        for e in &self.graph.nodes {
            lv.push(1 + lv[e[0].0].max(lv[e[1].0]));
        }
        if self.graph.konst {
            0
        } else {
            lv[self.graph.root.0]
        }
    }

    /// The gain of the candidate on the network as it is now, or `None` when a divisor is now
    /// inside the cone the replacement frees, or the level rule fails: the root may not rise above
    /// its required level (`Abc_ObjRequiredLevel`; the port keeps this by the level bound of the
    /// divisors). The MFFC above the cut is measured again and the gain moves with it (the graph
    /// adds the same nodes as before). The root, the cut and the divisors must be alive
    /// ([`Candidate::alive`]); nothing is written.
    pub fn price<S: Storage>(&self, aig: &S, scratch: &mut MffcScratch) -> Option<i64> {
        let mffc = mffc_cone(aig, scratch, self.root, &self.cut);
        if self.lits.iter().any(|l| mffc.contains(&l.node())) {
            return None;
        }
        // a root that holds a role is not replaced by a divisor of another region (the role may
        // have moved onto the root since the decision)
        let (r, _) = self.graph.root();
        if !self.graph.konst
            && r < self.graph.leaves.len()
            && !dec::may_take_over(aig, self.root, self.lits[r].node())
        {
            return None;
        }
        if self.update_level
            && !aig.aux().faults.resub_level_unchecked
            && self.graph_level(aig) > aig.required_level(self.root)
        {
            return None;
        }
        Some(i64::try_from(mffc.len()).unwrap_or(i64::MAX) - self.added)
    }

    /// Builds the graph over the divisors (hashed, so a gate that exists is reused) and gives the
    /// literal that takes the place of the root. The first half of [`apply`].
    pub fn build<S: Storage>(&self, aig: &mut S) -> LocalLit {
        let prov = aig.prov(self.root);
        build(aig, &self.graph, &self.lits, false, prov)
    }
}

/// The state of the evaluations that ABC keeps in the network and the manager: the MFFC labels,
/// the marks of the divisor walk and the counts. The caller owns it and passes it by `&mut`;
/// [`evaluate`] reads the network through `&S` only. A host with several threads owns one per
/// thread.
#[derive(Default)]
pub struct Scratch {
    mffc: MffcScratch,
    marks: Marks,
    stats: ResubStats,
}

impl Scratch {
    /// A scratch with nothing labelled.
    #[must_use]
    pub fn new() -> Scratch {
        Scratch::default()
    }

    /// The counts so far (`considered` and the kinds of the replacements found come from the
    /// evaluations).
    #[must_use]
    pub fn stats(&self) -> ResubStats {
        self.stats
    }
}

/// `Abc_NodeResub`: the graph to put in place of `root` when its gain is taken, or `None`.
/// `params` must be in range (see [`resub_in`]). Reads the network only.
pub fn evaluate<S: Storage>(
    aig: &S,
    root: u32,
    params: ResubParams,
    scratch: &mut Scratch,
) -> Option<Candidate> {
    if !aig.is_and(root) || !fanout_ok(aig, root) || dec::skips_root(aig, root) {
        return None;
    }
    let k = params.cut_max as usize;
    let nw = ((1usize << k) / 64).max(1);
    let leaves = reconv_cut(aig, root, k, 100_000)?;
    scratch.stats.considered += 1;
    let required = if params.update_level {
        aig.required_level(root)
    } else {
        INFINITY
    };
    let mffc = mffc_cone(aig, &mut scratch.mffc, root, &leaves);
    let divs = collect_divisors(
        aig,
        root,
        &leaves,
        &mffc,
        required,
        DivLimits {
            capacity: DIV1_MAX,
            max_leaves: k,
            fanout_stop: DIV_FANOUT_STOP,
        },
        &mut scratch.marks,
    )?;
    let root_idx = divs.nodes.len() - 1;
    let mut ev = Eval {
        aig,
        divs,
        nw,
        sims: Vec::new(),
        phase: Vec::new(),
        root: root_idx,
        n_mffc: i64::try_from(mffc.len()).unwrap_or(i64::MAX),
        required,
        up1: Vec::new(),
        un1: Vec::new(),
        b1: Vec::new(),
        up2: Vec::new(),
        un2: Vec::new(),
        stats: &mut scratch.stats,
    };
    ev.simulate(leaves.len());
    let (graph, gain) = ev.run(params.steps_max)?;
    if gain < params.min_saved {
        return None;
    }
    let lits: Vec<LocalLit> = graph
        .leaves
        .iter()
        .map(|&n| LocalLit::new(n, false))
        .collect();
    // a root that holds a role is not replaced by a divisor of another region
    let (r, _) = graph.root();
    if !graph.is_const() && r < graph.num_leaves() && !dec::may_take_over(aig, root, lits[r].node())
    {
        return None;
    }
    Some(Candidate {
        root,
        gain,
        graph,
        lits,
        cut: leaves,
        added: i64::try_from(mffc.len()).unwrap_or(i64::MAX) - gain,
        mffc,
        min_saved: params.min_saved,
        update_level: params.update_level,
    })
}

/// The gain of `cand` on the network as it is now, or `None` when the root, a leaf of the cut or
/// a divisor is no longer alive, or the price fails ([`Candidate::price`]); nothing is written to
/// the network.
pub fn revalidate<S: Storage>(aig: &S, cand: &Candidate, scratch: &mut Scratch) -> Option<i64> {
    if !cand.alive(aig) {
        return None;
    }
    cand.price(aig, &mut scratch.mffc)
}

/// Builds the graph over its divisors and replaces the root by it.
pub fn apply<S: Storage>(aig: &mut S, cand: &Candidate) {
    let new = cand.build(aig);
    aig.replace(cand.root, new, cand.update_level);
}

/// `Abc_NtkResubstitute` on the network in memory, as ABC runs it: the nodes are visited in the order of
/// their ids, and the result has the ids of `Abc_NtkReassignIds`.
///
/// # Errors
/// Options outside the ranges of the command.
#[cfg(any(test, feature = "testing"))]
pub fn resub_net(
    mut aig: crate::inc::IncAig,
    params: ResubParams,
) -> Result<(crate::inc::IncAig, ResubStats), NetError> {
    let stats = resub_in(&mut aig, params)?;
    Ok((aig, stats))
}

/// `Abc_NtkResubstitute` on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or on
/// the session of a Bit IR module ([`crate::BitNet`]).
///
/// The walk over the ids is the loop of ABC. A node that nothing reads and a role holds is no root
/// ([`dec::skips_root`]); a root that holds a role is not replaced by a divisor of another region
/// tag ([`dec::may_take_over`]). Cuts and divisors stay inside the region tag of the root (a fanout
/// of another tag is no divisor), the cone is read through the AND view (an XOR row of a session
/// is a leaf), and gates are built in the tag and with the origin of the root. On an `IncAig` none
/// of this changes its result.
///
/// # Errors
/// Options outside the ranges of the command.
pub fn resub_in<S: Storage>(aig: &mut S, params: ResubParams) -> Result<ResubStats, NetError> {
    let params = params.completed()?;
    // `Abc_AigCleanup`, the first step of the command
    aig.cleanup();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let mut scratch = Scratch::new();
    let n_ids = aig.num_ids();
    for id in 0..n_ids {
        let Some(cand) = evaluate(&*aig, id, params, &mut scratch) else {
            continue;
        };
        apply(aig, &cand);
        scratch.stats.replaced += 1;
        scratch.stats.gained += u32::try_from(cand.gain).unwrap_or(0);
    }
    aig.renumber();
    Ok(scratch.stats)
}
