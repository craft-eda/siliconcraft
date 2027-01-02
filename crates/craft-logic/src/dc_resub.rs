//! Resubstitution with don't cares on the node network of the area cover: the step of the
//! command `fx` between the cover (`area_cover.rs`) and the extraction (`fx.rs`).
//!
//! **Method.** Mishchenko, Brayton, Jiang and Jang, "Scalable don't-care-based logic optimization
//! and resynthesis", ACM TRETS 2011: for each node a window is cut out of the network, the
//! don't cares of the node in the window are never made as a function but are part of a
//! satisfiability problem, and the node is given a function over fewer or cheaper fanins when
//! the solver proves that no care pattern tells the two apart. Two departures: the candidates are
//! filtered by simulation of the window before the solver is asked, and the new function is read
//! from the rows that the simulation and the counter-examples of the solver fix (at most 16 for
//! four fanins), not from an interpolant of the proof.
//!
//! **Window** of a node `v` (`window_of`). The nodes that read `v` within
//! [`DcParams::tfo_levels`] steps (at most [`DcParams::tfo_nodes`]) are its output side; a
//! *root* is one of them, or `v`, that an output of the job or a node outside the set reads.
//! With more than [`DcParams::roots`] roots the levels are halved until the roots fit; when `v`
//! is a root itself the output side is empty and `v` is observed on every pattern. The input
//! side is the cone below the fanins of `v` and below the other fanins of the output side, by
//! breadth, at most [`DcParams::tfi_nodes`] nodes and [`DcParams::tfi_levels`] levels, and the
//! nodes that read only window nodes (at most [`DcParams::divisors`] more); everything else the
//! window reads is a *leaf*, a free variable. Only a variable below `v` is expanded or is a
//! divisor: the variables are in topological order, so no divisor reads `v` and a node of the
//! output side that the window does not hold is a leaf.
//!
//! **Don't cares.** A pattern of the leaves is a *care* pattern when one root has another value
//! with `v` complemented (two copies of the output side; observability), and only the values
//! that the input side can produce are patterns at all (satisfiability). Both are sound for the
//! whole network: a leaf is free, which only adds care patterns, and every path from `v` to an
//! output leaves the set through a root.
//!
//! **Candidates** of a node, in this order, each kept when the solver proves it: a fanin is
//! dropped; a fanin that only `v` reads is replaced by a divisor of the window (the fanin node is
//! then freed); the function over the fanins left is taken with fewer literals. A candidate is
//! kept only when the literals of the network fall (the cubes of the node in the cheaper
//! polarity, as the extraction counts them, less those of the nodes freed).
//!
//! **Proof.** One call for a candidate function `g` over the fanins `D`: a care pattern with
//! `g(D) != v`. Unsatisfiable is the proof. A model is a new pattern of the simulation: it fixes
//! one more row of the function or shows that `D` cannot give the node, so a candidate takes at
//! most 16 calls. A call that the conflict budget ([`DcParams::conflicts`], never time) leaves
//! open drops the candidate and is counted.
//!
//! **Parallel and serial parts.** The nodes go in batches of [`DcParams::batch`] in node order
//! (never by the thread count). The candidates of a batch are found and proved in parallel
//! against the network as the batch found it; they are then committed in node order, serially.
//! A commit marks the node it changed, the divisors that got a reader and the nodes it freed; a
//! later candidate of the batch whose window holds a marked node is proved again on the network
//! as it is now, with one call, and dropped when the proof fails. So the result does not depend
//! on the thread count. The commit costs the fanins it moves, the second proofs one window each.
//!
//! **Cost.** Arrays of the size of the job (reader lists, covers), never of the design; a task
//! holds one window: at most `tfi_nodes + divisors + tfo_nodes` nodes, their leaves,
//! `WORDS` words of patterns for each and one solver with the clauses of the window. The peak
//! is the job plus the threads times that.

#![allow(
    clippy::cast_possible_truncation,
    reason = "variables of one job are counted in u32, rows of a node in u16"
)]

use craft_api::diag::Diagnostic;
use craft_kernel::{Job, map_range};
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, gates};

use crate::isop::{Cube, isop, isop_between, neg_bit, pos_bit};
use crate::sparse::IdMap;
use crate::sweep::Rng;
use crate::tt::Tt;

/// The words of patterns of a window: [`RAND_WORDS`] random ones, the rest for the
/// counter-examples of the solver (a ring).
pub(crate) const WORDS: usize = 8;
const RAND_WORDS: usize = 6;

/// A node that more nodes read than this is not walked through on the output side (it is a
/// root) and its readers are not scanned for divisors.
const FANOUT_MAX: usize = 30;

/// The most solver calls for one node.
const NODE_CALLS: u32 = 48;

/// The parameters of the step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DcParams {
    /// The levels of readers on the output side of a window.
    pub tfo_levels: u32,
    /// The most nodes of the output side.
    pub tfo_nodes: usize,
    /// The most roots of a window.
    pub roots: usize,
    /// The levels of the input side.
    pub tfi_levels: u32,
    /// The most nodes of the cone of the input side.
    pub tfi_nodes: usize,
    /// The most nodes added next to the cone because they read only window nodes.
    pub divisors: usize,
    /// The conflicts of one solver call.
    pub conflicts: u64,
    /// The nodes of a batch.
    pub batch: usize,
}

impl Default for DcParams {
    fn default() -> DcParams {
        DcParams {
            tfo_levels: 4,
            tfo_nodes: 60,
            roots: 12,
            tfi_levels: 20,
            tfi_nodes: 100,
            divisors: 60,
            conflicts: 1000,
            batch: 256,
        }
    }
}

/// The faults of the tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one independent switch for each rule of the step"
)]
pub(crate) struct DcFaults {
    /// A candidate that the solver refuted is kept.
    pub takes_refuted: bool,
    /// A candidate whose call the budget left open is kept.
    pub takes_open: bool,
    /// A candidate whose window an earlier commit of the batch changed is not proved again.
    pub stale_not_checked: bool,
    /// A candidate is kept whatever its literals, and a fanin that other nodes read is replaced.
    pub keeps_any: bool,
}

/// What a run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DcStats {
    /// The nodes that were looked at.
    pub nodes: u64,
    /// The nodes that got another function or other fanins.
    pub changed: u64,
    /// The nodes freed because nothing reads them any more.
    pub freed: u64,
    /// The solver calls.
    pub calls: u64,
    /// The calls that gave a counter-example.
    pub refuted: u64,
    /// The calls that the conflict budget left open (the candidate is dropped).
    pub open: u64,
    /// The candidates proved again at the commit.
    pub proved_again: u64,
    /// The candidates dropped at the commit.
    pub dropped: u64,
    /// The literals of the nodes before.
    pub lits_before: u64,
    /// The literals of the live nodes after.
    pub lits_after: u64,
}

impl DcStats {
    pub(crate) fn add(&mut self, o: &DcStats) {
        self.nodes += o.nodes;
        self.changed += o.changed;
        self.freed += o.freed;
        self.calls += o.calls;
        self.refuted += o.refuted;
        self.open += o.open;
        self.proved_again += o.proved_again;
        self.dropped += o.dropped;
        self.lits_before += o.lits_before;
        self.lits_after += o.lits_after;
    }
}

