//! The logic network: the literal of a network and the traits that the algorithms read and edit a
//! network through.
//!
//! One literal encoding for every network: `node << 1 | complement`, node 0 the constant 0, so
//! [`LocalLit::FALSE`] is literal 0 and [`LocalLit::TRUE`] literal 1, as in AIGER. [`LocalLit`] is
//! the literal of a network whose ids are dense and its own (a session of the Bit IR,
//! [`BitNet`](crate::BitNet)); `craft_bit::Lit` is the global row literal of the Bit IR with the same
//! encoding, a separate type, and the two are translated only where a network is opened on the IR.
//!
//! The ids of a network are its constant, its inputs and its gates. Outputs are not ids: they are
//! numbered slots ([`OutSlot`]) that read a literal, and a reader of a node is a gate or a slot
//! ([`Reader`]).
//!
//! The traits are layered by what a network provides:
//!
//! - [`Network`]: read the gates, the outputs and the size (every [`Storage`]).
//! - [`Hashed`]: find the node of a gate that exists, by its [`StrashKey`] (kind, sorted operands,
//!   tag).
//! - [`Fanouts`]: the readers of a node, in the order they were added, and the levels.
//! - [`Build`]: make hashed gates and outputs (every [`Storage`] through the algorithms of
//!   [`crate::algo`]).
//!
//! The mutable networks are [`Storage`]s; the algorithms over them are written once, in
//! [`crate::algo`] ([`crate::AigOps`], [`crate::Edit`], [`crate::AigPackage`]). The one network of
//! the product is the stored Bit IR; the reference of the tests is the `IncAig` (feature
//! `testing`).

use crate::net::{Gate, Kind};
use crate::storage::Storage;
use crate::strash::{Fold, StrashKey, fold_and, fold_xor};
use craft_bit::fan::{FanIter, FanList};

/// An edge: `node << 1 | complement`. A complemented edge inverts the signal it carries. Node 0 is
/// the constant 0, so [`LocalLit::FALSE`] is literal 0 and [`LocalLit::TRUE`] literal 1, as in
/// AIGER.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct LocalLit(u32);

impl LocalLit {
    /// The constant 0.
    pub const FALSE: LocalLit = LocalLit(0);
    /// The constant 1.
    pub const TRUE: LocalLit = LocalLit(1);

    /// The literal of `node`, complemented when `compl` is true.
    #[must_use]
    pub const fn new(node: u32, compl: bool) -> LocalLit {
        LocalLit(node << 1 | compl as u32)
    }

    /// Wraps a stored `u32`.
    #[must_use]
    pub const fn from_raw(raw: u32) -> LocalLit {
        LocalLit(raw)
    }

    /// The stored `u32`.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// The node.
    #[must_use]
    pub const fn node(self) -> u32 {
        self.0 >> 1
    }

    /// Whether the edge inverts.
    #[must_use]
    pub const fn is_compl(self) -> bool {
        self.0 & 1 == 1
    }

    /// The same node with the other polarity.
    #[must_use]
    #[allow(
        clippy::should_implement_trait,
        reason = "a const method, not an operator"
    )]
    pub const fn not(self) -> LocalLit {
        LocalLit(self.0 ^ 1)
    }

    /// The literal complemented when `c` is true.
    #[must_use]
    pub const fn not_if(self, c: bool) -> LocalLit {
        LocalLit(self.0 ^ c as u32)
    }
}

/// A slot that reads a node and is not a gate: output `k` of the network. It is only compared and
/// passed back.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
pub struct OutSlot(pub u32);

/// Something that reads a node: a gate or an output slot.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum Reader {
    /// The gate with this node number.
    Gate(u32),
    /// An output.
    Out(OutSlot),
}

/// Read access to a network.
pub trait Network {
    /// The number of inputs.
    fn num_inputs(&self) -> u32;

    /// One above the highest node number made so far (live or not): arrays indexed by node are
    /// this long. Node 0 is the constant 0; outputs are not nodes.
    fn num_ids(&self) -> u32;

