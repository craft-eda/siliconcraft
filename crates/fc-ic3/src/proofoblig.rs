//! The proof obligations and their queue.
//!
//! Source: `src/ic3/proofoblig.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). rIC3 shares an
//! obligation between the queue, the lemmas and the chain of successors by a reference counted
//! pointer; here the obligations are in an arena and a `PoId` is the handle, with a count of
//! the holders. The queue, a lemma of a frame and the successor that names it as `next` each
//! hold one; the code that works on an obligation holds the one it got from `alloc` or `pop`
//! and gives it back with `release`. A slot whose count falls to zero is freed and is taken
//! again by a later `alloc`. The queue orders a key that has the fields the order reads, so a
//! change of an obligation is a remove and an add, as in rIC3.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use sc_sat::{Lit, Var};

use crate::litvec::LitOrdVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PoId(u32);

/// The values of the inputs of the cone in one cycle, one bit each, in the order of
/// `Ctx::inputs`. An input that is not given is false.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InputBits {
    words: Box<[u64]>,
}

impl InputBits {
    /// The bits of the literals `lits` over the variables `inputs` (sorted). The lifter gives
    /// one literal per input in that order; any other list is looked up.
    pub(crate) fn from_lits(inputs: &[Var], lits: &[Lit]) -> Self {
        let mut words = vec![0u64; inputs.len().div_ceil(64)];
        for (i, &l) in lits.iter().enumerate() {
            if l.is_neg() {
                continue;
            }
            let pos = if inputs.get(i) == Some(&l.var()) {
                Some(i)
            } else {
                inputs.binary_search(&l.var()).ok()
            };
            if let Some(p) = pos {
                words[p / 64] |= 1 << (p % 64);
            }
        }
        Self {
            words: words.into_boxed_slice(),
        }
    }

    /// The value of the input at position `pos` of `Ctx::inputs`.
    pub(crate) fn get(&self, pos: usize) -> bool {
        self.words
            .get(pos / 64)
            .is_some_and(|w| w >> (pos % 64) & 1 == 1)
    }

    fn heap_bytes(&self) -> usize {
        self.words.len() * std::mem::size_of::<u64>()
    }
}

pub(crate) struct ProofObligation {
    pub(crate) frame: usize,
    /// The inputs of the cycle that takes the state to the next obligation (or makes the
    /// property bad).
    pub(crate) input: InputBits,
    /// The inputs of the cycles after the first one, when the obligation is a bad state found
    /// with an unrolling (the predicate property): its bad cycle is the last of them.
    pub(crate) tail: Vec<InputBits>,
    pub(crate) state: LitOrdVec,
    pub(crate) depth: usize,
    pub(crate) next: Option<PoId>,
    pub(crate) act: f64,
    /// The number of the allocation: the last tie break of the queue, in creation order
    /// whatever slot the obligation has.
    serial: u64,
}

impl ProofObligation {
    pub(crate) fn new(
        frame: usize,
        state: LitOrdVec,
        input: InputBits,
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
            serial: 0,
        }
    }

    /// The size in words of eight bytes: the record and what it owns on the heap.
    pub(crate) fn words(&self) -> usize {
        use std::mem::size_of;
        let heap = self.state.len() * size_of::<Lit>()
            + self.input.heap_bytes()
            + self.tail.len() * size_of::<InputBits>()
            + self.tail.iter().map(InputBits::heap_bytes).sum::<usize>();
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
    slots: Vec<Option<ProofObligation>>,
    /// The holders of each slot.
    refs: Vec<u32>,
    /// The slots that are free.
    free: Vec<u32>,
    serial: u64,
    stats: PoStats,
}