/// A node of the network: the function `tt` over its fanins (row `r` is bit `r`, fanin `i` is
/// bit `i` of `r`; the bits above the rows are 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LutNode {
    fanins: [u32; 4],
    n: u8,
    /// The function over the fanins.
    pub tt: u16,
}

/// The rows of a function of `n` variables as a mask.
fn full(n: u8) -> u16 {
    if n >= 4 {
        u16::MAX
    } else {
        (1_u16 << (1_u32 << n)) - 1
    }
}

impl LutNode {
    /// A node over `fanins` (variables, at most four).
    pub(crate) fn new(fanins: &[u32], tt: u16) -> LutNode {
        let mut f = [0_u32; 4];
        f[..fanins.len()].copy_from_slice(fanins);
        let n = fanins.len() as u8;
        LutNode {
            fanins: f,
            n,
            tt: tt & full(n),
        }
    }

    /// The fanins: variables of the network.
    pub(crate) fn fanins(&self) -> &[u32] {
        &self.fanins[..usize::from(self.n)]
    }
}

/// A network of nodes of at most four fanins. Variable `v` is input `v` below `n_in`, else node
/// `v - n_in`; a node reads lower variables only. An output is the literal `2 * v + complement`,
/// or `Err` with its value when it is a constant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LutNet {
    /// The inputs.
    pub n_in: u32,
    /// The nodes.
    pub nodes: Vec<LutNode>,
    /// The outputs.
    pub outs: Vec<Result<u32, bool>>,
}

fn table(tt: u16, n: u8) -> Tt {
    Tt::from_u64(n, u64::from(tt & full(n)))
}

fn cube_lits(cubes: &[Cube]) -> u32 {
    cubes.iter().map(|c| c.count_ones()).sum()
}

/// The literals of the sum of products of `tt` in the cheaper polarity: what the extraction
/// counts for the node.
pub(crate) fn lits_of(tt: u16, n: u8) -> u32 {
    isop(&table(tt, n), true).map_or(u32::MAX, |r| cube_lits(&r.cubes))
}

/// The cover of a function and the cover of its complement.
type Covers = (Vec<Cube>, Vec<Cube>);

/// The covers of `tt` and of its complement: the clauses of the node.
fn covers(tt: u16, n: u8) -> Covers {
    let one = |t: u16| isop(&table(t, n), false).map_or_else(Vec::new, |r| r.cubes);
    (one(tt), one(!tt & full(n)))
}

/// The function with the fewest literals between the rows `on` and the rows not in `off`.
fn choose(on: u16, off: u16, n: u8) -> u16 {
    let m = full(n);
    let (on, off) = (on & m, off & m);
    let a = isop_between(&table(on, n), &table(!off, n));
    let b = isop_between(&table(off, n), &table(!on, n));
    let val = |c: &crate::isop::Cover| c.func.to_u64().unwrap_or(0) as u16 & m;
    match (a, b) {
        (Some(a), Some(b)) => {
            if cube_lits(&b.cubes) < cube_lits(&a.cubes) {
                !val(&b) & m
            } else {
                val(&a)
            }
        }
        (Some(a), None) => val(&a),
        (None, Some(b)) => !val(&b) & m,
        (None, None) => !off & m,
    }
}

/// `tt` over `n` fanins without the fanins it does not depend on.
fn shrink(fanins: &[u32], tt: u16) -> LutNode {
    let mut f: Vec<u32> = fanins.to_vec();
    let mut t = table(tt, f.len() as u8);
    let mut i = 0;
    while i < f.len() {
        if t.depends_on(i as u8) {
            i += 1;
            continue;
        }
        // the rows with fanin `i` at 0, as a function of the others
        let n = f.len() as u8;
        let mut small = Tt::zero(n - 1);
        for r in 0..(1_usize << (n - 1)) {
            let low = r & ((1 << i) - 1);
            let high = (r >> i) << (i + 1);
            small.set(r, t.get(low | high));
        }
        t = small;
        f.remove(i);
    }
    LutNode::new(&f, t.to_u64().unwrap_or(0) as u16)
}

/// The value of a node on 64 patterns: `x[i]` the words of its fanins.
fn lut_word(tt: u16, n: u8, x: [u64; 4]) -> u64 {
    let mut c = [0_u64; 16];
    let rows = 1_usize << n;
    for (r, w) in c.iter_mut().enumerate().take(rows) {
        *w = if (tt >> r) & 1 == 1 { u64::MAX } else { 0 };
    }
    let mut len = rows;
    for &xi in x.iter().take(usize::from(n)) {
        len /= 2;
        for j in 0..len {
            c[j] = (c[2 * j] & !xi) | (c[2 * j + 1] & xi);
        }
    }
    c[0]
}

/// The network with what the step keeps next to it.
struct State {
    n_in: u32,
    nodes: Vec<LutNode>,
    /// The nodes that read each variable, in the order they came to read it.
    readers: Vec<Vec<u32>>,
    /// The readers of each variable and the outputs on it. A node with 0 is dead.
    refs: Vec<u32>,
    is_out: Vec<bool>,
    /// The covers of each node and of its complement.
    cov: Vec<Covers>,
    lits: Vec<u32>,
    /// The batch that last marked each variable.
    mark: Vec<u32>,
}

impl State {
    fn new(net: &LutNet) -> State {
        let vars = net.n_in as usize + net.nodes.len();
        let mut readers = vec![Vec::new(); vars];
        let mut refs = vec![0_u32; vars];
        let mut is_out = vec![false; vars];
        for (k, n) in net.nodes.iter().enumerate() {
            for &f in n.fanins() {
                readers[f as usize].push(net.n_in + k as u32);
                refs[f as usize] += 1;
            }
        }
        for o in net.outs.iter().flatten() {
            refs[(o >> 1) as usize] += 1;
            is_out[(o >> 1) as usize] = true;
        }
        let nodes = &net.nodes;
        let made: Vec<(Covers, u32)> = map_range(nodes.len(), |k| {
            (
                covers(nodes[k].tt, nodes[k].n),
                lits_of(nodes[k].tt, nodes[k].n),
            )
        });
        let (cov, lits) = made.into_iter().unzip();
        let mut s = State {
            n_in: net.n_in,
            nodes: net.nodes.clone(),
            readers,
            refs,
            is_out,
            cov,
            lits,
            mark: vec![0; vars],
        };
        // a node that nothing reads is dead from the start, and so is what only it reads
        for v in (net.n_in..vars as u32).rev() {
            if s.refs[v as usize] == 0 {
                // the pass goes down, so a fanin that this frees is met later
                let fanins = s.nodes[(v - s.n_in) as usize];
                for &f in fanins.fanins() {
                    s.readers[f as usize].retain(|&r| r != v);
                    s.refs[f as usize] -= 1;
                }
            }
        }
        s
    }

    fn alive(&self, v: u32) -> bool {
        v < self.n_in || self.refs[v as usize] > 0
    }

