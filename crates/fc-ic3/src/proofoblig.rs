//! The proof obligations and their queue.
//!
//! Source: `src/ic3/proofoblig.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). rIC3 shares an
//! obligation between the queue, the lemmas and the chain of successors by a reference counted
//! pointer; here the obligations are in an arena and a `PoId` is the handle. The queue orders
//! a key that has the fields the order reads, so a change of an obligation is a remove and an
//! add, as in rIC3.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use sc_sat::Lit;

use crate::litvec::LitOrdVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PoId(u32);

pub(crate) struct ProofObligation {
    pub(crate) frame: usize,
    /// The inputs of the cycle that takes the state to the next obligation (or makes the
    /// property bad).
    pub(crate) input: Vec<Lit>,
    /// The inputs of the cycles after the first one, when the obligation is a bad state found
    /// with an unrolling (the predicate property): its bad cycle is the last of them.
    pub(crate) tail: Vec<Vec<Lit>>,
    pub(crate) state: LitOrdVec,
    pub(crate) depth: usize,
    pub(crate) next: Option<PoId>,
    pub(crate) act: f64,
}

impl ProofObligation {
    pub(crate) fn new(
        frame: usize,
        state: LitOrdVec,
        input: Vec<Lit>,
        depth: usize,
        next: Option<PoId>,
    ) -> Self {
        Self {
            frame,
            input,
            tail: Vec::new(),
            state,
            depth,
            next,
            act: 0.0,
        }
    }

    /// The size in words of eight bytes: the record and what it owns on the heap.
    pub(crate) fn words(&self) -> usize {
        use std::mem::size_of;
        let heap = self.state.len() * size_of::<Lit>()
            + self.input.len() * size_of::<Lit>()
            + self
                .tail
                .iter()
                .map(|t| size_of::<Vec<Lit>>() + t.len() * size_of::<Lit>())
                .sum::<usize>();
        (size_of::<Self>() + heap).div_ceil(8)
    }

    pub(crate) fn bump_act(&mut self) {
        self.act += 1.0;
    }

    pub(crate) fn push_to(&mut self, frame: usize) {
        for _ in self.frame..frame {
            self.act *= 0.6;
        }
        self.frame = frame;
    }
}

/// What the obligations of a run hold: counts, for the tests and for a report of memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoStats {
    /// Obligations made so far.
    pub allocated: u64,
    /// Obligations that are kept now.
    pub live: u64,
    /// The most obligations kept at one time.
    pub peak_live: u64,
    /// Words of eight bytes that the kept obligations use.
    pub words: u64,
    /// The most words at one time.
    pub peak_words: u64,
}

/// All obligations of a run.
#[derive(Default)]
pub(crate) struct PoArena {
    items: Vec<ProofObligation>,
    stats: PoStats,
}

impl PoArena {
    pub(crate) fn alloc(&mut self, po: ProofObligation) -> PoId {
        let id = PoId(u32::try_from(self.items.len()).unwrap_or(u32::MAX));
        let st = &mut self.stats;
        st.allocated += 1;
        st.live += 1;
        st.words += po.words() as u64;
        st.peak_live = st.peak_live.max(st.live);
        st.peak_words = st.peak_words.max(st.words);
        self.items.push(po);
        id
    }

    pub(crate) fn stats(&self) -> PoStats {
        self.stats
    }

    pub(crate) fn get(&self, id: PoId) -> &ProofObligation {
        &self.items[id.0 as usize]
    }

    pub(crate) fn get_mut(&mut self, id: PoId) -> &mut ProofObligation {
        &mut self.items[id.0 as usize]
    }

    fn key(&self, id: PoId) -> PoKey {
        let po = self.get(id);
        PoKey {
            frame: po.frame,
            depth: po.depth,
            state: po.state.clone(),
            id,
        }
    }
}

/// The order of `ProofObligationInner::cmp` in rIC3, with the id as the last tie break. The
/// last element of the set is popped first: the lowest frame, then the deepest, then the
/// shortest state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PoKey {
    frame: usize,
    depth: usize,
    state: LitOrdVec,
    id: PoId,
}

impl Ord for PoKey {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .frame
            .cmp(&self.frame)
            .then_with(|| self.depth.cmp(&other.depth))
            .then_with(|| other.state.len().cmp(&self.state.len()))
            .then_with(|| other.state.cmp(&self.state))
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for PoKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
pub(crate) struct ProofObligationQueue {
    obligations: BTreeSet<PoKey>,
}

impl ProofObligationQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn add(&mut self, arena: &PoArena, id: PoId) {
        self.obligations.insert(arena.key(id));
    }

    /// The obligation of the lowest frame, when its frame is at most `depth`.
    pub(crate) fn pop(&mut self, depth: usize) -> Option<PoId> {
        let last = self
            .obligations
            .last()
            .filter(|k| k.frame <= depth)?
            .clone();
        self.obligations.remove(&last);
        Some(last.id)
    }

    pub(crate) fn clear(&mut self) {
        self.obligations.clear();
    }

    /// Removes the obligation, whose fields must be those it was added with.
    pub(crate) fn remove(&mut self, arena: &PoArena, id: PoId) -> bool {
        self.obligations.remove(&arena.key(id))
    }
}
