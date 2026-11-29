//! The logic network: the literal of a network and the traits that the algorithms read and edit a
//! network through.
//!
//! One literal encoding for every network: `node << 1 | complement`, node 0 the constant 0, so
//! [`LocalLit::FALSE`] is literal 0 and [`LocalLit::TRUE`] literal 1, as in AIGER. [`LocalLit`] is
//! the literal of a network whose ids are dense and its own (a session of the Bit IR, an
//! [`IncAig`], an [`Xag`]); `sc_bit::Lit` is the global row literal of the Bit IR with the same
//! encoding, a separate type, and the two are translated only where a network is opened on the
//! IR.
//!
//! The traits are layered by what a network provides:
//!
//! - [`Network`]: read the gates, the outputs and the size ([`Xag`], [`IncAig`]).
//! - [`Hashed`]: find the node of a gate that exists ([`Xag`], [`IncAig`]).
//! - [`Fanouts`]: the readers of a node, in the order they were added, and the levels
//!   ([`IncAig`]).
//! - [`Build`]: make hashed gates and outputs ([`Xag`], [`IncAig`]).
//! - [`Edit`]: replace and delete nodes with the cascade of merged fanouts ([`IncAig`]).
//! - [`AigPackage`]: the operations of the Aig package of ABC (`src/aig/aig`) ([`IncAig`]).
//!
//! The ports work on [`IncAig`] and [`Xag`] directly.

use crate::inc::{IncAig, Obj};
use crate::net::{Gate, Kind, Xag};
use crate::strash::{Fold, fold_and, fold_xor};

/// An edge: `node << 1 | complement`. A complemented edge inverts the signal it carries. Node 0 is
/// the constant 0, so [`LocalLit::FALSE`] is literal 0 and [`LocalLit::TRUE`] literal 1, as in AIGER.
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

/// A slot that reads a node and is not a gate: an output. The number is a handle of the network
/// that made it (the object id of the output in an [`IncAig`]); it is only compared and passed
/// back.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct OutSlot(pub u32);

/// Something that reads a node: a gate or an output.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum Reader {
    /// The gate with this node number.
    Gate(u32),
    /// An output.
    Out(OutSlot),
}

/// Read access to a network.
pub trait Network {
    /// The number of inputs. Input `i` is node `1 + i`.
    fn n_inputs(&self) -> u32;

    /// One above the highest node number made so far (live or not): arrays indexed by node are
    /// this long. Node 0 is the constant 0.
    fn id_bound(&self) -> u32;

    /// The gate of `node`: `None` for the constant, an input, an output object or a deleted
    /// node. Fanins are in the order the network stores them (by node number in an [`IncAig`], by
    /// literal in an [`Xag`]).
    fn gate_of(&self, node: u32) -> Option<Gate>;

    /// The number of outputs.
    fn n_outputs(&self) -> u32;

    /// The driver of output `k`.
    fn out_lit(&self, k: u32) -> LocalLit;
}

/// A network that finds the node of a gate that exists.
pub trait Hashed: Network {
    /// The literal of the gate `kind` over `fanins` (in any order) in `tag`, when it exists: the
    /// node, complemented when the network stores the gate with the other polarity (an XOR of
    /// complemented operands). A pair that folds to a literal is not a gate and gives `None`;
    /// nothing is created.
    fn hash_get(&self, kind: Kind, fanins: [LocalLit; 2], tag: u32) -> Option<LocalLit>;
}

/// A network that keeps the readers of every node.
pub trait Fanouts: Network {
    /// The number of readers of `node`, outputs included.
    fn fanout_count(&self, node: u32) -> usize;

    /// The readers of `node` in the order they were added; removing one keeps the order of the
    /// rest.
    fn readers(&self, node: u32) -> impl Iterator<Item = Reader> + '_;

    /// The level of `node`: 0 for the constant and the inputs, one above the higher fanin for a
    /// gate.
    fn level_of(&self, node: u32) -> u32;
}

/// A network that makes gates and outputs.
pub trait Build: Hashed {
    /// `a & b` in tag 0: a literal when the pair folds, the node that exists, else a new node.
    fn make_and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit;

    /// Adds an output driven by `driver`; its index is the number of outputs before the call.
    fn add_out(&mut self, driver: LocalLit);
}

/// A network that changes in place.
pub trait Edit: Fanouts + Build {
    /// `Abc_AigReplace`: `old` is replaced by `new` everywhere. The outputs that read `old` read
    /// `new`, nodes that become equal to existing nodes are replaced in turn and nodes without
    /// readers are deleted with their cones.
    fn replace_with(&mut self, old: u32, new: LocalLit, update_level: bool);

    /// `Abc_AigDeleteNode`: removes a node without readers and the nodes that lose their last
    /// reader with it.
    fn remove_node(&mut self, node: u32);

    /// The size of the maximum fanout-free cone of `root` above `boundary`; the nodes of the
    /// cone carry the current traversal id ([`Edit::is_labelled`]).
    fn mffc_size(&mut self, root: u32, boundary: &[u32]) -> u32;

    /// Starts a new traversal id.
    fn next_label(&mut self);