    /// Takes the reader `by` off `f`; a node that nothing reads any more is freed, and so on
    /// below it.
    fn unread(&mut self, f: u32, by: u32, batch: u32, freed: &mut u64) {
        let mut stack = vec![(f, by)];
        while let Some((f, by)) = stack.pop() {
            let list = &mut self.readers[f as usize];
            if let Some(p) = list.iter().position(|&r| r == by) {
                list.remove(p);
            }
            self.refs[f as usize] -= 1;
            if f >= self.n_in && self.refs[f as usize] == 0 {
                self.mark[f as usize] = batch;
                *freed += 1;
                let n = self.nodes[(f - self.n_in) as usize];
                for &g in n.fanins() {
                    stack.push((g, f));
                }
            }
        }
    }
}

/// The window of a node. See the module doc.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Window {
    /// The variables in the order of evaluation: the leaves, the nodes of the input side
    /// ascending, the node itself, the output side ascending.
    vars: Vec<u32>,
    /// The number of leaves.
    leaves: usize,
    /// The place of the node in `vars`.
    at: usize,
    /// The roots: places in `vars` of nodes of the output side. Empty: the node is observed on
    /// every pattern.
    roots: Vec<usize>,
    /// The divisors: places in `vars`, the nearest first.
    divs: Vec<usize>,
}

impl Window {
    /// The nodes that the proofs of the window read the function of.
    fn inner(&self) -> &[u32] {
        &self.vars[self.leaves..]
    }
}

/// The output side of `v` for `levels` levels: the set, ascending, and its roots (`None` when
/// `v` is one).
fn output_side(s: &State, v: u32, levels: u32, p: &DcParams) -> Option<(Vec<u32>, Vec<u32>)> {
    let mut set: IdMap<u8> = IdMap::new();
    let mut list: Vec<u32> = Vec::new();
    let mut frontier = vec![v];
    for _ in 0..levels {
        let mut next = Vec::new();
        for &x in &frontier {
            let rs = &s.readers[x as usize];
            if rs.len() > FANOUT_MAX {
                continue;
            }
            for &r in rs {
                if list.len() < p.tfo_nodes && !set.contains(r) {
                    set.insert(r, 1);
                    list.push(r);
                    next.push(r);
                }
            }
        }
        frontier = next;
    }
    let is_root =
        |x: u32| s.is_out[x as usize] || s.readers[x as usize].iter().any(|&r| !set.contains(r));
    if is_root(v) {
        return None;
    }
    list.sort_unstable();
    let roots: Vec<u32> = list.iter().copied().filter(|&x| is_root(x)).collect();
    Some((list, roots))
}

/// The output side of `v` with fewer levels until the roots fit: the set and its roots, both
/// empty when `v` is observed on every pattern.
fn output_side_that_fits(s: &State, v: u32, p: &DcParams) -> (Vec<u32>, Vec<u32>) {
    let mut levels = p.tfo_levels;
    loop {
        if levels == 0 {
            return (Vec::new(), Vec::new());
        }
        match output_side(s, v, levels, p) {
            None => return (Vec::new(), Vec::new()),
            Some((set, roots)) if roots.len() <= p.roots => return (set, roots),
            Some(_) => levels /= 2,
        }
    }
}

/// What a variable is in a window: a leaf, a node of the input side, or the node and its
/// output side.
const LEAF: u8 = 1;
const NODE: u8 = 2;
const OUT: u8 = 3;

/// The window of the live node `v` on the network as it is.
fn window_of(s: &State, v: u32, p: &DcParams) -> Window {
    let (tfo, roots) = output_side_that_fits(s, v, p);
    // the input side: the cone below the fanins of `v`, then below the other fanins of the
    // output side, by breadth
    let mut kind: IdMap<u8> = IdMap::new();
    kind.insert(v, OUT);
    for &t in &tfo {
        kind.insert(t, OUT);
    }
    let mut order: Vec<u32> = Vec::new();
    let mut queue: std::collections::VecDeque<(u32, u32)> = std::collections::VecDeque::new();
    let me = s.nodes[(v - s.n_in) as usize];
    let mut pending: Vec<u32> = me.fanins().to_vec();
    for &x in &tfo {
        pending.extend_from_slice(s.nodes[(x - s.n_in) as usize].fanins());
    }
    for f in pending {
        queue.push_back((f, 1));
    }
    let mut cone = 0_usize;
    while let Some((x, d)) = queue.pop_front() {
        if kind.contains(x) {
            continue;
        }
        let expand = x >= s.n_in && x < v && d <= p.tfi_levels && cone < p.tfi_nodes;
        if expand {
            kind.insert(x, NODE);
            cone += 1;
            for &f in s.nodes[(x - s.n_in) as usize].fanins() {
                if !kind.contains(f) {
                    queue.push_back((f, d + 1));
                }
            }
        } else {
            kind.insert(x, LEAF);
        }
        order.push(x);
    }
    // the nodes below `v` that read only the window
    let mut extra = 0_usize;
    let mut i = 0;
    while i < order.len() && extra < p.divisors {
        let x = order[i];
        i += 1;
        if x > v || s.readers[x as usize].len() > FANOUT_MAX {
            continue;
        }
        for &r in &s.readers[x as usize] {
            if extra >= p.divisors {
                break;
            }
            if r >= v || kind.contains(r) {
                continue;
            }
            let n = &s.nodes[(r - s.n_in) as usize];
            if n.fanins().iter().all(|&f| f < v && kind.contains(f)) {
                kind.insert(r, NODE);
                order.push(r);
                extra += 1;
            }
        }
    }
    let mut leaves: Vec<u32> = Vec::new();
    let mut inner: Vec<u32> = Vec::new();
    for &x in &order {
        if kind.get(x) == Some(LEAF) {
            leaves.push(x);
        } else {
            inner.push(x);
        }
    }
    leaves.sort_unstable();
    inner.sort_unstable();
    let mut w = Window {
        leaves: leaves.len(),
        ..Window::default()
    };
    w.vars = leaves;
    w.vars.extend_from_slice(&inner);
    w.at = w.vars.len();
    w.vars.push(v);
    w.vars.extend_from_slice(&tfo);
    let mut place: IdMap<u32> = IdMap::new();
    for (i, &x) in w.vars.iter().enumerate() {
        place.insert(x, i as u32);
    }
    w.roots = roots
        .iter()
        .filter_map(|&r| place.get(r).map(|i| i as usize))
        .collect();
    w.divs = order
        .iter()
        .filter(|&&x| x < v)
        .filter_map(|&x| place.get(x).map(|i| i as usize))
        .collect();
    w
}

/// The places in the window of the fanins of each of its nodes.
fn fanin_places(s: &State, w: &Window) -> Vec<[u32; 4]> {
    let mut place: IdMap<u32> = IdMap::new();
    for (i, &x) in w.vars.iter().enumerate() {
        place.insert(x, i as u32);
    }
    w.inner()
        .iter()
        .map(|&x| {
            let n = &s.nodes[(x - s.n_in) as usize];
            let mut f = [0_u32; 4];
            for (i, &g) in n.fanins().iter().enumerate() {
                f[i] = place.get(g).unwrap_or(0);
            }
            f
        })
        .collect()
}

/// The patterns of a window: the value of each variable, and of the output side with the node
/// complemented.
struct Sim {
    val: Vec<[u64; WORDS]>,
    flipped: Vec<[u64; WORDS]>,
    /// The care patterns on which the node is 1, and those on which it is 0.
    on: [u64; WORDS],
    off: [u64; WORDS],
    next_cex: usize,
}