impl PoArena {
    /// Keeps `po` with one holder, the caller. The successor it names gets a holder.
    pub(crate) fn alloc(&mut self, mut po: ProofObligation) -> PoId {
        if let Some(next) = po.next {
            self.retain(next);
        }
        po.serial = self.serial;
        self.serial += 1;
        let st = &mut self.stats;
        st.allocated += 1;
        st.live += 1;
        st.words += po.words() as u64;
        st.peak_live = st.peak_live.max(st.live);
        st.peak_words = st.peak_words.max(st.words);
        if let Some(slot) = self.free.pop() {
            self.slots[slot as usize] = Some(po);
            self.refs[slot as usize] = 1;
            PoId(slot)
        } else {
            let id = PoId(u32::try_from(self.slots.len()).unwrap_or(u32::MAX));
            self.slots.push(Some(po));
            self.refs.push(1);
            id
        }
    }

    pub(crate) fn stats(&self) -> PoStats {
        self.stats
    }

    /// One more holder.
    pub(crate) fn retain(&mut self, id: PoId) {
        let r = &mut self.refs[id.0 as usize];
        assert!(*r > 0, "a freed obligation is kept");
        *r += 1;
    }

    /// One holder less. The obligation is freed with the last one, and gives up its hold of
    /// the successor, which may be freed in turn (a loop, not a recursion: a chain is as long
    /// as the depth).
    pub(crate) fn release(&mut self, id: PoId) {
        let mut cur = Some(id);
        while let Some(id) = cur.take() {
            let r = &mut self.refs[id.0 as usize];
            assert!(*r > 0, "a freed obligation is released");
            *r -= 1;
            if *r > 0 {
                break;
            }
            let Some(po) = self.slots[id.0 as usize].take() else {
                panic!("an obligation with holders has no record");
            };
            self.stats.live -= 1;
            self.stats.words -= po.words() as u64;
            self.free.push(id.0);
            cur = po.next;
        }
    }

    pub(crate) fn get(&self, id: PoId) -> &ProofObligation {
        match &self.slots[id.0 as usize] {
            Some(po) => po,
            None => panic!("a freed obligation is read"),
        }
    }

    pub(crate) fn get_mut(&mut self, id: PoId) -> &mut ProofObligation {
        match &mut self.slots[id.0 as usize] {
            Some(po) => po,
            None => panic!("a freed obligation is changed"),
        }
    }

    fn key(&self, id: PoId) -> PoKey {
        let po = self.get(id);
        PoKey {
            frame: po.frame,
            depth: po.depth,
            state: po.state.clone(),
            serial: po.serial,
            id,
        }
    }
}

/// The order of `ProofObligationInner::cmp` in rIC3, with the serial as the last tie break. The
/// last element of the set is popped first: the lowest frame, then the deepest, then the
/// shortest state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PoKey {
    frame: usize,
    depth: usize,
    state: LitOrdVec,
    serial: u64,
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
            .then_with(|| self.serial.cmp(&other.serial))
    }
}

impl PartialOrd for PoKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The queue holds one reference of each obligation in it.
#[derive(Default)]
pub(crate) struct ProofObligationQueue {
    obligations: BTreeSet<PoKey>,
}

