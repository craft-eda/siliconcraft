//! The levelled graph: nodes added in dependency order, then sorted by level (`Builder`), or
//! placed by level by the caller (`Graph::placed`, `Graph::ordered`).

use std::fmt;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use craft_kernel::{TASK_COST, cost_ranges_by, for_chunks_mut, for_ranges_mut, map_range};

/// A node of a [`Builder`], numbered in the order it was added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u32);

impl Id {
    /// The number of the node: 0 for the first node added.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }

    /// The id of the node in `slot` of a placed graph.
    #[must_use]
    pub fn of_slot(slot: usize) -> Id {
        Id(u32::try_from(slot).unwrap_or(u32::MAX >> 1))
    }
}

/// A fanin: a node and whether its value is complemented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge(u32);

impl Edge {
    /// The value of `id`, complemented when `inv`.
    #[must_use]
    pub fn new(id: Id, inv: bool) -> Edge {
        Edge(id.0 << 1 | u32::from(inv))
    }

    /// The node.
    #[must_use]
    pub fn id(self) -> Id {
        Id(self.0 >> 1)
    }

    /// Whether the value is complemented.
    #[must_use]
    pub fn inv(self) -> bool {
        self.0 & 1 == 1
    }
}

/// Why a node was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// A truth table has more than [`MAX_TABLE_INPUTS`] inputs.
    TooManyInputs(usize),
    /// A fanin names a node that is not in the builder yet.
    UnknownFanin(Id),
    /// The graph has more nodes than an edge can name.
    TooManyNodes,
    /// The node in this slot reads a node that is not on an earlier level.
    NotBefore(usize),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::TooManyInputs(n) => {
                write!(
                    f,
                    "a truth table has {n} inputs, at most {MAX_TABLE_INPUTS} are allowed"
                )
            }
            BuildError::UnknownFanin(id) => write!(f, "fanin {} is not a node yet", id.0),
            BuildError::TooManyNodes => f.write_str("too many nodes"),
            BuildError::NotBefore(slot) => {
                write!(
                    f,
                    "the node in slot {slot} reads a node that is not on an earlier level"
                )
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// The most inputs of a truth table: its 64 bits are the outputs of 6 inputs.
pub const MAX_TABLE_INPUTS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A row the caller fills.
    Input,
    /// All zeros.
    Zero,
    And,
    Xor,
    /// `fan0 ? fan1 : fan2`.
    Mux,
    /// The value of `fan0` in the lane before; see [`Builder::prev`].
    Prev,
    /// A truth table of `k` inputs.
    Table,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    /// The fanins as `slot << 1 | inverted`, inline, for every kind but a table. A table
    /// keeps its fanins in `Graph::fan` and `fan[0]` is the offset of the first.
    pub fan: [u32; 3],
    /// For a table: the first operation of its program in `Graph::progs`.
    pub prog: u32,
    /// For a table: the operations of its program, and the register that holds the result.
    pub plen: u8,
    pub res: u8,
    pub kind: Kind,
    pub k: u8,
}

/// The work of a node for one word, in units where an AND is 2. The split of a level by
/// cost uses it.
fn cost(node: &Node) -> u32 {
    match node.kind {
        Kind::Input | Kind::Zero => 1,
        Kind::And | Kind::Xor | Kind::Prev => 2,
        Kind::Mux => 4,
        Kind::Table => 2 + u32::from(node.k) + u32::from(node.plen),
    }
}

/// Collects nodes in dependency order (every fanin was added before its node) and sorts them
/// by level into a [`Graph`].
#[derive(Clone, Debug, Default)]
pub struct Builder {
    nodes: Vec<Node>,
    fan: Vec<u32>,
    progs: Vec<u32>,
    level: Vec<u32>,
    /// The nodes on each level.
    count: Vec<u32>,
}