impl Sim {
    fn new(s: &State, w: &Window, fp: &[[u32; 4]]) -> Sim {
        let mut sim = Sim {
            val: vec![[0; WORDS]; w.vars.len()],
            flipped: vec![[0; WORDS]; w.vars.len() - w.at],
            on: [0; WORDS],
            off: [0; WORDS],
            next_cex: 0,
        };
        for (i, &x) in w.vars[..w.leaves].iter().enumerate() {
            let mut rng = Rng::new(u64::from(x));
            for word in sim.val[i].iter_mut().take(RAND_WORDS) {
                *word = rng.word();
            }
        }
        sim.eval(s, w, fp, 0..WORDS);
        sim
    }

    fn eval(&mut self, s: &State, w: &Window, fp: &[[u32; 4]], words: std::ops::Range<usize>) {
        for word in words {
            for (k, &x) in w.inner().iter().enumerate() {
                let i = w.leaves + k;
                let n = &s.nodes[(x - s.n_in) as usize];
                let f = fp[k];
                let get = |j: usize| self.val[f[j] as usize][word];
                self.val[i][word] = lut_word(n.tt, n.n, [get(0), get(1), get(2), get(3)]);
                if i >= w.at {
                    let j = i - w.at;
                    self.flipped[j][word] = if j == 0 {
                        !self.val[i][word]
                    } else {
                        let alt = |q: usize| {
                            let at = f[q] as usize;
                            if at >= w.at {
                                self.flipped[at - w.at][word]
                            } else {
                                self.val[at][word]
                            }
                        };
                        lut_word(n.tt, n.n, [alt(0), alt(1), alt(2), alt(3)])
                    };
                }
            }
            let care = if w.roots.is_empty() {
                u64::MAX
            } else {
                w.roots.iter().fold(0, |a, &r| {
                    a | (self.val[r][word] ^ self.flipped[r - w.at][word])
                })
            };
            let me = self.val[w.at][word];
            self.on[word] = care & me;
            self.off[word] = care & !me;
        }
    }

    /// The rows of the fanins `d` (places) on which a care pattern has the node at 1, and at 0.
    fn rows(&self, d: &[usize]) -> (u16, u16) {
        let (mut on, mut off) = (0_u16, 0_u16);
        for word in 0..WORDS {
            let (cn, cf) = (self.on[word], self.off[word]);
            if cn | cf == 0 {
                continue;
            }
            for r in 0..(1_usize << d.len()) {
                let mut m = u64::MAX;
                for (i, &p) in d.iter().enumerate() {
                    let x = self.val[p][word];
                    m &= if (r >> i) & 1 == 1 { x } else { !x };
                }
                if m & cn != 0 {
                    on |= 1 << r;
                }
                if m & cf != 0 {
                    off |= 1 << r;
                }
            }
        }
        (on, off)
    }

    /// Writes a pattern of the leaves into the ring of counter-examples.
    fn push(&mut self, s: &State, w: &Window, fp: &[[u32; 4]], leaf: impl Fn(usize) -> bool) {
        let bits = 64 * (WORDS - RAND_WORDS);
        let (word, bit) = (RAND_WORDS + self.next_cex / 64, self.next_cex % 64);
        self.next_cex = (self.next_cex + 1) % bits;
        for i in 0..w.leaves {
            let x = &mut self.val[i][word];
            *x = (*x & !(1 << bit)) | (u64::from(leaf(i)) << bit);
        }
        self.eval(s, w, fp, word..word + 1);
    }
}

/// The clauses of a node: every cube of its cover gives the output, every cube of the cover of
/// its complement the complement.
fn add_node(s: &mut BatSolver, out: Lit, ins: &[Lit], cov: &Covers) {
    let mut cube: Vec<Lit> = Vec::with_capacity(4);
    for (cubes, o) in [(&cov.0, out), (&cov.1, !out)] {
        for &c in cubes {
            cube.clear();
            for (i, &l) in ins.iter().enumerate() {
                if c & pos_bit(i as u8) != 0 {
                    cube.push(l);
                }
                if c & neg_bit(i as u8) != 0 {
                    cube.push(!l);
                }
            }
            gates::add_implicant(s, o, &cube);
        }
    }
}

/// The window as clauses in one solver.
struct Cnf {
    solver: BatSolver,
    lit: Vec<Lit>,
    care: Option<Lit>,
}

impl Cnf {
    fn new(s: &State, w: &Window, fp: &[[u32; 4]]) -> Cnf {
        let mut solver = BatSolver::new();
        let lit: Vec<Lit> = w.vars.iter().map(|_| Lit::pos(solver.new_var())).collect();
        let mut flipped: Vec<Lit> = Vec::with_capacity(w.vars.len() - w.at);
        for (k, &x) in w.inner().iter().enumerate() {
            let i = w.leaves + k;
            let n = &s.nodes[(x - s.n_in) as usize];
            let cov = &s.cov[(x - s.n_in) as usize];
            let f = fp[k];
            let ins: Vec<Lit> = (0..usize::from(n.n)).map(|j| lit[f[j] as usize]).collect();
            add_node(&mut solver, lit[i], &ins, cov);
            if i == w.at {
                flipped.push(!lit[i]);
            } else if i > w.at {
                let alt: Vec<Lit> = (0..usize::from(n.n))
                    .map(|j| {
                        let at = f[j] as usize;
                        if at >= w.at {
                            flipped[at - w.at]
                        } else {
                            lit[at]
                        }
                    })
                    .collect();
                let o = Lit::pos(solver.new_var());
                add_node(&mut solver, o, &alt, cov);
                flipped.push(o);
            }
        }
        let care = if w.roots.is_empty() {
            None
        } else {
            let c = Lit::pos(solver.new_var());
            let mut clause = vec![!c];
            for &r in &w.roots {
                let x = Lit::pos(solver.new_var());
                gates::add_xor(&mut solver, x, lit[r], flipped[r - w.at]);
                clause.push(x);
            }
            solver.add_clause(&clause);
            Some(c)
        };
        Cnf { solver, lit, care }
    }

    /// Asks for a care pattern on which the function `tt` of the places `d` is not the node.
    fn differ(
        &mut self,
        w: &Window,
        d: &[usize],
        tt: u16,
        conflicts: u64,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        let ins: Vec<Lit> = d.iter().map(|&p| self.lit[p]).collect();
        let g = Lit::pos(self.solver.new_var());
        add_node(&mut self.solver, g, &ins, &covers(tt, d.len() as u8));
        let x = Lit::pos(self.solver.new_var());
        gates::add_xor(&mut self.solver, x, g, self.lit[w.at]);
        let mut assume = vec![x];
        assume.extend(self.care);
        self.solver
            .solve(&assume, Budget::conflicts(conflicts), job)
    }
}

/// The work on one node: its window, the patterns and, once a candidate passes them, the solver.
struct Task<'a> {
    s: &'a State,
    p: &'a DcParams,
    faults: DcFaults,
    job: Job,
    w: Window,
    fp: Vec<[u32; 4]>,
    sim: Sim,
    cnf: Option<Cnf>,
    stats: DcStats,
}

