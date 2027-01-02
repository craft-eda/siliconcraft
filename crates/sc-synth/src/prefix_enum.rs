//! Prefix graphs of few nodes under input arrival levels, output required levels and a bound on
//! the fanout, by the bottom-up enumeration of Roy, Choudhury, Puri and Pan \[@roy14adder\].
//!
//! The paper builds the prefix graphs of `n + 1` bits from those of `n` bits. Each graph is a
//! list of nodes `(i : j)`, the group of the bits `j..=i`, and each node has two operands: the
//! trivial one, the most recent node with the same most significant bit (the input bit `i` for
//! the first), and the non-trivial one, a node (or an input) whose most significant bit is one
//! below the least significant bit of the trivial operand \[@roy14adder, sec. III\]. The bits of
//! the graph of `n` bits are therefore a chain of nodes for each bit, and the graphs of `n + 1`
//! bits are the graphs of `n` bits with every chain that the new bit can have: each step of the
//! chain picks its non-trivial operand among the nodes of the bit below the trivial operand. Any
//! graph is listed once (Theorem 1 of the paper; the sequence of the paper is the order of the
//! nodes here, bit by bit and chain by chain).
//!
//! The search space is cut as the paper does:
//!
//! - level pruning: a node whose level is above the required level of its bit is not built. The
//!   level of a node is one more than the later of its operands in the paper; here
//!   [`Options::hi_step`] and [`Options::lo_step`] are what the high and the low operand add, so
//!   that the recurrence of Held and Spirkl \[@heldspirkl14, Prop. 2.1\], `max(lo + 2, hi + 1)`,
//!   is the same search. An input is at the level of its arrival;
//! - dynamic size pruning: only the graphs of `n` bits of at most the least size seen plus `Δ`
//!   ([`Options::epsilon`]) go on, and while the graphs of `n + 1` bits are built the bound
//!   follows the least size found so far (the "delete as early as possible" of the paper);
//! - repeatability pruning with `R = 1`: no two nodes of one bit follow each other with an input
//!   as the non-trivial operand of the second (Lemma 2 of the paper: a repeated index has an input
//!   as its non-trivial operand), so only the first node of a chain has an input as its
//!   non-trivial operand;
//! - the maximum fanout of a node, input bits included: a node that more than
//!   [`Options::fanout`] nodes would read is not built (the paper's "maximum node fanout",
//!   \[@roy14adder, sec. IV\]);
//! - the prefix structure restriction of the paper (sec. III-D4, [`Options::structure`]): the
//!   first columns hold the balanced tree of their bits (the first `ctz(c + 1)` nodes of column
//!   `c` are the aligned blocks that end at it), no node takes a non-trivial operand from above
//!   the base node of a column (Lemma 4), an even column keeps only the extensions with the fewest
//!   nodes (Theorem 3) and a width of `2^p + 2^q` keeps only the least size (Theorem 2).
//!   The restriction ends at its columns: a column above them takes any node, as the paper says
//!   ("we remove the prefix structure restriction after 32 bit").
//!
//! The restriction only cuts the search: every graph it leaves is a prefix graph that meets the
//! levels. The paper restricts the columns of a power of two width up to the width, and for a
//! level bound above `log2 n` the columns up to the power of two below `n` (its example: 64 bits
//! with more than 6 levels, the restriction ends after 32 bits). It does not say how many columns
//! it takes for the other widths, so the search is run with the restriction on the columns below
//! each of a few points and the least size of them goes on ([`restriction_points`]).
//!
//! Departures, stated on the design page: the paper stores "a fixed number" of graphs for each
//! size without giving it; with [`Options::keep`] `None` every graph within `Δ` is stored, and
//! with `Some(k)` the first `k` of each size in the order of the enumeration (our rule, for the
//! searches whose counts explode: a bound on the fanout or the tracks). A search that would store
//! more than [`Options::max_graphs`] graphs is given up (the paper has 72 GB). The optional bound
//! on the wiring tracks ([`Options::one_track`], at most one wire at a level over a cut, the
//! `t = 0` of the taxonomy of Harris \[@harris03\]) is a pruning rule of the kind the paper names
//! for wire constraints, with this repository's definition of a track ([`PrefixGraph::tracks`]).
//!
//! Limits: widths and levels above [`MAX_LEVEL`] are refused (`None`), so the 16 bit fields of a
//! node cannot overflow.
//!
//! Cost and parallelism: one task per parent graph of a wave of the graphs of `n` bits (the
//! graphs of the wave are expanded in parallel and merged in the order of the parents, so the
//! result is the same at any thread count); the restriction points run one after the other.
//! A graph is stored as its parent and the non-trivial operands of its last bit (4 bytes a node),
//! rebuilt when it is expanded, so the memory is at most `max_graphs` graphs of about 40 bytes
//! plus one wave of candidates and the working graph of each task (`O(m)` nodes of 16 bytes).

