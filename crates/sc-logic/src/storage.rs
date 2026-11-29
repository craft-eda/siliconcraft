//! What a mutable network stores: the one trait ([`Storage`]) that the algorithms of [`crate::algo`]
//! are written over, and the per-node state they keep beside it ([`Aux`]).
//!
//! A storage owns the objects (constant, inputs, outputs, AND nodes, buffers), the ordered fanout
//! lists and the table of the AND nodes. It does not know any algorithm: replace, delete, levels,
//! MFFC, traversal ids, renumbering and the Aig package are written once over this trait. The
//! arrays of levels, marks, traversal ids and the worklists are the [`Aux`] that the storage
//! holds and hands out.
//!
//! Source of the semantics: ABC `src/base/abc/abcAig.c`, `abcFanio.c`, `src/aig/aig` (see
//! [`crate::algo`]), `YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185` and
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.

use crate::net::{Gate, Kind};
use crate::network::LocalLit;

/// What an object is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Obj {
    /// The constant 0 (id 0).
    Const,
    /// An input.
    Input,
    /// An output with its driver.
    Output(LocalLit),
    /// An AND node with its fanins, `fanin0` the lower id.
    And([LocalLit; 2]),
    /// A buffer of the Aig package mode (`AIG_OBJ_BUF`): it stands for its driver until the
    /// buffers are propagated.
    Buf(LocalLit),
    /// An object that lost its fanins and waits to be connected again or deleted (the old node
    /// in `Aig_ObjReplace`); `buf` says whether it was a buffer.
    Float {
        /// Whether the object was a buffer.
        buf: bool,
    },
    /// A deleted object.
    Dead,
}

/// The state the algorithms keep for each object and between calls: levels, reverse levels, the
/// phase, traversal ids, temporary reference changes, marks and worklists. Arrays are indexed by
/// object id and grow with [`Aux::push`].
#[derive(Clone, Debug, Default)]
pub struct Aux {
    pub(crate) level: Vec<u32>,
    pub(crate) rlevel: Vec<u32>,
    /// The value of each object when all inputs are 0 (`fPhase`).
    pub(crate) phase: Vec<bool>,
    pub(crate) trav: Vec<u32>,
    pub(crate) delta: Vec<i32>,
    pub(crate) mark_a: Vec<bool>,
    pub(crate) mark_b: Vec<bool>,
    // worklists of `replace`
    pub(crate) levels_a: Vec<Vec<Option<u32>>>,
    pub(crate) levels_b: Vec<Vec<Option<u32>>>,
    pub(crate) stack_old: Vec<u32>,
    pub(crate) stack_new: Vec<LocalLit>,
    /// The buffers waiting to be propagated (`vBufs`); empty between calls of the Aig package.
    pub(crate) bufs: Vec<u32>,
    /// The nodes that left the hash table in `replace`, in order.
    pub(crate) unhashed: Vec<u32>,
    pub(crate) reverse: bool,
    pub(crate) level_max: u32,
    pub(crate) trav_id: u32,
}

impl Aux {
    /// The state of a network without objects.
    #[must_use]
    pub fn new() -> Aux {
        Aux::default()
    }

    /// Makes room for one more object at `level`.
    #[inline]
    pub(crate) fn push(&mut self, level: u32) {
        self.level.push(level);
        self.rlevel.push(0);
        self.mark_a.push(false);
        self.mark_b.push(false);
        self.trav.push(0);
        self.delta.push(0);
        // the value of the object with all inputs 0: the constant 0 included
        self.phase.push(false);
    }
}

/// The storage of a mutable AIG: objects with ids in creation order (an id is never reused), the
/// fanout lists in order of insertion, the table of the AND nodes and the output list. The
/// algorithms of [`crate::algo`] are written over this trait and nothing else.
pub trait Storage: Sized {
    /// The per-node state.
    fn aux(&self) -> &Aux;

    /// The per-node state, to change.
    fn aux_mut(&mut self) -> &mut Aux;

    /// A network with the constant and `n_inputs` inputs and nothing else.
    fn empty(n_inputs: u32) -> Self;

    /// The number of inputs.
    fn inputs(&self) -> u32;

    /// The number of object ids made so far (live and dead).
    fn num_ids(&self) -> u32;