impl Task<'_> {
    /// The function of the node over the places `d` with the fewest literals, proved; `None`
    /// when the places cannot give the node or no proof was found.
    fn solve(&mut self, d: &[usize]) -> Result<Option<u16>, Diagnostic> {
        loop {
            let (on, off) = self.sim.rows(d);
            if on & off != 0 {
                return Ok(None);
            }
            let tt = choose(on, off, d.len() as u8);
            if self.stats.calls >= u64::from(NODE_CALLS) {
                return Ok(None);
            }
            let cnf = self
                .cnf
                .get_or_insert_with(|| Cnf::new(self.s, &self.w, &self.fp));
            self.stats.calls += 1;
            match cnf.differ(&self.w, d, tt, self.p.conflicts, &self.job)? {
                SatResult::Unsat(_) => return Ok(Some(tt)),
                SatResult::Sat(m) => {
                    self.stats.refuted += 1;
                    if self.faults.takes_refuted {
                        return Ok(Some(tt));
                    }
                    let lit = &cnf.lit;
                    self.sim
                        .push(self.s, &self.w, &self.fp, |i| m.lit_value(lit[i]));
                }
                SatResult::Exhausted => {
                    self.stats.open += 1;
                    return Ok(self.faults.takes_open.then_some(tt));
                }
            }
        }
    }
}

/// A replacement of a node, found on the network of its batch.
struct Cand {
    v: u32,
    new: LutNode,
    /// The nodes of the window whose function or readers the proof read.
    inner: Vec<u32>,
}

/// The literals a change of `v` to `new` saves on the network as it is: those of the node less
/// those of the new one, plus those of the fanins that only `v` reads and `new` does not.
fn saving(s: &State, v: u32, new: &LutNode) -> i64 {
    let old = &s.nodes[(v - s.n_in) as usize];
    let mut gain = i64::from(s.lits[(v - s.n_in) as usize]) - i64::from(lits_of(new.tt, new.n));
    for &f in old.fanins() {
        if f >= s.n_in && s.refs[f as usize] == 1 && !new.fanins().contains(&f) {
            gain += i64::from(s.lits[(f - s.n_in) as usize]);
        }
    }
    gain
}

/// The candidate of the node `v`, if one is found.
fn find(
    s: &State,
    v: u32,
    p: &DcParams,
    faults: DcFaults,
    job: &Job,
) -> Result<(Option<Cand>, DcStats), Diagnostic> {
    let w = window_of(s, v, p);
    let fp = fanin_places(s, &w);
    let sim = Sim::new(s, &w, &fp);
    let mut t = Task {
        s,
        p,
        faults,
        job: job.child(None),
        w,
        fp,
        sim,
        cnf: None,
        stats: DcStats {
            nodes: 1,
            ..DcStats::default()
        },
    };
    let me = t.w.at - t.w.leaves;
    let old = s.nodes[(v - s.n_in) as usize];
    // the fanins as places, and the function over them
    let mut d: Vec<usize> = (0..usize::from(old.n))
        .map(|i| t.fp[me][i] as usize)
        .collect();
    let mut tt = old.tt;
    let mut moved = false;
    let var = |t: &Task, place: usize| t.w.vars[place];
    let only_mine = |t: &Task, place: usize| {
        let x = var(t, place);
        x >= s.n_in && s.refs[x as usize] == 1
    };
    'search: loop {
        // a fanin is dropped: the ones that only this node reads first
        let mut order: Vec<usize> = (0..d.len()).collect();
        order.sort_by_key(|&i| !only_mine(&t, d[i]));
        for i in order {
            let mut rest = d.clone();
            rest.remove(i);
            if let Some(g) = t.solve(&rest)? {
                d = rest;
                tt = g;
                moved = true;
                continue 'search;
            }
        }
        // a fanin that only this node reads is replaced by a divisor
        for i in 0..d.len() {
            if !(only_mine(&t, d[i]) || (faults.keeps_any && var(&t, d[i]) >= s.n_in)) {
                continue;
            }
            let divs = t.w.divs.clone();
            for q in divs {
                if d.contains(&q) {
                    continue;
                }
                let mut with = d.clone();
                with[i] = q;
                let (on, off) = t.sim.rows(&with);
                if on & off != 0 {
                    continue;
                }
                if let Some(g) = t.solve(&with)? {
                    let new = shrink(&with.iter().map(|&x| var(&t, x)).collect::<Vec<_>>(), g);
                    let cur = shrink(&d.iter().map(|&x| var(&t, x)).collect::<Vec<_>>(), tt);
                    if saving(s, v, &new) > saving(s, v, &cur) || faults.keeps_any {
                        d = with;
                        tt = g;
                        moved = true;
                        continue 'search;
                    }
                }
            }
        }
        break;
    }
    // the function over the fanins left, with fewer literals
    let (on, off) = t.sim.rows(&d);
    if on & off == 0 {
        let guess = choose(on, off, d.len() as u8);
        if (guess != tt && lits_of(guess, d.len() as u8) < lits_of(tt, d.len() as u8))
            && let Some(g) = t.solve(&d)?
            && (lits_of(g, d.len() as u8) < lits_of(tt, d.len() as u8) || faults.keeps_any)
        {
            tt = g;
            moved = true;
        }
    }
    if !moved {
        return Ok((None, t.stats));
    }
    let vars: Vec<u32> = d.iter().map(|&x| var(&t, x)).collect();
    let new = shrink(&vars, tt);
    if saving(s, v, &new) <= 0 && !faults.keeps_any {
        return Ok((None, t.stats));
    }
    let cand = Cand {
        v,
        new,
        inner: t.w.inner().to_vec(),
    };
    Ok((Some(cand), t.stats))
}

/// Proves the candidate again on the network as it is now.
fn prove_again(s: &State, c: &Cand, p: &DcParams, job: &Job) -> Result<bool, Diagnostic> {
    let w = window_of(s, c.v, p);
    let mut d = Vec::with_capacity(4);
    for &f in c.new.fanins() {
        match w.vars[..w.at].iter().position(|&x| x == f) {
            Some(i) => d.push(i),
            None => return Ok(false),
        }
    }
    let fp = fanin_places(s, &w);
    let mut cnf = Cnf::new(s, &w, &fp);
    let r = cnf.differ(&w, &d, c.new.tt, p.conflicts, &job.child(None))?;
    Ok(matches!(r, SatResult::Unsat(_)))
}