use crate::prefix::PrefixGraph;
use craft_kernel::map_range;
use std::collections::BTreeMap;

/// The widest adder and the highest level the enumeration takes.
pub const MAX_LEVEL: u32 = 60_000;

/// The settings of the enumeration.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `Δ` of the paper: the graphs of a width within this many nodes of the least size go on.
    pub epsilon: u32,
    /// The graphs kept for each size: `None` keeps all of them (the paper keeps "a fixed number"
    /// without giving it), `Some(k)` the first `k` in the order of the enumeration.
    pub keep: Option<usize>,
    /// The most nodes (inputs included) that read one node.
    pub fanout: usize,
    /// At most one wiring track ([`PrefixGraph::tracks`]) at every level.
    pub one_track: bool,
    /// The prefix structure restriction of the paper (sec. III-D4, Lemma 4), for uniform
    /// arrivals, at the points of [`restriction_points`].
    pub structure: bool,
    /// Run the restriction on exactly the columns below this one, instead of the points of
    /// [`restriction_points`] (the restriction applies when `structure` is set or this is `Some`).
    pub restrict_below: Option<usize>,
    /// The most graphs one search stores, all widths together (about 40 bytes each). A search
    /// that would hold more is given up, as one with no graph (`enumerate` then tries the other
    /// restriction points). The paper has no such bound and a machine of 72 GB.
    pub max_graphs: usize,
    /// The graphs of each size above the least that [`Found::band`] carries, the first in the
    /// order of the enumeration (0: none).
    pub band: usize,
    /// What the high operand of a node adds to the level (the paper: 1).
    pub hi_step: u32,
    /// What the low operand of a node adds to the level (the paper: 1; Held and Spirkl: 2).
    pub lo_step: u32,
}

impl Default for Options {
    /// The paper: `Δ = 3`, the level of a node one above its later operand, every graph kept, no
    /// bound on the fanout or the tracks and no structure restriction.
    fn default() -> Options {
        Options {
            epsilon: 3,
            keep: None,
            fanout: usize::MAX,
            one_track: false,
            structure: false,
            restrict_below: None,
            band: 0,
            max_graphs: 48_000_000,
            hi_step: 1,
            lo_step: 1,
        }
    }
}

/// The arrival level of each input bit and the required level of each output bit.
#[derive(Copy, Clone, Debug)]
pub struct Levels<'a> {
    /// The level at which each input bit is ready.
    pub arrival: &'a [u32],
    /// The level that the output of each bit must not pass.
    pub required: &'a [u32],
}

/// The graphs of least size that the search found, all of the same size.
#[derive(Clone, Debug)]
pub struct Found {
    /// The number of nodes of each graph.
    pub size: usize,
    /// The graphs of that size in the order of the enumeration.
    pub graphs: Vec<PrefixGraph>,
    /// The graphs of the sizes above it within `Δ`, `(size, graph)` by size then in the order of
    /// the enumeration.
    pub band: Vec<(usize, PrefixGraph)>,
}

/// One node: the group `(bit : lsb)`.
#[derive(Copy, Clone, Debug)]
struct Node {
    bit: u16,
    lsb: u16,
    /// The level of the node from the arrival levels of the inputs.
    level: u16,
    /// The levels of the node from inputs at 0, as [`PrefixGraph::cell_levels`] counts them.
    plain: u16,
    /// The nodes that read it.
    fanout: u16,
    /// The non-trivial operand: an input (the bit) or `inputs + node index`.
    ntf: u32,
}