    /// The gate of `node`: `None` for the constant, an input or a deleted node. Fanins are in the
    /// order the network stores them (by node number in the test network `IncAig`, by literal in
    /// the Bit IR).
    fn gate_of(&self, node: u32) -> Option<Gate>;

    /// The number of outputs.
    fn num_outputs(&self) -> u32;

    /// The driver of output `k`.
    fn output(&self, k: u32) -> LocalLit;

    /// The fanins of the gate of `node`.
    fn fanins(&self, node: u32) -> Option<[LocalLit; 2]> {
        self.gate_of(node).map(|g| g.fanins)
    }

    /// The gate a cut computation expands: its kind and fanins. Default: [`Network::gate_of`]. A
    /// storage whose AND algorithms treat some gates as leaves (an XOR row of a session) returns
    /// `None` for them, so the cuts of their readers have them as leaves.
    fn cut_gate(&self, node: u32) -> Option<(Kind, [LocalLit; 2])> {
        self.gate_of(node).map(|g| (g.kind, g.fanins))
    }

    /// The region tag the cuts compare: a cut never has a leaf of another tag than its root (a
    /// fanin of another tag gives only its trivial cut, and the reconvergence-driven cut does not
    /// expand a node of another tag). Default: the tag of the gate, 0 for a non-gate. A storage
    /// with one region returns 0 and the rule is a no-op.
    fn cut_tag(&self, node: u32) -> u32 {
        self.gate_of(node).map_or(0, |g| g.tag)
    }

    /// Whether the cuts stop at `node` whatever its region: it is a leaf of every cut of its
    /// readers and is not expanded ([`crate::frozen`]). Default: no node is a barrier.
    fn cut_barrier(&self, _node: u32) -> bool {
        false
    }
}

/// A network that finds the node of a gate that exists.
pub trait Hashed: Network {
    /// The positive literal of the gate of `key` when it is in the table (no fold).
    fn hash_lookup(&self, key: &StrashKey) -> Option<LocalLit>;

    /// The literal of the gate `kind` over `fanins` (in any order) in `tag`, when it exists: the
    /// node, complemented when the network stores the gate with the other polarity (an XOR of
    /// complemented operands). A pair that folds to a literal is not a gate and gives `None`;
    /// nothing is created.
    fn hash_get(&self, kind: Kind, fanins: [LocalLit; 2], tag: u32) -> Option<LocalLit> {
        let fold = match kind {
            Kind::And => fold_and(fanins[0], fanins[1], tag),
            Kind::Xor => fold_xor(fanins[0], fanins[1], tag),
        };
        match fold {
            Fold::Lit(_) => None,
            Fold::Gate { key, flip } => self.hash_lookup(&key).map(|l| l.not_if(flip)),
        }
    }
}

impl Reader {
    /// The packed form a fanout list stores: one `u32`, the low bit 0 for a gate and 1 for a
    /// slot.
    ///
    /// # Panics
    /// When the number does not fit in 31 bits.
    #[must_use]
    #[inline]
    pub fn pack(self) -> u32 {
        match self {
            Reader::Gate(g) => {
                assert!(g < 1 << 31, "a node number needs 31 bits");
                g << 1
            }
            Reader::Out(OutSlot(s)) => {
                assert!(s < 1 << 31, "a slot number needs 31 bits");
                s << 1 | 1
            }
        }
    }

    /// The reader of a packed entry.
    #[must_use]
    #[inline]
    pub fn unpack(p: u32) -> Reader {
        if p & 1 == 0 {
            Reader::Gate(p >> 1)
        } else {
            Reader::Out(OutSlot(p >> 1))
        }
    }
}

/// The readers of a node, in the order they were added: a view of the packed entries of the
/// network that decodes as it is read. A long list may hold entries that are gone (marked, see
/// [`craft_bit::fan::FanList`]): the view skips them.
#[derive(Copy, Clone, Debug)]
pub struct Readers<'a> {
    raw: &'a [u32],
    gone: Option<&'a [u64]>,
    len: usize,
}