/// Runs the step on `net` in place: the nodes that are dead at the end are taken out and the
/// rest keep their order.
///
/// # Errors
/// The error of the job (cancelled, over budget).
pub(crate) fn dc_resub(
    net: &mut LutNet,
    p: &DcParams,
    faults: DcFaults,
    job: &Job,
) -> Result<DcStats, Diagnostic> {
    let mut s = State::new(net);
    let mut stats = DcStats::default();
    let n = net.nodes.len();
    stats.lits_before = (0..n)
        .filter(|&k| s.refs[net.n_in as usize + k] > 0)
        .map(|k| u64::from(s.lits[k]))
        .sum();
    let batch = p.batch.max(1);
    let mut epoch = 0_u32;
    let mut start = 0;
    while start < n {
        job.check()?;
        epoch += 1;
        let end = (start + batch).min(n);
        let found: Vec<Result<(Option<Cand>, DcStats), Diagnostic>> = {
            let s = &s;
            map_range(end - start, |i| {
                let v = s.n_in + (start + i) as u32;
                if s.alive(v) {
                    find(s, v, p, faults, job)
                } else {
                    Ok((None, DcStats::default()))
                }
            })
        };
        for r in found {
            let (cand, st) = r?;
            stats.add(&st);
            let Some(c) = cand else { continue };
            if !s.alive(c.v) || c.new.fanins().iter().any(|&f| !s.alive(f)) {
                stats.dropped += 1;
                continue;
            }
            let stale = c.inner.iter().any(|&x| s.mark[x as usize] == epoch);
            if stale && !faults.stale_not_checked {
                stats.proved_again += 1;
                let gain = saving(&s, c.v, &c.new) > 0 || faults.keeps_any;
                if !(gain && prove_again(&s, &c, p, job)?) {
                    stats.dropped += 1;
                    continue;
                }
            }
            let k = (c.v - s.n_in) as usize;
            let old = s.nodes[k];
            s.nodes[k] = c.new;
            s.cov[k] = covers(c.new.tt, c.new.n);
            s.lits[k] = lits_of(c.new.tt, c.new.n);
            s.mark[c.v as usize] = epoch;
            for &f in c.new.fanins() {
                if !old.fanins().contains(&f) {
                    s.readers[f as usize].push(c.v);
                    s.refs[f as usize] += 1;
                    s.mark[f as usize] = epoch;
                }
            }
            for &f in old.fanins() {
                if !c.new.fanins().contains(&f) {
                    s.unread(f, c.v, epoch, &mut stats.freed);
                }
            }
            stats.changed += 1;
        }
        start = end;
    }
    s.fold(&mut net.outs, &mut stats.freed);
    // the live nodes, numbered again in their order
    let vars = net.n_in as usize + n;
    let mut new_var: Vec<u32> = (0..vars as u32).collect();
    let mut nodes = Vec::with_capacity(n);
    for k in 0..n {
        let v = net.n_in as usize + k;
        if s.refs[v] == 0 {
            continue;
        }
        new_var[v] = net.n_in + nodes.len() as u32;
        let old = s.nodes[k];
        let fanins: Vec<u32> = old.fanins().iter().map(|&f| new_var[f as usize]).collect();
        nodes.push(LutNode::new(&fanins, old.tt));
        stats.lits_after += u64::from(lits_of(old.tt, old.n));
    }
    net.nodes = nodes;
    for o in net.outs.iter_mut().flatten() {
        *o = 2 * new_var[(*o >> 1) as usize] + (*o & 1);
    }
    Ok(stats)
}

impl State {
    /// Folds the nodes that the step left as a constant or as one variable into their readers
    /// and into the outputs, in node order: a reader takes the variable itself and its
    /// function is written over the fanins it then has. No proof is needed: the function of
    /// every node is the same. Serial; it costs the readers of the folded nodes.
    fn fold(&mut self, outs: &mut [Result<u32, bool>], freed: &mut u64) {
        // what a folded variable is: a literal, or a constant
        let mut is = Folded(IdMap::new());
        for k in 0..self.nodes.len() {
            let v = self.n_in + k as u32;
            if self.refs[v as usize] == 0 {
                continue;
            }
            let old = self.nodes[k];
            if old.fanins().iter().any(|&f| is.get(f).is_some()) {
                // the fanins after the fold, and the function over them
                let mut vars: Vec<u32> = Vec::new();
                for &f in old.fanins() {
                    let x = match is.get(f) {
                        Some(Ok(l)) => l >> 1,
                        Some(Err(_)) => continue,
                        None => f,
                    };
                    if !vars.contains(&x) {
                        vars.push(x);
                    }
                }
                let mut tt = 0_u16;
                for r in 0..(1_u32 << vars.len()) {
                    let at = |x: u32| {
                        vars.iter()
                            .position(|&y| y == x)
                            .is_some_and(|i| (r >> i) & 1 == 1)
                    };
                    let mut row = 0;
                    for (i, &f) in old.fanins().iter().enumerate() {
                        let bit = match is.get(f) {
                            Some(Ok(l)) => at(l >> 1) ^ (l & 1 == 1),
                            Some(Err(c)) => c,
                            None => at(f),
                        };
                        row |= u32::from(bit) << i;
                    }
                    tt |= ((old.tt >> row) & 1) << r;
                }
                let new = shrink(&vars, tt);
                for &f in new.fanins() {
                    if !old.fanins().contains(&f) {
                        self.readers[f as usize].push(v);
                        self.refs[f as usize] += 1;
                    }
                }
                self.nodes[k] = new;
                for &f in old.fanins() {
                    if !new.fanins().contains(&f) {
                        self.unread(f, v, 0, freed);
                    }
                }
            }
            let now = self.nodes[k];
            match (now.n, now.tt) {
                (0, t) => is.insert(v, Err(t & 1 == 1)),
                (1, 0b10) => is.insert(v, Ok(2 * now.fanins[0])),
                (1, 0b01) => is.insert(v, Ok(2 * now.fanins[0] + 1)),
                _ => {}
            }
        }
        for o in outs.iter_mut() {
            if let Ok(l) = *o
                && let Some(to) = is.get(l >> 1)
            {
                let v = l >> 1;
                *o = match to {
                    Ok(x) => Ok(x ^ (l & 1)),
                    Err(c) => Err(c ^ (l & 1 == 1)),
                };
                if let Ok(x) = *o {
                    self.refs[(x >> 1) as usize] += 1;
                    self.is_out[(x >> 1) as usize] = true;
                }
                self.refs[v as usize] -= 1;
                if self.refs[v as usize] == 0 {
                    *freed += 1;
                    let n = self.nodes[(v - self.n_in) as usize];
                    for &f in n.fanins() {
                        self.unread(f, v, 0, freed);
                    }
                }
            }
        }
    }
}

/// What the folded variables are: a literal, or `Err` with the value of a constant.
struct Folded(IdMap<u32>);

impl Folded {
    fn get(&self, v: u32) -> Option<Result<u32, bool>> {
        self.0
            .get(v)
            .map(|x| if x < 2 { Err(x == 1) } else { Ok(x - 2) })
    }