/// A wire: the low operand `cell` read at a level, from its bit up to the highest reader.
#[derive(Copy, Clone, Debug)]
struct Wire {
    cell: u32,
    low: u16,
    high: u16,
}

/// The prefix graph of the first bits.
#[derive(Clone, Debug)]
struct Net {
    nodes: Vec<Node>,
    /// `first[b]` is the index of the first node of bit `b`; the chain of bit `b` is
    /// `first[b]..first[b + 1]`.
    first: Vec<u32>,
    /// The readers of each input.
    in_fanout: Vec<u16>,
    /// The wires of each level of [`Node::plain`].
    wires: Vec<Vec<Wire>>,
}

/// The inputs of one search.
struct Ctx<'a> {
    m: usize,
    levels: Levels<'a>,
    opts: Options,
    /// The columns below this one keep the prefix structure restriction (0: none).
    restrict: usize,
}

impl Ctx<'_> {
    fn level(&self, net: &Net, cell: u32) -> u32 {
        if (cell as usize) < self.m {
            self.levels.arrival[cell as usize]
        } else {
            u32::from(net.nodes[cell as usize - self.m].level)
        }
    }

    fn plain(&self, net: &Net, cell: u32) -> u16 {
        if (cell as usize) < self.m {
            0
        } else {
            net.nodes[cell as usize - self.m].plain
        }
    }

    fn lsb(&self, net: &Net, cell: u32) -> u16 {
        if (cell as usize) < self.m {
            u16::try_from(cell).unwrap_or(u16::MAX)
        } else {
            net.nodes[cell as usize - self.m].lsb
        }
    }

    fn bit(&self, net: &Net, cell: u32) -> u16 {
        if (cell as usize) < self.m {
            u16::try_from(cell).unwrap_or(u16::MAX)
        } else {
            net.nodes[cell as usize - self.m].bit
        }
    }

    fn fanout(&self, net: &Net, cell: u32) -> u16 {
        if (cell as usize) < self.m {
            net.in_fanout[cell as usize]
        } else {
            net.nodes[cell as usize - self.m].fanout
        }
    }

    fn bump(&self, net: &mut Net, cell: u32, by: i32) {
        let slot = if (cell as usize) < self.m {
            &mut net.in_fanout[cell as usize]
        } else {
            &mut net.nodes[cell as usize - self.m].fanout
        };
        *slot = u16::try_from(i32::from(*slot) + by).unwrap_or(0);
    }

    /// The levels of the base node of column `c` under the prefix structure restriction: the
    /// aligned block of the largest size that ends at `c`, `ctz(c + 1)` levels.
    fn base_level(&self, c: usize) -> usize {
        if c < self.restrict {
            (c + 1).trailing_zeros() as usize
        } else {
            0
        }
    }

    /// The cells that can be the non-trivial operand of step `step` (from 1) of the chain of
    /// column `n`, whose trivial operand has the least significant bit `lsb`, the last node of a
    /// chain (the longest group) first. The first node of a chain may take the input bit, later
    /// ones only nodes (`R = 1`). Under the prefix structure restriction the first `ctz(n + 1)`
    /// nodes of a column are the aligned blocks that end at it, each taking the base node of the
    /// column below it, and no later node takes a node above the base node of its column.
    fn operands(&self, net: &Net, n: usize, step: usize, lsb: u16) -> Vec<u32> {
        let j = usize::from(lsb) - 1;
        let chain = |c: usize| {
            if c + 1 < net.first.len() {
                (net.first[c] as usize, net.first[c + 1] as usize)
            } else {
                (net.nodes.len(), net.nodes.len())
            }
        };
        let cell = |k: usize| u32::try_from(self.m + k).unwrap_or(u32::MAX);
        let (a, b) = chain(j);
        let forced = if n < self.restrict {
            (n + 1).trailing_zeros() as usize
        } else {
            0
        };
        if step <= forced {
            if step == 1 {
                return vec![u32::try_from(j).unwrap_or(u32::MAX)];
            }
            // The base node of column `j`: its `step - 1`-th node.
            let at = a + (step - 2);
            return if at < b { vec![cell(at)] } else { Vec::new() };
        }
        // The restriction ends at its columns: a column above them takes any node.
        let base = if n < self.restrict {
            self.base_level(j)
        } else {
            0
        };
        let from = a + base.saturating_sub(1);
        let mut out: Vec<u32> = (from..b).rev().map(cell).collect();
        if step == 1 && base == 0 {
            out.push(u32::try_from(j).unwrap_or(u32::MAX));
        }
        out
    }
}

