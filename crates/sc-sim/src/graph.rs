//! The levelled graph: nodes added in dependency order, then sorted by level.

use std::fmt;

/// A node of a [`Builder`], numbered in the order it was added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u32);

impl Id {
    /// The number of the node: 0 for the first node added.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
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
    /// A truth table of `k` inputs.
    Table,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    /// The first fanin in `Graph::fan`.
    pub fan: u32,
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
        Kind::And | Kind::Xor => 2,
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
}

impl Builder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Builder {
        Builder::default()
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
        let fan = u32::try_from(self.fan.len()).map_err(|_| BuildError::TooManyNodes)?;
        self.fan.extend(fanins.iter().map(|e| e.0));
        self.nodes.push(Node {
            fan,
            prog: prog.0,
            plen: prog.1,
            res: prog.2,
            kind,
            k: u8::try_from(fanins.len()).unwrap_or(u8::MAX),
        });
        self.level.push(level);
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
    #[must_use]
    pub fn build(self) -> Graph {
        let n = self.nodes.len();
        let depth = self
            .level
            .iter()
            .copied()
            .max()
            .map_or(0, |m| m as usize + 1);
        let mut start = vec![0u32; depth + 1];
        for &l in &self.level {
            start[l as usize + 1] += 1;
        }
        for l in 0..depth {
            start[l + 1] += start[l];
        }
        // slot[id]: the position of the node after the sort.
        let mut next = start.clone();
        let mut slot = vec![0u32; n];
        for (id, &l) in self.level.iter().enumerate() {
            slot[id] = next[l as usize];
            next[l as usize] += 1;
        }
        let blank = Node {
            fan: 0,
            prog: 0,
            plen: 0,
            res: 0,
            kind: Kind::Zero,
            k: 0,
        };
        let mut nodes = vec![blank; n];
        for (id, node) in self.nodes.iter().enumerate() {
            nodes[slot[id] as usize] = *node;
        }
        let mut fan = Vec::with_capacity(self.fan.len());
        let mut prefix = Vec::with_capacity(n + depth);
        for l in 0..depth {
            let (s, e) = (start[l] as usize, start[l + 1] as usize);
            let mut sum = 0u32;
            prefix.push(0);
            for node in &mut nodes[s..e] {
                let old = &self.fan[node.fan as usize..node.fan as usize + node.k as usize];
                node.fan = u32::try_from(fan.len()).unwrap_or(u32::MAX);
                fan.extend(old.iter().map(|&e| (slot[(e >> 1) as usize] << 1) | (e & 1)));
                sum = sum.saturating_add(cost(node));
                prefix.push(sum);
            }
        }
        Graph {
            nodes,
            fan,
            progs: self.progs,
            start,
            prefix,
            slot,
        }
    }
}

/// A levelled graph. Level 0 holds the inputs and the zero rows (which an evaluation never
/// writes), level `l` the nodes whose deepest fanin is on level `l - 1`. Rows are numbered by slot, level by level.
#[derive(Clone, Debug)]
pub struct Graph {
    pub(crate) nodes: Vec<Node>,
    /// The fanins of every node, as `slot << 1 | inverted`.
    pub(crate) fan: Vec<u32>,
    /// The programs of the tables (see `prog.rs`).
    pub(crate) progs: Vec<u32>,
    /// The first slot of each level, and the number of nodes at the end.
    pub(crate) start: Vec<u32>,
    /// Per level, the prefix sums of the node costs: `nodes + 1` entries, so level `l` begins
    /// at `start[l] + l`.
    pub(crate) prefix: Vec<u32>,
    pub(crate) slot: Vec<u32>,
}

impl Graph {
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
    /// When `id` is not a node of the builder this graph came from.
    #[must_use]
    pub fn slot(&self, id: Id) -> usize {
        self.slot[id.index()] as usize
    }
}