impl Builder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Builder {
        Builder::default()
    }

    /// An empty builder with room for `nodes` nodes, so that adding them does not grow the node
    /// tables (the fanins of tables, which are rare, grow on demand).
    #[must_use]
    pub fn with_capacity(nodes: usize) -> Builder {
        Builder {
            nodes: Vec::with_capacity(nodes),
            fan: Vec::new(),
            progs: Vec::new(),
            level: Vec::with_capacity(nodes),
            count: Vec::new(),
        }
    }

    /// The number of nodes added.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether no node was added.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn push(&mut self, kind: Kind, prog: (u32, u8, u8), fanins: &[Edge]) -> Result<Id, BuildError> {
        let id = u32::try_from(self.nodes.len())
            .ok()
            .filter(|&n| n < 1 << 30)
            .ok_or(BuildError::TooManyNodes)?;
        // A table with no input is a constant that is computed, so it is above level 0.
        let mut level = u32::from(kind == Kind::Table);
        for e in fanins {
            let l = self
                .level
                .get(e.id().index())
                .ok_or(BuildError::UnknownFanin(e.id()))?;
            level = level.max(l + 1);
        }
        let mut fan = [0u32; 3];
        if kind == Kind::Table {
            fan[0] = u32::try_from(self.fan.len()).map_err(|_| BuildError::TooManyNodes)?;
            self.fan.extend(fanins.iter().map(|e| e.0));
        } else {
            for (d, e) in fan.iter_mut().zip(fanins) {
                *d = e.0;
            }
        }
        self.nodes.push(Node {
            fan,
            prog: prog.0,
            plen: prog.1,
            res: prog.2,
            kind,
            k: u8::try_from(fanins.len()).unwrap_or(u8::MAX),
        });
        self.level.push(level);
        let l = level as usize;
        if l >= self.count.len() {
            self.count.resize(l + 1, 0);
        }
        self.count[l] += 1;
        Ok(Id(id))
    }

    /// A row the caller fills with values.
    ///
    /// # Errors
    /// [`BuildError::TooManyNodes`].
    pub fn input(&mut self) -> Result<Id, BuildError> {
        self.push(Kind::Input, (0, 0, 0), &[])
    }

    /// A row of zeros.
    ///
    /// # Errors
    /// [`BuildError::TooManyNodes`].
    pub fn zero(&mut self) -> Result<Id, BuildError> {
        self.push(Kind::Zero, (0, 0, 0), &[])
    }

    /// `a & b`.
    ///
    /// # Errors
    /// [`BuildError::UnknownFanin`], [`BuildError::TooManyNodes`].
    pub fn and(&mut self, a: Edge, b: Edge) -> Result<Id, BuildError> {
        self.push(Kind::And, (0, 0, 0), &[a, b])
    }

    /// `a ^ b`.
    ///
    /// # Errors
    /// [`BuildError::UnknownFanin`], [`BuildError::TooManyNodes`].
    pub fn xor(&mut self, a: Edge, b: Edge) -> Result<Id, BuildError> {
        self.push(Kind::Xor, (0, 0, 0), &[a, b])
    }

    /// `s ? a : b`.
    ///
    /// # Errors
    /// [`BuildError::UnknownFanin`], [`BuildError::TooManyNodes`].
    pub fn mux(&mut self, s: Edge, a: Edge, b: Edge) -> Result<Id, BuildError> {
        self.push(Kind::Mux, (0, 0, 0), &[s, a, b])
    }

    /// The value of `a` in the cycle before: lane `l` of the row is lane `l - 1` of `a`, and lane 0
    /// of a block is the last cycle of the block before (carried by [`crate::Values::finish_block`]). The
    /// first cycle of a run has no cycle before it and reads its own value, so a toggle
    /// `x ^ prev(x)` is 0 there.
    ///
    /// # Errors
    /// [`BuildError::UnknownFanin`], [`BuildError::TooManyNodes`].
    pub fn prev(&mut self, a: Edge) -> Result<Id, BuildError> {
        self.push(Kind::Prev, (0, 0, 0), &[a])
    }

    /// A truth table: bit `m` of `tt` is the output when input `i` has the value of bit `i` of
    /// `m`. Bits of `tt` above `2^inputs` are ignored. No inputs gives the constant of bit 0.
    ///
    /// # Errors
    /// [`BuildError::TooManyInputs`], [`BuildError::UnknownFanin`], [`BuildError::TooManyNodes`].
    pub fn table(&mut self, tt: u64, inputs: &[Edge]) -> Result<Id, BuildError> {
        let k = inputs.len();
        if k > MAX_TABLE_INPUTS {
            return Err(BuildError::TooManyInputs(k));
        }
        let tt = if k == MAX_TABLE_INPUTS {
            tt
        } else {
            tt & ((1u64 << (1 << k)) - 1)
        };
        let (ops, res) = crate::prog::compile(tt, k);
        let at = u32::try_from(self.progs.len()).map_err(|_| BuildError::TooManyNodes)?;
        let len = u8::try_from(ops.len()).map_err(|_| BuildError::TooManyNodes)?;
        let res = u8::try_from(res).map_err(|_| BuildError::TooManyNodes)?;
        let id = self.push(Kind::Table, (at, len, res), inputs)?;
        self.progs.extend(ops);
        Ok(id)
    }

    /// Sorts the nodes by level (a stable sort, so inside a level they stay in the order they
    /// were added) and cuts the work of each level.
    ///
    /// The sort is one serial pass over the nodes; callers with many nodes use
    /// [`Graph::placed`] instead, where they have the levels already and the fill is parallel.
    #[must_use]
    pub fn build(mut self) -> Graph {
        let n = self.nodes.len();
        let depth = self.count.len();
        let mut start = Vec::with_capacity(depth + 1);
        start.push(0u32);
        for &c in &self.count {
            start.push(start[start.len() - 1] + c);
        }
        // slot[id]: the position of the node after the sort. One pass puts every node there.
        let mut next = start.clone();
        let mut slot = vec![0u32; n];
        let mut nodes = vec![BLANK; n];
        for ((s, node), &l) in slot.iter_mut().zip(&self.nodes).zip(&self.level) {
            let at = &mut next[l as usize];
            *s = *at;
            nodes[*at as usize] = *node;
            *at += 1;
        }
        // The fanins of a table stay where they are, so a table keeps its offset; only the
        // targets move.
        let remap = |e: &mut u32| *e = (slot[(*e >> 1) as usize] << 1) | (*e & 1);
        for e in &mut self.fan {
            remap(e);
        }
        for node in &mut nodes {
            if node.kind != Kind::Table {
                for e in &mut node.fan[..node.k as usize] {
                    remap(e);
                }
            }
        }
        Graph::finish(nodes, self.fan, self.progs, start, slot, false)
    }
}