/// A graph of one more bit that a search found: the graph it extends (an index into the graphs of
/// the width before) and the non-trivial operands of its chain, `pool[off..off + len]`.
#[derive(Copy, Clone, Debug)]
struct Child {
    parent: u32,
    len: u32,
    off: usize,
}

/// The graphs of each size, in the order they were found. A graph is only its chain and its
/// parent (4 bytes for each node of the chain), never a copy of the whole graph.
#[derive(Default)]
struct Bucket {
    pool: Vec<u32>,
    by_size: BTreeMap<usize, Vec<Child>>,
}

impl Bucket {
    /// Adds a graph unless `keep` graphs of its size are held.
    fn offer(&mut self, size: usize, parent: u32, links: &[u32], keep: Option<usize>) {
        let list = self.by_size.entry(size).or_default();
        if keep.is_none_or(|k| list.len() < k) {
            list.push(Child {
                parent,
                len: u32::try_from(links.len()).unwrap_or(u32::MAX),
                off: self.pool.len(),
            });
            self.pool.extend_from_slice(links);
        }
    }

    /// Drops the sizes above `cap`.
    fn drop_above(&mut self, cap: usize) {
        drop(self.by_size.split_off(&cap.saturating_add(1)));
    }

    /// Keeps only the least size.
    fn keep_least(&mut self) {
        if let Some(&least) = self.by_size.keys().next() {
            drop(self.by_size.split_off(&(least + 1)));
        }
    }

    fn is_empty(&self) -> bool {
        self.by_size.is_empty()
    }

    fn count(&self) -> usize {
        self.by_size.values().map(Vec::len).sum()
    }
}

/// The best size found so far while one parent is expanded, and the graphs of each size.
struct Sink {
    parent: u32,
    best: usize,
    epsilon: usize,
    keep: Option<usize>,
    graphs: Bucket,
}

impl Sink {
    fn new(parent: u32, best: usize, epsilon: usize, opts: &Options) -> Sink {
        Sink {
            parent,
            best,
            epsilon,
            keep: opts.keep,
            graphs: Bucket::default(),
        }
    }

    /// The largest size that can still be kept.
    fn cap(&self) -> usize {
        self.best.saturating_add(self.epsilon)
    }

    /// Takes the graph `net` of bit `n` (its chain is the nodes from `net.first[n]`).
    fn push(&mut self, net: &Net, n: usize) {
        let size = net.nodes.len();
        if size > self.cap() {
            return;
        }
        if size < self.best {
            self.best = size;
            let cap = self.cap();
            self.graphs.drop_above(cap);
        }
        let from = net.first[n] as usize;
        let links: Vec<u32> = net.nodes[from..].iter().map(|x| x.ntf).collect();
        self.graphs.offer(size, self.parent, &links, self.keep);
    }
}

/// The graphs of one width, ordered by size and then as they were found, as the chains of their
/// last bit on a graph of the width before.
struct Layer {
    entries: Vec<Entry>,
    pool: Vec<u32>,
}

/// One graph of a [`Layer`].
#[derive(Copy, Clone, Debug)]
struct Entry {
    off: usize,
    size: u32,
    parent: u32,
    len: u32,
}

impl Layer {
    /// The graph of the one bit 0: no node.
    fn start() -> Layer {
        Layer {
            entries: vec![Entry {
                off: 0,
                size: 0,
                parent: 0,
                len: 0,
            }],
            pool: Vec::new(),
        }
    }

    fn of(bucket: &Bucket) -> Layer {
        let mut entries = Vec::new();
        let mut pool = Vec::new();
        for (&size, list) in &bucket.by_size {
            for c in list {
                entries.push(Entry {
                    off: pool.len(),
                    size: u32::try_from(size).unwrap_or(u32::MAX),
                    parent: c.parent,
                    len: c.len,
                });
                pool.extend_from_slice(&bucket.pool[c.off..c.off + c.len as usize]);
            }
        }
        Layer { entries, pool }
    }