impl ProofObligationQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn add(&mut self, arena: &mut PoArena, id: PoId) {
        if self.obligations.insert(arena.key(id)) {
            arena.retain(id);
        }
    }

    /// The obligation of the lowest frame, when its frame is at most `depth`. The reference
    /// of the queue goes to the caller, who releases it or adds the obligation again.
    pub(crate) fn pop(&mut self, depth: usize) -> Option<PoId> {
        let last = self
            .obligations
            .last()
            .filter(|k| k.frame <= depth)?
            .clone();
        self.obligations.remove(&last);
        Some(last.id)
    }

    pub(crate) fn clear(&mut self, arena: &mut PoArena) {
        for k in std::mem::take(&mut self.obligations) {
            arena.release(k.id);
        }
    }

    /// Removes the obligation, whose fields must be those it was added with.
    pub(crate) fn remove(&mut self, arena: &mut PoArena, id: PoId) -> bool {
        let removed = self.obligations.remove(&arena.key(id));
        if removed {
            arena.release(id);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn po(frame: usize, next: Option<PoId>) -> ProofObligation {
        let state = LitOrdVec::new(vec![Lit::pos(Var(1))]);
        ProofObligation::new(frame, state, InputBits::default(), 0, next)
    }

    #[test]
    fn a_chain_is_freed_with_its_last_holder_and_the_slots_are_taken_again() {
        let mut arena = PoArena::default();
        let a = arena.alloc(po(3, None));
        let b = arena.alloc(po(2, Some(a)));
        let c = arena.alloc(po(1, Some(b)));
        // The chain holds `a` and `b`; only the handles of `a` and `b` of the caller go.
        arena.release(a);
        arena.release(b);
        assert_eq!(arena.stats().live, 3);
        arena.release(c);
        assert_eq!(arena.stats().live, 0);
        assert_eq!(arena.stats().words, 0);
        // A chain of many is freed without a deep call.
        let mut last = arena.alloc(po(0, None));
        for _ in 0..200_000 {
            let next = arena.alloc(po(0, Some(last)));
            arena.release(last);
            last = next;
        }
        assert_eq!(arena.stats().live, 200_001);
        arena.release(last);
        assert_eq!(arena.stats().live, 0);
        assert_eq!(
            arena.slots.len(),
            200_001,
            "the three slots of the first chain are used"
        );
    }

    #[test]
    fn equal_obligations_leave_the_queue_in_the_order_they_were_made() {
        let mut arena = PoArena::default();
        let mut queue = ProofObligationQueue::new();
        // Free a slot that is low, so the next obligation has a lower id than an older one.
        let low = arena.alloc(po(5, None));
        let old = arena.alloc(po(5, None));
        arena.release(low);
        let new = arena.alloc(po(5, None));
        assert!(new < old);
        queue.add(&mut arena, old);
        queue.add(&mut arena, new);
        arena.release(old);
        arena.release(new);
        // The last of the set leaves first: the newer one, as the larger serial did before.
        assert_eq!(queue.pop(9), Some(new));
        assert_eq!(queue.pop(9), Some(old));
        assert_eq!(queue.pop(9), None);
    }

    #[test]
    fn the_queue_holds_what_it_has_and_gives_it_back() {
        let mut arena = PoArena::default();
        let mut queue = ProofObligationQueue::new();
        let a = arena.alloc(po(1, None));
        queue.add(&mut arena, a);
        queue.add(&mut arena, a);
        arena.release(a);
        assert_eq!(arena.stats().live, 1, "the queue holds it once");
        assert!(queue.remove(&mut arena, a));
        assert_eq!(arena.stats().live, 0);
        let b = arena.alloc(po(2, None));
        queue.add(&mut arena, b);
        arena.release(b);
        queue.clear(&mut arena);
        assert_eq!(arena.stats().live, 0);
    }

    #[test]
    fn input_bits_read_back_what_the_literals_say() {
        let inputs: Vec<Var> = (0..130).map(|i| Var(3 + 2 * i)).collect();
        // One literal per input, in order: every third one is true.
        let full: Vec<Lit> = inputs
            .iter()
            .enumerate()
            .map(|(i, &v)| Lit::new(v, i % 3 == 0))
            .collect();
        let bits = InputBits::from_lits(&inputs, &full);
        for i in 0..130 {
            assert_eq!(bits.get(i), i % 3 == 0, "input {i}");
        }
        // A list out of order and without some inputs is looked up; the others are false.
        let some = vec![
            Lit::new(inputs[100], true),
            Lit::new(inputs[1], false),
            Lit::new(inputs[64], true),
        ];
        let bits = InputBits::from_lits(&inputs, &some);
        let ones: Vec<usize> = (0..130).filter(|&i| bits.get(i)).collect();
        assert_eq!(ones, vec![64, 100]);
        // A variable that is no input is dropped, an empty list is all false.
        let other = InputBits::from_lits(&inputs, &[Lit::new(Var(4), true)]);
        assert!((0..130).all(|i| !other.get(i)));
        assert!((0..130).all(|i| !InputBits::from_lits(&inputs, &[]).get(i)));
        assert_eq!(bits.heap_bytes(), 3 * 8);
    }
}