/// What the first pass of a fill made of one chunk of slots.
struct Made {
    chunk: usize,
    /// The fanins of the tables of the chunk, in order.
    fan: Vec<u32>,
    /// The distinct (table, inputs) pairs of the chunk, sorted.
    keys: Vec<(u64, u8)>,
}

/// The table of a node that [`Spec::node`] made.
fn table_bits(x: &Node) -> u64 {
    u64::from(x.fan[1]) | u64::from(x.fan[2]) << 32
}

const BLANK: Node = Node {
    fan: [0; 3],
    prog: 0,
    plen: 0,
    res: 0,
    kind: Kind::Zero,
    k: 0,
};

/// A node of [`Graph::placed`] and [`Graph::ordered`]. The fanins are edges to slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spec {
    /// A row the caller fills.
    Input,
    /// A row of zeros.
    Zero,
    /// `a & b`.
    And(Edge, Edge),
    /// `a ^ b`.
    Xor(Edge, Edge),
    /// `s ? a : b`.
    Mux(Edge, Edge, Edge),
    /// The value of `a` in the cycle before ([`Builder::prev`]).
    Prev(Edge),
    /// A truth table of `k` inputs ([`Builder::table`]); build it with [`Spec::table`].
    Table {
        /// The table: bit `m` is the output when input `i` has the value of bit `i` of `m`.
        tt: u64,
        /// The number of inputs, at most [`MAX_TABLE_INPUTS`].
        k: u8,
        /// The first `k` are the fanins.
        fan: [Edge; MAX_TABLE_INPUTS],
    },
}