    fn chain(&self, e: &Entry) -> &[u32] {
        &self.pool[e.off..e.off + e.len as usize]
    }
}

/// The graph of `width` bits that is entry `idx` of `layers[width - 1]`: the chains of its bits
/// put on the empty graph again, each node by [`add`] (the bounds hold as they did when it was
/// found, so every node is accepted).
fn rebuild(ctx: &Ctx<'_>, layers: &[Layer], width: usize, idx: usize) -> Net {
    let mut chains: Vec<&[u32]> = Vec::with_capacity(width);
    let mut at = idx;
    for w in (2..=width).rev() {
        let layer = &layers[w - 1];
        let e = layer.entries[at];
        chains.push(layer.chain(&e));
        at = e.parent as usize;
    }
    let mut net = Net {
        nodes: Vec::new(),
        first: vec![0, 0],
        in_fanout: vec![0; ctx.m],
        wires: Vec::new(),
    };
    for (k, chain) in chains.iter().rev().enumerate() {
        let n = k + 1;
        let mut tf = u32::try_from(n).unwrap_or(u32::MAX);
        for &ntf in *chain {
            if add(ctx, &mut net, n, tf, ntf).is_none() {
                break;
            }
            tf = u32::try_from(ctx.m + net.nodes.len() - 1).unwrap_or(u32::MAX);
        }
        net.first
            .push(u32::try_from(net.nodes.len()).unwrap_or(u32::MAX));
    }
    net
}

/// Builds the chains of bit `n` on `net` below `tf`, calling `sink` for each complete graph.
fn grow(ctx: &Ctx<'_>, net: &mut Net, n: usize, tf: u32, step: usize, sink: &mut Sink) {
    let lsb = ctx.lsb(net, tf);
    if lsb == 0 {
        net.first
            .push(u32::try_from(net.nodes.len()).unwrap_or(u32::MAX));
        sink.push(net, n);
        net.first.pop();
        return;
    }
    for ntf in ctx.operands(net, n, step, lsb) {
        if net.nodes.len() + 1 > sink.cap() {
            return;
        }
        if let Some(undo) = add(ctx, net, n, tf, ntf) {
            let cell = u32::try_from(ctx.m + net.nodes.len() - 1).unwrap_or(u32::MAX);
            grow(ctx, net, n, cell, step + 1, sink);
            remove(ctx, net, tf, ntf, &undo);
        }
    }
}

/// What [`add`] changed besides the node, to undo it.
struct Undo {
    wires: Option<(usize, usize, Option<u16>)>,
}

/// Adds the node of bit `n` with the operands `tf` and `ntf`, `None` when a bound refuses it.
fn add(ctx: &Ctx<'_>, net: &mut Net, n: usize, tf: u32, ntf: u32) -> Option<Undo> {
    let level = ctx
        .level(net, tf)
        .saturating_add(ctx.opts.hi_step)
        .max(ctx.level(net, ntf).saturating_add(ctx.opts.lo_step));
    if level > ctx.levels.required[n] {
        return None;
    }
    let level = u16::try_from(level).ok()?;
    let cap = u16::try_from(ctx.opts.fanout).unwrap_or(u16::MAX);
    if ctx.fanout(net, tf) >= cap || ctx.fanout(net, ntf) >= cap {
        return None;
    }
    let plain = ctx
        .plain(net, tf)
        .max(ctx.plain(net, ntf))
        .saturating_add(1);
    let mut undo = Undo { wires: None };
    if ctx.opts.one_track {
        let low = ctx.bit(net, ntf);
        let high = u16::try_from(n).unwrap_or(u16::MAX);
        let level = usize::from(plain);
        if net.wires.len() <= level {
            net.wires.resize(level + 1, Vec::new());
        }
        // The wire of this low operand at this level reaches up to the new node; it must not
        // share a cut with the wire of any other low operand at the level.
        let mut own = None;
        for (w, wire) in net.wires[level].iter().enumerate() {
            if wire.cell == ntf {
                own = Some(w);
            } else if wire.high > low.max(wire.low) {
                return None;
            }
        }
        if let Some(w) = own {
            let old = net.wires[level][w].high;
            net.wires[level][w].high = high;
            undo.wires = Some((level, w, Some(old)));
        } else {
            net.wires[level].push(Wire {
                cell: ntf,
                low,
                high,
            });
            let w = net.wires[level].len() - 1;
            undo.wires = Some((level, w, None));
        }
    }
    ctx.bump(net, tf, 1);
    ctx.bump(net, ntf, 1);
    let lsb = ctx.lsb(net, ntf);
    net.nodes.push(Node {
        bit: u16::try_from(n).unwrap_or(u16::MAX),
        lsb,
        level,
        plain,
        fanout: 0,
        ntf,
    });
    Some(undo)
}