    /// Whether `node` carries the current traversal id.
    fn is_labelled(&self, node: u32) -> bool;
}

/// The operations of the Aig package of ABC: a node is replaced by keeping its id and taking
/// the fanins of the new node, or by turning into a buffer that is pushed through its readers.
pub trait AigPackage: Edit {
    /// `Aig_ObjReplace`.
    fn aig_replace_with(&mut self, old: u32, new: LocalLit, update_level: bool);

    /// `Aig_ObjDelete_rec`.
    fn aig_delete(&mut self, node: u32, free_top: bool);

    /// `Aig_ManCleanup`: the number of nodes removed.
    fn aig_cleanup_all(&mut self) -> u32;

    /// `Aig_ObjReal_rec`: the literal behind the buffers.
    fn real_lit(&self, l: LocalLit) -> LocalLit;

    /// `Aig_NodeMffcLabel`: labels the cone and returns its size.
    fn aig_mffc_size(&mut self, root: u32, leaves: &[u32]) -> u32;
}

impl Network for Xag {
    fn n_inputs(&self) -> u32 {
        self.num_inputs()
    }

    fn id_bound(&self) -> u32 {
        self.num_nodes()
    }

    fn gate_of(&self, node: u32) -> Option<Gate> {
        Xag::gate(self, node).copied()
    }

    fn n_outputs(&self) -> u32 {
        u32::try_from(self.outputs().len()).unwrap_or(u32::MAX)
    }

    fn out_lit(&self, k: u32) -> LocalLit {
        self.outputs()[k as usize]
    }
}

impl Hashed for Xag {
    fn hash_get(&self, kind: Kind, fanins: [LocalLit; 2], tag: u32) -> Option<LocalLit> {
        let fold = match kind {
            Kind::And => fold_and(fanins[0], fanins[1], tag),
            Kind::Xor => fold_xor(fanins[0], fanins[1], tag),
        };
        match fold {
            Fold::Lit(_) => None,
            Fold::Gate { key, flip } => self.table_get(&key).map(|l| l.not_if(flip)),
        }
    }
}

impl Build for Xag {
    fn make_and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and(a, b)
    }

    fn add_out(&mut self, driver: LocalLit) {
        self.add_output(driver);
    }
}

fn reader_of(a: &IncAig, id: u32) -> Reader {
    if matches!(a.obj(id), Obj::Output(_)) {
        Reader::Out(OutSlot(id))
    } else {
        Reader::Gate(id)
    }
}

impl Network for IncAig {
    fn n_inputs(&self) -> u32 {
        self.num_inputs()
    }

    fn id_bound(&self) -> u32 {
        self.num_ids()
    }

    fn gate_of(&self, node: u32) -> Option<Gate> {
        self.fanins(node).map(|fanins| Gate {
            kind: Kind::And,
            fanins,
            tag: 0,
        })
    }

    fn n_outputs(&self) -> u32 {
        self.num_outputs()
    }

    fn out_lit(&self, k: u32) -> LocalLit {
        self.output(k)
    }
}

impl Hashed for IncAig {
    fn hash_get(&self, kind: Kind, fanins: [LocalLit; 2], tag: u32) -> Option<LocalLit> {
        if kind != Kind::And || tag != 0 {
            return None;
        }
        self.table_get(fanins[0], fanins[1])
            .map(|id| LocalLit::new(id, false))
    }
}

impl Fanouts for IncAig {
    fn fanout_count(&self, node: u32) -> usize {
        self.num_fanouts(node)
    }

    fn readers(&self, node: u32) -> impl Iterator<Item = Reader> + '_ {
        self.fanouts(node).iter().map(|&id| reader_of(self, id))
    }

    fn level_of(&self, node: u32) -> u32 {
        self.level(node)
    }
}

impl Build for IncAig {
    fn make_and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and(a, b)
    }

    fn add_out(&mut self, driver: LocalLit) {
        self.push_output(driver);
    }
}

impl Edit for IncAig {
    fn replace_with(&mut self, old: u32, new: LocalLit, update_level: bool) {
        self.replace(old, new, update_level);
    }

    fn remove_node(&mut self, node: u32) {
        self.delete_node(node);
    }

    fn mffc_size(&mut self, root: u32, boundary: &[u32]) -> u32 {
        self.mffc_label(root, boundary)
    }

    fn next_label(&mut self) {
        self.next_trav();
    }

    fn is_labelled(&self, node: u32) -> bool {
        self.is_trav_current(node)
    }
}

impl AigPackage for IncAig {
    fn aig_replace_with(&mut self, old: u32, new: LocalLit, update_level: bool) {
        self.aig_replace(old, new, update_level);
    }

    fn aig_delete(&mut self, node: u32, free_top: bool) {
        self.aig_delete_rec(node, free_top);
    }

    fn aig_cleanup_all(&mut self) -> u32 {
        self.aig_cleanup()
    }

    fn real_lit(&self, l: LocalLit) -> LocalLit {
        self.real_rec(l)
    }

    fn aig_mffc_size(&mut self, root: u32, leaves: &[u32]) -> u32 {
        self.aig_mffc_label(root, leaves)
    }
}