impl Spec {
    /// A table over `inputs` (at most [`MAX_TABLE_INPUTS`]; more are cut off and the node is
    /// then refused by [`Graph::placed`] as [`BuildError::TooManyInputs`]).
    #[must_use]
    pub fn table(tt: u64, inputs: &[Edge]) -> Spec {
        let mut fan = [Edge::new(Id::of_slot(0), false); MAX_TABLE_INPUTS];
        for (d, e) in fan.iter_mut().zip(inputs) {
            *d = *e;
        }
        let k = u8::try_from(inputs.len()).unwrap_or(u8::MAX);
        let tt = if inputs.len() >= MAX_TABLE_INPUTS {
            tt
        } else {
            tt & ((1u64 << (1 << inputs.len())) - 1)
        };
        Spec::Table { tt, k, fan }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the two halves of a 64 bit table"
    )]
    fn node(self) -> Node {
        let (kind, fan, k) = match self {
            Spec::Input => (Kind::Input, [0; 3], 0),
            Spec::Zero => (Kind::Zero, [0; 3], 0),
            Spec::And(a, b) => (Kind::And, [a.0, b.0, 0], 2),
            Spec::Xor(a, b) => (Kind::Xor, [a.0, b.0, 0], 2),
            Spec::Mux(s, a, b) => (Kind::Mux, [s.0, a.0, b.0], 3),
            Spec::Prev(a) => (Kind::Prev, [a.0, 0, 0], 1),
            // The table is kept in `fan[1..3]` until the programs and the fanins are placed.
            Spec::Table { tt, k, .. } => (Kind::Table, [0, tt as u32, (tt >> 32) as u32], k),
        };
        Node {
            fan,
            kind,
            k,
            ..BLANK
        }
    }
}

/// The tasks of the wide levels for one number of words, made once and kept.
#[derive(Debug)]
pub(crate) struct Plan {
    pub words: usize,
    /// Per level that is cut into tasks: the level, the tasks as node ranges inside the level,
    /// and the cut of the level's rows (`ranges[t].end * words`).
    pub wide: Vec<(usize, Vec<Range<usize>>, Vec<usize>)>,
}

/// The cached [`Plan`]. A clone starts empty.
#[derive(Debug, Default)]
pub(crate) struct PlanCache(Mutex<Option<Arc<Plan>>>);

impl Clone for PlanCache {
    fn clone(&self) -> PlanCache {
        PlanCache::default()
    }
}

/// Nodes per chunk of the placed fill and of the scan of the costs.
const CHUNK: usize = 4096;

/// Graphs of at most this many nodes are filled and scanned on the calling thread: a fill is
/// about 10 ns per node, so the pool pays back from a few hundred microseconds on.
const PAR_MIN: usize = 8 * CHUNK;

/// A levelled graph. Level 0 holds the inputs and the zero rows (which an evaluation never
/// writes), level `l` the nodes whose deepest fanin is on level `l - 1`. Rows are numbered by
/// slot, level by level. A graph of [`Graph::ordered`] is one level, run in order.
///
/// Memory: 20 bytes per node and 4 for the costs, plus the fanins of the tables.
#[derive(Clone, Debug)]
pub struct Graph {
    pub(crate) nodes: Vec<Node>,
    /// The fanins of the tables, as `slot << 1 | inverted`.
    pub(crate) fan: Vec<u32>,
    /// The programs of the tables (see `prog.rs`).
    pub(crate) progs: Vec<u32>,
    /// The first slot of each level, and the number of nodes at the end.
    pub(crate) start: Vec<u32>,
    /// The prefix sums of the node costs over all slots: `nodes + 1` entries. Empty for an
    /// ordered graph.
    pub(crate) prefix: Vec<u32>,
    /// The slot of each node of a [`Builder`]; empty for a placed graph, whose ids are slots.
    pub(crate) slot: Vec<u32>,
    /// One level whose nodes read each other, evaluated one after the other.
    pub(crate) ordered: bool,
    pub(crate) plan: PlanCache,
}

impl Graph {
    fn finish(
        nodes: Vec<Node>,
        fan: Vec<u32>,
        progs: Vec<u32>,
        start: Vec<u32>,
        slot: Vec<u32>,
        ordered: bool,
    ) -> Graph {
        let prefix = if ordered {
            Vec::new()
        } else {
            cost_prefix(&nodes)
        };
        Graph {
            nodes,
            fan,
            progs,
            start,
            prefix,
            slot,
            ordered,
            plan: PlanCache::default(),
        }
    }