/// Takes the node that [`add`] made out again.
fn remove(ctx: &Ctx<'_>, net: &mut Net, tf: u32, ntf: u32, undo: &Undo) {
    net.nodes.pop();
    ctx.bump(net, tf, -1);
    ctx.bump(net, ntf, -1);
    if let Some((level, w, old)) = undo.wires {
        match old {
            Some(high) => net.wires[level][w].high = high,
            None => {
                net.wires[level].pop();
            }
        }
    }
}

/// All graphs of `n + 1` bits made from entry `idx` of the graphs of `n` bits that the sink keeps.
/// Under the prefix structure restriction an even bit takes only the extensions that add the
/// fewest nodes (the greedy construction of Theorem 3 of the paper).
fn expand(ctx: &Ctx<'_>, layers: &[Layer], idx: usize, n: usize, bounds: (usize, usize)) -> Bucket {
    let mut net = rebuild(ctx, layers, n, idx);
    let parent = u32::try_from(idx).unwrap_or(u32::MAX);
    let mut sink = Sink::new(parent, bounds.0, bounds.1, &ctx.opts);
    grow(
        ctx,
        &mut net,
        n,
        u32::try_from(n).unwrap_or(u32::MAX),
        1,
        &mut sink,
    );
    let mut out = sink.graphs;
    if n < ctx.restrict && n.is_multiple_of(2) {
        out.keep_least();
    }
    out
}

/// Whether `x` is `2^p + 2^q` (a power of two is `2^(p-1) + 2^(p-1)`).
fn two_powers(x: usize) -> bool {
    x.count_ones() <= 2 && x >= 2
}

/// The numbers of columns the prefix structure restriction is run on for `m` bits, the most
/// columns first: all `m`, the largest power of two below `m` and its half. The paper takes the
/// power of two below `m` for a level bound above `log2 m` (and all columns for a power of two
/// width at `log2 m` levels); a smaller number of columns leaves a larger search and a size no
/// larger, and the paper does not say how many columns it uses for the other widths, so they are
/// all tried, and a search that outgrows [`Options::max_graphs`] is given up.
#[must_use]
pub fn restriction_points(m: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if m >= 2 {
        out.push(m);
    }
    let mut p = m.next_power_of_two() / 2;
    for _ in 0..2 {
        if p >= 4 && p < m {
            out.push(p);
        }
        p /= 2;
    }
    out
}

/// The graphs of least size over `levels.arrival.len()` bits, whose bit `i` is ready by
/// `levels.required[i]` with the inputs ready at `levels.arrival`, within `opts`, and the graphs
/// of the sizes up to `Δ` above it (at most [`Options::band`] of each); `None` when no graph of the
/// search meets the bounds, when every restriction point outgrows [`Options::max_graphs`], or when
/// the width or a level is above [`MAX_LEVEL`].
#[must_use]
pub fn enumerate(levels: Levels<'_>, opts: Options) -> Option<Found> {
    let m = levels.arrival.len();
    if m == 0 || m > MAX_LEVEL as usize || levels.required.len() != m {
        return None;
    }
    if levels
        .arrival
        .iter()
        .chain(levels.required)
        .any(|&l| l > MAX_LEVEL)
    {
        return None;
    }
    let points = match opts.restrict_below {
        Some(r) => vec![r.min(m)],
        None if opts.structure => restriction_points(m),
        None => vec![0],
    };
    // The points one after the other (the search of each is parallel inside), so that the memory
    // is that of one search.
    let mut found: Vec<Found> = points
        .iter()
        .filter_map(|&r| search(levels, opts, r))
        .collect();
    let size = found.iter().map(|f| f.size).min()?;
    // The graphs of every run, by size, without repeats: those of the least size, then the band.
    let mut all: Vec<(usize, PrefixGraph)> = Vec::new();
    for f in found.drain(..) {
        let own = f.graphs.into_iter().map(|g| (f.size, g));
        for (sz, g) in own.chain(f.band) {
            if sz <= size + opts.epsilon as usize && !all.contains(&(sz, g.clone())) {
                all.push((sz, g));
            }
        }
    }
    all.sort_by_key(|(sz, _)| *sz);
    let split = all.partition_point(|(sz, _)| *sz == size);
    let mut band = all.split_off(split);
    // At most `band` of each size, the first in the order of the points and of the search.
    let mut at = 0;
    let mut count = 0;
    band.retain(|(sz, _)| {
        if *sz != at {
            at = *sz;
            count = 0;
        }
        count += 1;
        count <= opts.band
    });
    let graphs = all.into_iter().map(|(_, g)| g).collect();
    Some(Found { size, graphs, band })
}