impl<'a> Readers<'a> {
    /// The view of packed entries ([`Reader::pack`]).
    #[must_use]
    #[inline]
    pub fn new(packed: &'a [u32]) -> Readers<'a> {
        Readers {
            raw: packed,
            gone: None,
            len: packed.len(),
        }
    }

    /// The view of a list of the network.
    #[must_use]
    #[inline]
    pub fn of(list: &'a FanList) -> Readers<'a> {
        let (raw, gone) = list.raw();
        Readers {
            raw,
            gone,
            len: list.len(),
        }
    }

    /// The number of readers.
    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there is no reader.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The first reader.
    #[must_use]
    #[inline]
    pub fn first(&self) -> Option<Reader> {
        self.iter().next()
    }

    /// Reader `i`.
    #[must_use]
    #[inline]
    pub fn get(&self, i: usize) -> Option<Reader> {
        self.entries().get(i).map(Reader::unpack)
    }

    /// The readers in order.
    #[must_use]
    #[inline]
    pub fn iter(&self) -> ReadersIter<'a> {
        ReadersIter(self.entries())
    }

    #[inline]
    fn entries(&self) -> FanIter<'a> {
        FanIter::over(self.raw, self.gone, self.len)
    }

    /// The readers as a vector.
    #[must_use]
    pub fn to_vec(&self) -> Vec<Reader> {
        self.iter().collect()
    }
}

/// The readers of a node, decoded one by one ([`Readers::iter`], `for r in readers`).
#[derive(Clone, Debug)]
pub struct ReadersIter<'a>(FanIter<'a>);

impl Iterator for ReadersIter<'_> {
    type Item = Reader;

    #[inline]
    fn next(&mut self) -> Option<Reader> {
        self.0.next().map(Reader::unpack)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl ExactSizeIterator for ReadersIter<'_> {}

impl<'a> IntoIterator for &Readers<'a> {
    type Item = Reader;
    type IntoIter = ReadersIter<'a>;

    #[inline]
    fn into_iter(self) -> ReadersIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for Readers<'a> {
    type Item = Reader;
    type IntoIter = ReadersIter<'a>;

    #[inline]
    fn into_iter(self) -> ReadersIter<'a> {
        self.iter()
    }
}

/// A network that keeps the readers of every node.
pub trait Fanouts: Network {
    /// The readers of `node`, in the order they were added; removing one keeps the order of the
    /// rest. Outputs are readers too.
    fn fanouts(&self, node: u32) -> Readers<'_>;

    /// The level of `node`: 0 for the constant and the inputs, one above the higher fanin for a
    /// gate.
    fn level(&self, node: u32) -> u32;

    /// The number of readers of `node`, outputs included.
    fn num_fanouts(&self, node: u32) -> usize {
        self.fanouts(node).len()
    }
}

/// A network that makes gates and outputs.
pub trait Build: Hashed {
    /// `a & b` in tag 0: a literal when the pair folds, the node that exists, else a new node.
    fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit;

    /// Adds an output driven by `driver`; its slot is the number of outputs before the call.
    fn push_output(&mut self, driver: LocalLit) -> OutSlot;

    /// `a | b`.
    fn or(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and(a.not(), b.not()).not()
    }

    /// `s ? t : f`, as `(s & t) | (!s & f)`.
    fn mux(&mut self, s: LocalLit, t: LocalLit, f: LocalLit) -> LocalLit {
        let on = self.and(s, t);
        let off = self.and(s.not(), f);
        self.or(on, off)
    }
}

/// The creation of ABC (`Abc_AigAnd`) and the output list, for every storage.
impl<S: Storage> Build for S {
    fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        crate::algo::AigOps::and_prov(self, a, b, crate::storage::Prov::default())
    }

    fn push_output(&mut self, driver: LocalLit) -> OutSlot {
        let slot = self.push_slot(driver);
        self.fanout_push(driver.node(), Reader::Out(slot));
        slot
    }
}