    /// A graph whose nodes the caller has sorted by level: `counts[l]` nodes on level `l`,
    /// level 0 first, and `spec(slot)` the node of every slot, its fanins as edges to slots
    /// (`Edge::new(Id::of_slot(slot), inv)`). The nodes are made in parallel; a table is
    /// [`Spec::table`], and equal tables share one program. The ids of such a graph are its slots.
    ///
    /// Memory: the graph, and 8 bytes per node while the costs are scanned.
    ///
    /// # Errors
    /// [`BuildError::NotBefore`] for the lowest slot that reads a node of its own or a
    /// later level; [`BuildError::TooManyNodes`].
    pub fn placed(
        counts: &[u32],
        spec: impl Fn(usize) -> Spec + Sync,
    ) -> Result<Graph, BuildError> {
        let mut start = Vec::with_capacity(counts.len() + 1);
        let mut at = 0u32;
        start.push(0);
        for &c in counts {
            at = at.checked_add(c).ok_or(BuildError::TooManyNodes)?;
            start.push(at);
        }
        Graph::fill(start, false, spec)
    }

    /// A graph of `n` nodes in an order where every fanin comes first, run in that order on
    /// the calling thread: for a graph so small that a split into tasks costs more than it
    /// saves. The slot of a node is its position. Memory as [`Graph::placed`], without the
    /// costs.
    ///
    /// # Errors
    /// [`BuildError::NotBefore`] for the lowest node that reads itself or a later node;
    /// [`BuildError::TooManyNodes`].
    pub fn ordered(n: usize, spec: impl Fn(usize) -> Spec + Sync) -> Result<Graph, BuildError> {
        let n = u32::try_from(n).map_err(|_| BuildError::TooManyNodes)?;
        Graph::fill(vec![0, n], true, spec)
    }

    /// A graph of `n` nodes given in an order where every fanin comes first (as for
    /// [`Graph::ordered`]), sorted by level so that [`Graph::evaluate`] runs the wide levels in
    /// parallel. Returns the graph and the slot of every node: row `slot[i]` holds node `i`.
    /// `spec(i)` is node `i` with its fanins as edges to node numbers
    /// (`Edge::new(Id::of_slot(i), inv)`); the specs are made in parallel.
    ///
    /// Serial part, once per graph: the pass that gives each node its level and slot (a few
    /// operations per node, no allocation per node). Memory: the graph, the specs and the slot
    /// map, 12 bytes per node more than [`Graph::placed`].
    ///
    /// # Errors
    /// [`BuildError::NotBefore`] for the lowest node that reads itself or a later node, and
    /// those of [`Graph::placed`].
    pub fn levelled(
        n: usize,
        spec: impl Fn(usize) -> Spec + Sync,
    ) -> Result<(Graph, Vec<u32>), BuildError> {
        Graph::levelled_specs(&map_range(n, &spec))
    }