/// One search with the structure restriction on the columns below `restrict`.
fn search(levels: Levels<'_>, opts: Options, restrict: usize) -> Option<Found> {
    let m = levels.arrival.len();
    let ctx = Ctx {
        m,
        levels,
        opts,
        restrict,
    };
    // Bit 0 is an input that is its own output.
    if levels.arrival[0] > levels.required[0] {
        return None;
    }
    let mut layers: Vec<Layer> = vec![Layer::start()];
    let mut stored = 0usize;
    for n in 1..m {
        let mut next = Bucket::default();
        let mut best = usize::MAX / 2;
        // Theorem 2 of the paper: for a width that is `2^p + 2^q` only the least size goes on.
        let epsilon = if n < ctx.restrict && two_powers(n + 1) {
            0
        } else {
            opts.epsilon as usize
        };
        // The parents in the order of size, in waves, so that the candidates of one wave are all
        // that is held besides the graphs of the widths.
        let parents = layers[n - 1].entries.len();
        let wave = 64;
        let mut at = 0;
        while at < parents {
            let end = (at + wave).min(parents);
            let parts = map_range(end - at, |k| {
                expand(&ctx, &layers, at + k, n, (best, epsilon))
            });
            for part in parts {
                for (&size, list) in &part.by_size {
                    if size < best {
                        best = size;
                        next.drop_above(best + epsilon);
                    }
                    if size <= best + epsilon {
                        for c in list {
                            let links = &part.pool[c.off..c.off + c.len as usize];
                            next.offer(size, c.parent, links, opts.keep);
                        }
                    }
                }
            }
            at = end;
            if stored + next.count() > opts.max_graphs {
                return None;
            }
        }
        if next.is_empty() {
            return None;
        }
        stored += next.count();
        layers.push(Layer::of(&next));
    }
    let last = &layers[m - 1];
    let size = last.entries.first()?.size;
    let mut graphs = Vec::new();
    let mut band: Vec<(usize, PrefixGraph)> = Vec::new();
    let mut in_band = 0;
    let mut prev = size;
    for (idx, e) in last.entries.iter().enumerate() {
        if e.size == size {
            graphs.push(to_graph(&ctx, &rebuild(&ctx, &layers, m, idx)));
            continue;
        }
        if e.size != prev {
            prev = e.size;
            in_band = 0;
        }
        if in_band < opts.band {
            in_band += 1;
            let g = to_graph(&ctx, &rebuild(&ctx, &layers, m, idx));
            band.push((e.size as usize, g));
        }
    }
    Some(Found {
        size: size as usize,
        graphs,
        band,
    })
}

/// The [`PrefixGraph`] of a net: the nodes in the order of the bits, each cell after its operands.
fn to_graph(ctx: &Ctx<'_>, net: &Net) -> PrefixGraph {
    let m = ctx.m;
    let mut combs = Vec::with_capacity(net.nodes.len());
    let mut top: Vec<usize> = (0..m).collect();
    for (k, node) in net.nodes.iter().enumerate() {
        let bit = usize::from(node.bit);
        // The trivial operand: the previous node of the bit, or the input.
        let chain_start = net.first[bit] as usize;
        let tf = if k == chain_start { bit } else { m + k - 1 };
        combs.push((tf, node.ntf as usize));
        top[bit] = m + k;
    }
    PrefixGraph { combs, top }
}