    /// The object `id`; [`Obj::Dead`] past the last id.
    fn obj(&self, id: u32) -> Obj;

    /// Overwrites the object `id`.
    fn set_obj(&mut self, id: u32, o: Obj);

    /// Appends an object with an empty fanout list; its id is the number of ids before.
    fn push_obj(&mut self, o: Obj) -> u32;

    /// The readers of `id`, in the order they were added.
    fn fanouts(&self, id: u32) -> &[u32];

    /// Adds `who` to the end of the readers of `of`.
    fn fanout_push(&mut self, of: u32, who: u32);

    /// Removes the first entry `who` from the readers of `of`; the order of the rest is kept.
    fn fanout_remove(&mut self, of: u32, who: u32);

    /// The node in the table of the AND nodes for the fanins `a` and `b` (the lower node first).
    fn table_get(&self, a: LocalLit, b: LocalLit) -> Option<u32>;

    /// Records `id` for the fanins `a` and `b` (the lower node first).
    fn table_insert(&mut self, a: LocalLit, b: LocalLit, id: u32);

    /// Forgets the fanins `a` and `b`.
    fn table_remove(&mut self, a: LocalLit, b: LocalLit);

    /// The ids of the outputs in order (outputs may be made between the nodes, as the Aig
    /// package does).
    fn output_ids(&self) -> &[u32];

    /// Appends the output object `id` to the output list.
    fn output_push(&mut self, id: u32);

    /// Whether `id` is a live AND node.
    fn is_and(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::And(_))
    }

    /// Whether `id` is a live object.
    fn is_live(&self, id: u32) -> bool {
        !matches!(self.obj(id), Obj::Dead)
    }

    /// The fanins of a live AND node.
    fn fanins(&self, id: u32) -> Option<[LocalLit; 2]> {
        match self.obj(id) {
            Obj::And(f) => Some(f),
            _ => None,
        }
    }

    /// The gate of a live AND node.
    fn gate(&self, id: u32) -> Option<Gate> {
        self.fanins(id).map(|fanins| Gate {
            kind: Kind::And,
            fanins,
            tag: 0,
        })
    }

    /// The number of fanouts (references, outputs included).
    fn num_fanouts(&self, id: u32) -> usize {
        self.fanouts(id).len()
    }

    /// The level of `id`.
    fn level(&self, id: u32) -> u32 {
        self.aux().level[id as usize]
    }

    /// The number of outputs.
    fn num_outputs(&self) -> u32 {
        u32::try_from(self.output_ids().len()).unwrap_or(u32::MAX)
    }

    /// The driver of output `k`.
    fn output(&self, k: u32) -> LocalLit {
        match self.obj(self.output_ids()[k as usize]) {
            Obj::Output(l) => l,
            _ => LocalLit::FALSE,
        }
    }

    /// The number of live AND nodes.
    fn num_ands(&self) -> u32 {
        let n = (0..self.num_ids()).filter(|&i| self.is_and(i)).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// The literal of input `i`.
    fn input(&self, i: u32) -> LocalLit {
        LocalLit::new(1 + i, false)
    }

    /// Whether `id` is the constant or an input.
    fn is_ci_or_const(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Const | Obj::Input)
    }

    /// Whether `id` is a live buffer.
    fn is_buf(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Buf(_))
    }

    /// The phase of a literal (`Aig_ObjPhaseReal`): the value of the edge when all inputs are 0.
    fn phase_real(&self, l: LocalLit) -> bool {
        self.aux().phase[l.node() as usize] ^ l.is_compl()
    }

    /// The references of `id`: its fanouts, outputs included, with the temporary changes of the
    /// walks over the maximum fanout-free cone.
    fn refs(&self, id: u32) -> i64 {
        i64::try_from(self.fanouts(id).len()).unwrap_or(i64::MAX)
            + i64::from(self.aux().delta[id as usize])
    }

    /// Whether the reverse levels are kept (`vLevelR` exists).
    fn has_reverse_levels(&self) -> bool {
        self.aux().reverse
    }

    /// Whether `id` carries the current traversal id.
    fn is_trav_current(&self, id: u32) -> bool {
        self.aux().trav[id as usize] == self.aux().trav_id
    }
}