    /// [`Graph::levelled`] for a caller that holds the specs already: they are read in place,
    /// not copied, so the peak has one copy of the specs less.
    ///
    /// # Errors
    /// As [`Graph::levelled`].
    pub fn levelled_specs(specs: &[Spec]) -> Result<(Graph, Vec<u32>), BuildError> {
        let n = specs.len();
        let n32 = u32::try_from(n).map_err(|_| BuildError::TooManyNodes)?;
        let fanins = |s: &Spec| -> ([Edge; MAX_TABLE_INPUTS], usize) {
            let z = Edge::new(Id::of_slot(0), false);
            let mut f = [z; MAX_TABLE_INPUTS];
            let k = match *s {
                Spec::Input | Spec::Zero => 0,
                Spec::And(a, b) | Spec::Xor(a, b) => {
                    f[0] = a;
                    f[1] = b;
                    2
                }
                Spec::Mux(a, b, c) => {
                    f[..3].copy_from_slice(&[a, b, c]);
                    3
                }
                Spec::Prev(a) => {
                    f[0] = a;
                    1
                }
                Spec::Table { k, fan, .. } => {
                    f = fan;
                    usize::from(k).min(MAX_TABLE_INPUTS)
                }
            };
            (f, k)
        };
        let mut level = vec![0u32; n];
        let mut counts: Vec<u32> = vec![0];
        for (i, s) in specs.iter().enumerate() {
            let (f, k) = fanins(s);
            let mut l = 0u32;
            for e in &f[..k] {
                let j = e.id().index();
                if j >= i {
                    return Err(BuildError::NotBefore(i));
                }
                l = l.max(level[j] + 1);
            }
            if l == 0 && !matches!(s, Spec::Input | Spec::Zero) {
                l = 1;
            }
            level[i] = l;
            if l as usize >= counts.len() {
                counts.resize(l as usize + 1, 0);
            }
            counts[l as usize] += 1;
        }
        let mut next: Vec<u32> = Vec::with_capacity(counts.len());
        let mut at = 0u32;
        for &c in &counts {
            next.push(at);
            at += c;
        }
        let mut slot = vec![0u32; n];
        let mut by_slot = vec![0u32; n];
        for i in 0..n {
            let l = level[i] as usize;
            slot[i] = next[l];
            by_slot[next[l] as usize] = u32::try_from(i).unwrap_or(n32);
            next[l] += 1;
        }
        let remap = |e: Edge| Edge::new(Id::of_slot(slot[e.id().index()] as usize), e.inv());
        let placed = |s: usize| match specs[by_slot[s] as usize] {
            Spec::Input => Spec::Input,
            Spec::Zero => Spec::Zero,
            Spec::And(a, b) => Spec::And(remap(a), remap(b)),
            Spec::Xor(a, b) => Spec::Xor(remap(a), remap(b)),
            Spec::Mux(a, b, c) => Spec::Mux(remap(a), remap(b), remap(c)),
            Spec::Prev(a) => Spec::Prev(remap(a)),
            Spec::Table { tt, k, fan } => {
                let mut f = fan;
                for e in &mut f[..usize::from(k).min(MAX_TABLE_INPUTS)] {
                    *e = remap(*e);
                }
                Spec::Table { tt, k, fan: f }
            }
        };
        let g = Graph::placed(&counts, placed)?;
        debug_assert_eq!(g.len(), n32 as usize);
        Ok((g, slot))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the nodes, the programs, the fanins of the tables and the check of one fill, in order"
    )]
    fn fill(
        start: Vec<u32>,
        ordered: bool,
        spec: impl Fn(usize) -> Spec + Sync,
    ) -> Result<Graph, BuildError> {
        let n = start.last().copied().unwrap_or(0) as usize;
        if n >= 1 << 30 {
            return Err(BuildError::TooManyNodes);
        }
        let par = n > PAR_MIN;
        let chunks = n.div_ceil(CHUNK);
        // The nodes, a chunk of slots at a time, each slot asked once. A table keeps its fanins
        // in a list of its chunk (its node holds the offset in the list for now) and its table in
        // `fan[1..3]`; the dictionary of the distinct (table, inputs) pairs is made per chunk.
        let mut nodes = vec![BLANK; n];
        let made: std::sync::Mutex<Vec<Made>> = std::sync::Mutex::new(Vec::new());
        let first = |at: usize, dst: &mut [Node]| {
            let mut fan: Vec<u32> = Vec::new();
            let mut keys: Vec<(u64, u8)> = Vec::new();
            for (i, d) in dst.iter_mut().enumerate() {
                let sp = spec(at + i);
                *d = sp.node();
                if let Spec::Table { k, fan: edges, .. } = sp {
                    d.fan[0] = u32::try_from(fan.len()).unwrap_or(0);
                    fan.extend(
                        edges[..usize::from(k).min(MAX_TABLE_INPUTS)]
                            .iter()
                            .map(|e| e.0),
                    );
                    keys.push((table_bits(d), k));
                }
            }
            keys.sort_unstable();
            keys.dedup();
            made.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Made {
                    chunk: at / CHUNK,
                    fan,
                    keys,
                });
        };
        if par {
            for_chunks_mut(&mut nodes, CHUNK, first);
        } else {
            for (c, dst) in nodes.chunks_mut(CHUNK).enumerate() {
                first(c * CHUNK, dst);
            }
        }
        let mut made = made
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        made.sort_unstable_by_key(|m| m.chunk);
        if let Some(k) = made
            .iter()
            .flat_map(|m| m.keys.iter())
            .map(|&(_, k)| k as usize)
            .find(|&k| k > MAX_TABLE_INPUTS)
        {
            return Err(BuildError::TooManyInputs(k));
        }
        // The fanins of all tables in one list, a chunk after the other.
        let mut fan_at = Vec::with_capacity(chunks + 1);
        let mut total_fan = 0usize;
        for m in &made {
            fan_at.push(total_fan);
            total_fan += m.fan.len();
        }
        fan_at.push(total_fan);
        if u32::try_from(total_fan).is_err() {
            return Err(BuildError::TooManyNodes);
        }
        let mut keys: Vec<(u64, u8)> = made.iter().flat_map(|m| m.keys.iter().copied()).collect();
        keys.sort_unstable();
        keys.dedup();
        let compiled: Vec<(Vec<u32>, usize)> = map_par(keys.len(), keys.len() > 64, |i| {
            crate::prog::compile(keys[i].0, keys[i].1 as usize)
        });
        let mut prog_at = Vec::with_capacity(keys.len());
        let mut progs: Vec<u32> = Vec::new();
        for (ops, _) in &compiled {
            prog_at.push(progs.len());
            progs.extend_from_slice(ops);
        }
        if u32::try_from(progs.len()).is_err()
            || compiled.iter().any(|c| c.0.len() > usize::from(u8::MAX))
        {
            return Err(BuildError::TooManyNodes);
        }
        // The program, the result register and the offset of the fanins of every table node.
        let place = |at: usize, chunk: &mut [Node]| {
            let base = fan_at[at / CHUNK];
            for x in chunk.iter_mut().filter(|x| x.kind == Kind::Table) {
                let key = (table_bits(x), x.k);
                let i = keys.binary_search(&key).unwrap_or(0);
                x.fan = [u32::try_from(base + x.fan[0] as usize).unwrap_or(0), 0, 0];
                x.prog = u32::try_from(prog_at[i]).unwrap_or(0);
                x.plen = u8::try_from(compiled[i].0.len()).unwrap_or(u8::MAX);
                x.res = u8::try_from(compiled[i].1).unwrap_or(u8::MAX);
            }
        };
        if !keys.is_empty() {
            if par {
                for_chunks_mut(&mut nodes, CHUNK, place);
            } else {
                for (c, dst) in nodes.chunks_mut(CHUNK).enumerate() {
                    place(c * CHUNK, dst);
                }
            }
        }
        let mut fan = vec![0u32; total_fan];
        if total_fan > 0 {
            if par {
                for_ranges_mut(&mut fan, &fan_at, |c, dst| {
                    dst.copy_from_slice(&made[c].fan);
                });
            } else {
                for (c, m) in made.iter().enumerate() {
                    fan[fan_at[c]..fan_at[c + 1]].copy_from_slice(&m.fan);
                }
            }
        }
        drop(made);
        // Every fanin is before the level of its node (before the node, when ordered). One
        // pass in chunks; a chunk follows its levels from the level of its first slot.
        let bad = map_par(chunks, par, |c| {
            let (lo, hi) = (c * CHUNK, ((c + 1) * CHUNK).min(n));
            let mut l = start
                .partition_point(|&s| s as usize <= lo)
                .saturating_sub(1);
            for (slot, node) in nodes[lo..hi].iter().enumerate().map(|(i, x)| (lo + i, x)) {
                let bound = if ordered {
                    slot
                } else {
                    while start[l + 1] as usize <= slot {
                        l += 1;
                    }
                    start[l] as usize
                };
                let fans: &[u32] = if node.kind == Kind::Table {
                    &fan[node.fan[0] as usize..node.fan[0] as usize + node.k as usize]
                } else {
                    &node.fan[..node.k as usize]
                };
                if fans.iter().any(|&e| (e >> 1) as usize >= bound) {
                    return Some(slot);
                }
            }
            None
        });
        if let Some(slot) = bad.into_iter().flatten().next() {
            return Err(BuildError::NotBefore(slot));
        }
        Ok(Graph::finish(nodes, fan, progs, start, Vec::new(), ordered))
    }

    /// The tasks of the wide levels for `words` words per row; made on the first call and kept
    /// for as long as the number of words does not change.
    pub(crate) fn plan(&self, words: usize) -> Arc<Plan> {
        let mut cached = self
            .plan
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(p) = cached.as_ref().filter(|p| p.words == words) {
            return Arc::clone(p);
        }
        let task_cost = (TASK_COST / words as u64).max(1);
        let mut wide = Vec::new();
        for l in 1..self.depth() {
            let (s, e) = (self.start[l] as usize, self.start[l + 1] as usize);
            let prefix = &self.prefix[s..=e];
            if u64::from(prefix[e - s] - prefix[0]) + (e - s) as u64 <= task_cost {
                continue;
            }
            let ranges = cost_ranges_by(prefix, task_cost);
            let mut bounds = Vec::with_capacity(ranges.len() + 1);
            bounds.push(0);
            bounds.extend(ranges.iter().map(|r| r.end * words));
            wide.push((l, ranges, bounds));
        }
        let plan = Arc::new(Plan { words, wide });
        *cached = Some(Arc::clone(&plan));
        plan
    }

    /// The words of the programs of the tables: equal tables of a placed graph share one.
    #[must_use]
    #[doc(hidden)]
    pub fn program_len(&self) -> usize {
        self.progs.len()
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether there is no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The number of levels, the one of the inputs included.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.start.len() - 1
    }

    /// The number of nodes on level `l`.
    ///
    /// # Panics
    /// When `l` is not a level.
    #[must_use]
    pub fn width(&self, l: usize) -> usize {
        (self.start[l + 1] - self.start[l]) as usize
    }

    /// The row of a node.
    ///
    /// # Panics
    /// When `id` is not a node of the builder this graph came from. The ids of a placed graph
    /// are its slots.
    #[must_use]
    pub fn slot(&self, id: Id) -> usize {
        if self.slot.is_empty() {
            assert!(id.index() < self.len(), "not a node of this graph");
            return id.index();
        }
        self.slot[id.index()] as usize
    }
}