    fn insert(&mut self, v: u32, to: Result<u32, bool>) {
        self.0.insert(
            v,
            match to {
                Ok(l) => l + 2,
                Err(c) => u32::from(c),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_kernel::run_at;

    /// The value of every variable on every row of the inputs (at most 10), 16 words each.
    fn values(net: &LutNet) -> Vec<[u64; 16]> {
        let mut val: Vec<[u64; 16]> = Vec::new();
        for i in 0..net.n_in {
            let mut w = [0_u64; 16];
            for (k, word) in w.iter_mut().enumerate() {
                for b in 0..64_u64 {
                    *word |= (((64 * k as u64 + b) >> i) & 1) << b;
                }
            }
            val.push(w);
        }
        for n in &net.nodes {
            let mut w = [0_u64; 16];
            for (k, word) in w.iter_mut().enumerate() {
                let x = |j: usize| n.fanins().get(j).map_or(0, |&f| val[f as usize][k]);
                *word = lut_word(n.tt, n.n, [x(0), x(1), x(2), x(3)]);
            }
            val.push(w);
        }
        val
    }

    fn outputs(net: &LutNet) -> Vec<[u64; 16]> {
        let val = values(net);
        net.outs
            .iter()
            .map(|o| match *o {
                Ok(l) => {
                    let mut w = val[(l >> 1) as usize];
                    if l & 1 == 1 {
                        for x in &mut w {
                            *x = !*x;
                        }
                    }
                    w
                }
                Err(v) => [if v { u64::MAX } else { 0 }; 16],
            })
            .collect()
    }

    fn net(n_in: u32, nodes: &[(&[u32], u16)], outs: &[u32]) -> LutNet {
        LutNet {
            n_in,
            nodes: nodes.iter().map(|(f, tt)| LutNode::new(f, *tt)).collect(),
            outs: outs.iter().map(|&o| Ok(o)).collect(),
        }
    }

    /// A random network: every node reads two to four lower variables with a random function.
    fn random(seed: u64, n_in: u32, nodes: usize, outs: usize) -> LutNet {
        let mut rng = Rng::new(seed);
        let mut list = Vec::new();
        for k in 0..nodes {
            let below = n_in as usize + k;
            let want = 2 + rng.below(3);
            let mut f: Vec<u32> = Vec::new();
            while f.len() < want.min(below) {
                // near variables more often, so that the cones reconverge
                let back = 1 + rng.below(below.min(12));
                let x = (below - back) as u32;
                if !f.contains(&x) {
                    f.push(x);
                }
            }
            list.push(LutNode::new(&f, rng.word() as u16));
        }
        let top = n_in + nodes as u32;
        LutNet {
            n_in,
            nodes: list,
            outs: (0..outs as u32).map(|i| Ok(2 * (top - 1 - i))).collect(),
        }
    }

    fn run(mut n: LutNet, p: &DcParams, faults: DcFaults) -> (LutNet, DcStats) {
        let st = dc_resub(&mut n, p, faults, &Job::default()).unwrap();
        (n, st)
    }

    const AND2: u16 = 0b1000;
    const OR2: u16 = 0b1110;

    #[test]
    fn the_window_has_the_cone_the_readers_and_their_roots() {
        // inputs 0..4; n4 = a & b, n5 = n4 & c, n6 = n5 | d (the node), n7 = n6 & a, n8 = n7 | n4
        let n = net(
            4,
            &[
                (&[0, 1], AND2),
                (&[4, 2], AND2),
                (&[5, 3], OR2),
                (&[6, 0], AND2),
                (&[7, 4], OR2),
            ],
            &[2 * 8],
        );
        let s = State::new(&n);
        let w = window_of(&s, 6, &DcParams::default());
        // leaves: the inputs; inner: n4, n5, then the node, then its readers n7 and n8
        assert_eq!(w.vars, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!((w.leaves, w.at), (4, 6));
        // only n8 is read from outside (the output)
        assert_eq!(w.roots, vec![8]);
        // the divisors are below the node, the nearest first: its fanins and the other fanins
        // of its readers, then theirs
        assert_eq!(w.divs, vec![5, 3, 0, 4, 2, 1]);
        // with no level of readers the node is observed everywhere and has no output side
        let w0 = window_of(
            &s,
            6,
            &DcParams {
                tfo_levels: 0,
                ..DcParams::default()
            },
        );
        assert_eq!(w0.vars, vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(w0.roots, Vec::<usize>::new());
        // one level: n7 is a root because n8, outside the set, reads it
        let w1 = window_of(
            &s,
            6,
            &DcParams {
                tfo_levels: 1,
                ..DcParams::default()
            },
        );
        assert_eq!(w1.vars[w1.at..], [6, 7]);
        assert_eq!(w1.roots, vec![w1.at + 1]);
        // no cone: the fanins of the node and of its readers are the leaves
        let small = window_of(
            &s,
            6,
            &DcParams {
                tfi_nodes: 0,
                ..DcParams::default()
            },
        );
        assert_eq!(small.vars, vec![0, 3, 4, 5, 6, 7, 8]);
        assert_eq!(small.leaves, 4);
    }

    /// The care patterns of the simulation are the rows on which an output changes with the
    /// node, and only rows that the inputs can give: checked against all rows of the network.
    #[test]
    fn the_care_patterns_are_the_rows_on_which_a_root_sees_the_node() {
        let mut checked = 0;
        for seed in 1..=30 {
            let n = random(seed, 6, 14, 2);
            let s = State::new(&n);
            let base = outputs(&n);
            for v in 6..20_u32 {
                if !s.alive(v) {
                    continue;
                }
                let p = DcParams {
                    tfo_levels: 20,
                    tfo_nodes: 100,
                    roots: 100,
                    ..DcParams::default()
                };
                let w = window_of(&s, v, &p);
                let fp = fanin_places(&s, &w);
                let sim = Sim::new(&s, &w, &fp);
                // only a window whose leaves are the inputs is the whole network (a reader of
                // the output side that may read the node is a leaf)
                if w.vars[..w.leaves].iter().any(|&x| x >= 6) {
                    continue;
                }
                checked += 1;
                // the outputs with the node complemented
                let mut flip = n.clone();
                let k = (v - 6) as usize;
                flip.nodes[k] = LutNode::new(n.nodes[k].fanins(), !n.nodes[k].tt);
                let other = outputs(&flip);
                let val = values(&n);
                for word in 0..RAND_WORDS {
                    for bit in 0..64 {
                        let row = w.vars[..w.leaves].iter().enumerate().fold(0, |r, (i, &x)| {
                            r | (((sim.val[i][word] >> bit) & 1) << x) as usize
                        });
                        let seen = (0..base.len()).any(|o| {
                            (base[o][row / 64] ^ other[o][row / 64]) >> (row % 64) & 1 == 1
                        });
                        let care = (sim.on[word] | sim.off[word]) >> bit & 1 == 1;
                        assert_eq!(care, seen, "seed {seed} node {v} row {row}");
                        let me = val[v as usize][row / 64] >> (row % 64) & 1 == 1;
                        assert_eq!(sim.val[w.at][word] >> bit & 1 == 1, me);
                    }
                }
            }
        }
        assert!(checked > 100, "{checked} windows");
    }

    #[test]
    fn a_fanin_that_no_care_pattern_needs_is_dropped() {
        // n3 = a & b, n4 = n3 & c, out = n4 | (a & b & !c)... made as n5 = n3 & !c, n6 = n4 | n5:
        // n6 is a & b, so it reads n3 alone and n4 and n5 are freed
        let n = net(
            3,
            &[
                (&[0, 1], AND2),
                (&[3, 2], AND2),
                (&[3, 2], 0b0010),
                (&[4, 5], OR2),
            ],
            &[2 * 6],
        );
        let before = outputs(&n);
        let (out, st) = run(n, &DcParams::default(), DcFaults::default());
        assert_eq!(outputs(&out), before);
        assert_eq!(out.nodes.len(), 1, "{out:?}");
        assert_eq!(out.nodes[0], LutNode::new(&[0, 1], AND2));
        assert!(st.changed >= 1 && st.freed >= 2, "{st:?}");
        assert!(st.lits_after < st.lits_before);
    }

    #[test]
    fn a_fanin_is_replaced_by_a_divisor_of_the_window() {
        // n4 = a ^ b (an output), n5 = (a ^ b) made again over a and b, read only by
        // n6 = n5 & c & d: n6 takes n4 for n5, and n5 is freed
        let n = net(
            4,
            &[
                (&[0, 1], 0b0110),
                (&[0, 1, 2], 0b0110_0110),
                (&[5, 2, 3], 0b1000_0000),
            ],
            &[2 * 4, 2 * 6],
        );
        let before = outputs(&n);
        let (out, st) = run(n, &DcParams::default(), DcFaults::default());
        assert_eq!(outputs(&out), before);
        assert_eq!(out.nodes.len(), 2, "{out:?}");
        assert_eq!(out.nodes[1], LutNode::new(&[4, 2, 3], 0b1000_0000));
        assert_eq!(st.freed, 1);
    }

    /// Two nodes that are each redundant when the other stays: both candidates are found in one
    /// batch, the second is proved again at its commit and dropped. Without the second proof
    /// the output is the constant 0.
    #[test]
    fn a_candidate_whose_window_changed_is_proved_again() {
        // n5 = a b c d, n6 = e d c b, out = (n5 & e) | (n6 & a) = a b c d e
        let n = net(
            5,
            &[
                (&[0, 1, 2, 3], 0x8000),
                (&[4, 3, 2, 1], 0x8000),
                (&[5, 4, 6, 0], 0b1111_1000_1000_1000),
            ],
            &[2 * 7],
        );
        let before = outputs(&n);
        let (out, st) = run(n.clone(), &DcParams::default(), DcFaults::default());
        assert_eq!(outputs(&out), before);
        assert!(st.proved_again >= 1 && st.dropped >= 1, "{st:?}");
        // one of the two is the constant 0 and is folded into the output node
        assert_eq!(out.nodes.len(), 2, "{out:?}");
        let bad = DcFaults {
            stale_not_checked: true,
            ..DcFaults::default()
        };
        let (wrong, _) = run(n.clone(), &DcParams::default(), bad);
        assert_ne!(outputs(&wrong), before);
        // one node a batch: every candidate is found on the network as it is, nothing is stale
        let one = DcParams {
            batch: 1,
            ..DcParams::default()
        };
        let (serial, st) = run(n, &one, bad);
        assert_eq!(outputs(&serial), before);
        assert_eq!(st.proved_again, 0);
    }

    /// The function of every output is kept on random networks, and the literals fall. A
    /// candidate that the solver refuted, kept by the fault, changes an output.
    #[test]
    fn the_outputs_are_kept_on_random_networks() {
        let (mut fell, mut caught, mut refuted) = (0, 0, 0);
        for seed in 1..=60 {
            let n = random(seed, 10, 60, 6);
            let before = outputs(&n);
            let p = DcParams {
                batch: 16,
                ..DcParams::default()
            };
            let (out, st) = run(n.clone(), &p, DcFaults::default());
            assert_eq!(outputs(&out), before, "seed {seed}");
            assert!(st.lits_after <= st.lits_before, "seed {seed}");
            fell += u32::from(st.lits_after < st.lits_before);
            refuted += st.refuted;
            let bad = DcFaults {
                takes_refuted: true,
                ..DcFaults::default()
            };
            let (wrong, _) = run(n, &p, bad);
            caught += u32::from(outputs(&wrong) != before);
        }
        assert!(fell >= 50, "the literals fell on {fell} of 60 seeds");
        assert!(refuted > 0);
        assert!(caught > 0, "no refuted candidate changed an output");
    }

    /// The caps of the window cut readers, roots and the cone at any place: the outputs are
    /// kept under every small cap, and nodes still change (so the windows are used).
    #[test]
    fn the_outputs_are_kept_under_small_caps_of_the_window() {
        let mut changed = 0;
        for seed in 1..=40_u64 {
            let n = random(seed, 8, 50, 5);
            let before = outputs(&n);
            let p = DcParams {
                tfo_levels: 1 + (seed % 3) as u32,
                tfo_nodes: 1 + (seed % 4) as usize,
                roots: 1 + (seed % 2) as usize,
                tfi_levels: 1 + (seed % 3) as u32,
                tfi_nodes: (seed % 5) as usize,
                divisors: (seed % 3) as usize,
                batch: 8,
                ..DcParams::default()
            };
            let (out, st) = run(n, &p, DcFaults::default());
            assert_eq!(outputs(&out), before, "seed {seed} {p:?}");
            changed += st.changed;
        }
        assert!(changed > 40, "{changed} nodes changed");
    }

    /// A call that the budget leaves open drops the candidate: with a budget of no conflict the
    /// candidates that need a search are counted as open and the outputs are kept; the fault
    /// keeps them, and some output changes.
    #[test]
    fn a_call_left_open_drops_the_candidate() {
        let (mut open, mut caught) = (0, 0);
        for seed in 1..=40 {
            let n = random(seed, 10, 60, 6);
            let before = outputs(&n);
            let p = DcParams {
                conflicts: 0,
                ..DcParams::default()
            };
            let (out, st) = run(n.clone(), &p, DcFaults::default());
            assert_eq!(outputs(&out), before, "seed {seed}");
            open += st.open;
            let bad = DcFaults {
                takes_open: true,
                ..DcFaults::default()
            };
            let (wrong, _) = run(n, &p, bad);
            caught += u32::from(outputs(&wrong) != before);
        }
        assert!(open > 0);
        assert!(caught > 0, "no open candidate changed an output");
    }

    /// A candidate is kept only when the literals of the network fall.
    #[test]
    fn a_candidate_that_saves_no_literal_is_not_kept() {
        let (mut more, mut total) = (0, 0);
        for seed in 1..=30 {
            let n = random(seed, 10, 60, 6);
            let before = outputs(&n);
            let (out, st) = run(n.clone(), &DcParams::default(), DcFaults::default());
            let bad = DcFaults {
                keeps_any: true,
                ..DcFaults::default()
            };
            let (any, st_any) = run(n, &DcParams::default(), bad);
            assert_eq!(outputs(&any), before, "seed {seed}");
            assert_eq!(outputs(&out), before, "seed {seed}");
            more += u32::from(st_any.changed > st.changed);
            total += u32::from(st_any.lits_after > st.lits_after);
        }
        assert!(more > 0 && total > 0, "{more} {total}");
    }

    #[test]
    fn the_result_is_the_same_at_1_8_and_16_threads() {
        let n = random(7, 10, 600, 20);
        let p = DcParams {
            batch: 32,
            ..DcParams::default()
        };
        let at =
            |threads: usize| run_at(threads, || run(n.clone(), &p, DcFaults::default())).unwrap();
        let one = at(1);
        assert!(one.1.changed > 20 && one.1.proved_again > 0, "{:?}", one.1);
        assert_eq!(outputs(&one.0), outputs(&n));
        assert_eq!(at(8), one);
        assert_eq!(at(16), one);
    }
}