/// The prefix sums of the costs of `nodes`: `nodes + 1` entries, the chunks summed and written
/// in parallel. A total that does not fit `u32` falls back to one unit per node, which only
/// changes how the tasks are balanced.
fn cost_prefix(nodes: &[Node]) -> Vec<u32> {
    let n = nodes.len();
    let sums = map_par(n.div_ceil(CHUNK), n > PAR_MIN, |c| {
        nodes[c * CHUNK..((c + 1) * CHUNK).min(n)]
            .iter()
            .map(|x| u64::from(cost(x)))
            .sum::<u64>()
    });
    let mut starts = Vec::with_capacity(sums.len());
    let mut acc = 0u64;
    for s in sums {
        starts.push(acc);
        acc += s;
    }
    let unit = u32::try_from(acc).is_err();
    let mut out = vec![0u32; n + 1];
    let fill = |at: usize, dst: &mut [u32]| {
        if dst.is_empty() {
            return;
        }
        let mut run = if unit {
            u32::try_from(at).unwrap_or(0)
        } else {
            u32::try_from(starts[at / CHUNK]).unwrap_or(0)
        };
        for (d, x) in dst.iter_mut().zip(&nodes[at..]) {
            run += if unit { 1 } else { cost(x) };
            *d = run;
        }
    };
    if n > PAR_MIN {
        for_chunks_mut(&mut out[1..], CHUNK, fill);
    } else {
        fill(0, &mut out[1..]);
    }
    out
}

/// `f(i)` for `i` in `0..n`: in parallel when `par`, else on the calling thread, so that a
/// graph of one chunk never touches the pool.
fn map_par<R: Send>(n: usize, par: bool, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    if par {
        map_range(n, f)
    } else {
        (0..n).map(f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph of `n` nodes on levels of 3: inputs, then AND, XOR and MUX in turn, each reading
    /// the three nodes of the level before.
    fn graph(n: usize) -> Graph {
        let at = |s: usize| Edge::new(Id::of_slot(s), s.is_multiple_of(2));
        let spec = |s: usize| match s {
            0..=2 => Spec::Input,
            s => {
                let base = s - s % 3;
                match s % 3 {
                    0 => Spec::And(at(base - 1), at(base - 2)),
                    1 => Spec::Xor(at(base - 2), at(base - 3)),
                    _ => Spec::Mux(at(base - 1), at(base - 2), at(base - 3)),
                }
            }
        };
        let mut counts = vec![3u32; n / 3];
        counts.push(u32::try_from(n % 3).unwrap());
        Graph::placed(&counts, spec).unwrap()
    }

    #[test]
    fn the_cost_prefix_is_the_running_sum_of_the_node_costs_in_the_parallel_path_too() {
        // Below, at and above `PAR_MIN`, so that both the serial and the chunked scan run.
        for n in [3, 300, PAR_MIN, PAR_MIN + 1, 3 * PAR_MIN + 7] {
            let g = graph(n);
            assert_eq!(g.prefix.len(), n + 1);
            assert_eq!(g.prefix[0], 0);
            for (i, node) in g.nodes.iter().enumerate() {
                assert_eq!(g.prefix[i + 1] - g.prefix[i], cost(node), "n {n} node {i}");
            }
        }
    }
}
