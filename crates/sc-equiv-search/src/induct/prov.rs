//! Drop provenance: for each dropped item of a loop, the state that dropped it and the items
//! dropped before it that this state violates (untrusted, diagnostic only; no verdict reads it).
//!
//! Definitions. `S` is the item set of one loop as `items()` builds it; an item id is its index.
//! A drop event `e` drops item `i` with a witness `W(e)`, a frame-0 state. `D(e)` is the dead
//! set of the event: the items not alive at the validity fold that admitted the witness (the
//! items of the same solver call count for the lanes; the dead set at the start of a wave for
//! a replay; the lane drops of the same call do not count). The parents of `e` are the items of
//! `D(e)` that `W(e)` violates at frame 0. A drop with no parent is a root, and what a root
//! says depends on its witness ([`Witness::claim`]):
//! - `model`, `lane`, `replay`: the witness state satisfies every item of `S`, so `i` is not
//!   inductive relative to `S` (`not-inductive`);
//! - `base`, `reset`: the item is violated in the reset state, or one step after it, which are
//!   reachable states (`violated`); no hypothesis is involved;
//! - `exhausted`, `base-exhausted`: the call ran out of conflicts, there is no state and no
//!   claim (`no-witness`). Such a root is no non-inductive item; it only says that nothing
//!   explains the drop. Its descendants are counted like those of any root, and the number
//!   means "drops that no state explains without it", not a proved dependence.
//!
//! The claim is one-directional. A root is a drop that no earlier drop explains. A drop with
//! parents says only that its witness violates them; another witness might not.
//!
//! Witness choice for the lanes and the replay: the lowest lane that fails the item, is valid
//! and violates no dead item (`nopar`); else the lowest failing lane. For a model the witness
//! is the model state, checked against the items live at the start of the round (the
//! hypotheses of the call); a model that breaks one is [`Witness::ModelInvalid`], has no
//! parents and is no root.
//!
//! Cost and memory. Per event one pass over the items (the same order as the validity fold
//! that exists) and one union of root sets per parent; the parents of a lane are made once
//! per lane (at most 64 per call). A row is 16 bytes per item (sequence, latest parent, parent
//! count, the witness kind and store index packed) plus the 24 bytes of the `Vec` header of its
//! root set, so 40 bytes per item. The root sets are one bitset per dropped item over the
//! roots known when it was dropped: `R x drops` bits at most, `R` the number of roots.
//! Everything is on the thread of the loop; the replay computes its hits and the parents of the
//! winning hit of each item in parallel from the dead set at the start of the wave (read only)
//! and merges them in item order, so the result is the same at any thread count.

use super::{Item, holds};
use sc_equiv_aig::Lit;

/// What the witness of a drop is ([`super::Dropped::witness`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Witness {
    /// The state of a solver model.
    Model,
    /// A lane around a model.
    Lane,
    /// A stored state of an earlier loop or round.
    Replay,
    /// The model of a call of the step from the reset state: a reachable state.
    Reset,
    /// The base case: the item is violated in the reset state.
    Base,
    /// The base call ran out of conflicts: no witness.
    BaseExhausted,
    /// A step call ran out of conflicts: no witness.
    Exhausted,
    /// A model state that breaks an item live at the start of its round.
    ModelInvalid,
    /// A drop whose provenance no site recorded; a bug if it is ever seen.
    Missing,
}

impl Witness {
    /// The name in `drops.tsv` and `roots.tsv`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Witness::Model => "model",
            Witness::Lane => "lane",
            Witness::Replay => "replay",
            Witness::Reset => "reset",
            Witness::Base => "base",
            Witness::BaseExhausted => "base-exhausted",
            Witness::Exhausted => "exhausted",
            Witness::ModelInvalid => "model-invalid",
            Witness::Missing => "missing",
        }
    }

    /// What a root with this witness claims: `not-inductive` (the witness satisfies the whole
    /// set), `violated` (the item fails in a reachable state from reset), `no-witness` (the call
    /// ran out; no claim), `invalid` or `missing`.
    #[must_use]
    pub fn claim(self) -> &'static str {
        match self {
            Witness::Model | Witness::Lane | Witness::Replay => "not-inductive",
            Witness::Base | Witness::Reset => "violated",
            Witness::BaseExhausted | Witness::Exhausted => "no-witness",
            Witness::ModelInvalid => "invalid",
            Witness::Missing => "missing",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }

    fn from_code(c: u32) -> Witness {
        match c {
            0 => Witness::Model,
            1 => Witness::Lane,
            2 => Witness::Replay,
            3 => Witness::Reset,
            4 => Witness::Base,
            5 => Witness::BaseExhausted,
            6 => Witness::Exhausted,
            7 => Witness::ModelInvalid,
            _ => Witness::Missing,
        }
    }
}

const NONE: u32 = u32::MAX;
/// The bits of `Row::meta` that hold the store index plus one (0: none).
const STORE_BITS: u32 = 28;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Row {
    /// The order of the drop in the loop; `NONE` while the item is alive.
    seq: u32,
    /// The latest dropped parent, `NONE` for none.
    parent: u32,
    /// The number of parents.
    parents: u32,
    /// The witness kind in the top 4 bits, the store index plus one in the low 28 bits.
    meta: u32,
}

const ALIVE: Row = Row {
    seq: NONE,
    parent: NONE,
    parents: 0,
    meta: 0,
};

/// The parents of one drop event: how many, the latest dropped, and the union of their root
/// sets.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(super) struct Parents {
    pub count: u32,
    /// The latest dropped parent and its sequence number.
    latest: Option<(u32, u32)>,
    set: Vec<u64>,
}

impl Parents {
    pub(super) fn none() -> Parents {
        Parents::default()
    }
}

/// The provenance of the drops of one loop.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Prov {
    rows: Vec<Row>,
    next: u32,
    /// Per item, the roots (as indices into `roots`) it descends from, as a bitset; empty for
    /// an item that is alive or has no root.
    sets: Vec<Vec<u64>>,
    /// The item of each root, in the order the roots were found.
    roots: Vec<u32>,
}

/// What a dropped item's provenance reads as ([`Prov::read`]).
pub(super) struct Read {
    pub witness: Witness,
    pub parent: Option<u32>,
    pub parents: u32,
    pub store: Option<u32>,
    pub root: Option<u32>,
    pub roots: u32,
}

impl Prov {
    pub(super) fn new(n: usize) -> Prov {
        Prov {
            rows: vec![ALIVE; n],
            next: 0,
            sets: vec![Vec::new(); n],
            roots: Vec::new(),
        }
    }

    fn ensure(&mut self, i: usize) {
        if self.rows.len() <= i {
            self.rows.resize(i + 1, ALIVE);
            self.sets.resize(i + 1, Vec::new());
        }
    }

    /// Records the drop of `i` with its witness, its parents and the store index of the state.
    /// A drop without parents is a root unless the witness is invalid. Sequence numbers are
    /// given in the order of the calls.
    pub(super) fn set(&mut self, i: usize, w: Witness, p: Parents, store: Option<u32>) {
        self.ensure(i);
        let seq = self.next;
        self.next += 1;
        let mut set = p.set;
        if p.count == 0 && w != Witness::ModelInvalid {
            let r = self.roots.len();
            self.roots.push(u32::try_from(i).unwrap_or(NONE));
            set = vec![0; r / 64 + 1];
            set[r / 64] |= 1 << (r % 64);
        }
        let store = store
            .filter(|&s| s < (1 << STORE_BITS) - 1)
            .map_or(0, |s| s + 1);
        self.rows[i] = Row {
            seq,
            parent: p.latest.map_or(NONE, |(j, _)| j),
            parents: p.count,
            meta: w.code() << STORE_BITS | store,
        };
        self.sets[i] = set;
    }

    /// Adds the dead item `j` to the parents `acc` of an event.
    pub(super) fn absorb(&self, acc: &mut Parents, j: u32) {
        let seq = self.rows.get(j as usize).map_or(0, |r| r.seq.min(NONE - 1));
        acc.count += 1;
        if acc.latest.is_none_or(|(_, s)| seq > s) {
            acc.latest = Some((j, seq));
        }
        let from = self.sets.get(j as usize).map_or(&[][..], Vec::as_slice);
        if acc.set.len() < from.len() {
            acc.set.resize(from.len(), 0);
        }
        for (a, &b) in acc.set.iter_mut().zip(from) {
            *a |= b;
        }
    }

    /// The provenance of the dropped item `i`; `None` if it was not recorded.
    pub(super) fn read(&self, i: usize) -> Option<Read> {
        let row = self.rows.get(i).filter(|r| r.seq != NONE)?;
        let set = &self.sets[i];
        let mut roots = 0;
        let mut root: Option<u32> = None;
        for (w, &word) in set.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let r = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                roots += 1;
                let id = self.roots[r];
                root = Some(root.map_or(id, |m| m.min(id)));
            }
        }
        let store = row.meta & ((1 << STORE_BITS) - 1);
        Some(Read {
            witness: Witness::from_code(row.meta >> STORE_BITS),
            parent: (row.parent != NONE).then_some(row.parent),
            parents: row.parents,
            store: store.checked_sub(1),
            root,
            roots,
        })
    }

    /// The roots as item ids in increasing order, with the number of dropped items that
    /// descend from each (the root itself not counted).
    pub(super) fn descendants(&self) -> Vec<(u32, u32)> {
        let mut count = vec![0u32; self.roots.len()];
        for (i, set) in self.sets.iter().enumerate() {
            for (w, &word) in set.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let r = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if self.roots[r] as usize != i {
                        count[r] += 1;
                    }
                }
            }
        }
        let mut out: Vec<(u32, u32)> = self.roots.iter().copied().zip(count).collect();
        out.sort_unstable();
        out
    }
}

/// What the validity fold at frame 0 sees: the lanes where the live items hold, and for each
/// dead item the lanes where it fails.
pub(super) struct Fold {
    /// The lanes in which every live item holds (among the `present` ones).
    pub valid: u64,
    /// The lanes in which every item live at the start of the round holds.
    pub hr_ok: u64,
    /// Per dead item with a failing lane, the item and the lanes where it fails.
    dead: Vec<(u32, u64)>,
    /// The lanes in which some dead item fails.
    any: u64,
}

impl Fold {
    /// One pass over the items at frame 0 (`w`): `alive` is the validity set, `h_r` (if any)
    /// the items live at the start of the round, `present` the lanes that exist.
    pub(super) fn new(
        items: &[Item],
        alive: &[bool],
        h_r: Option<&[bool]>,
        present: u64,
        w: &dyn Fn(Lit) -> u64,
    ) -> Fold {
        let mut valid = present;
        let mut hr_dead_ok = !0u64;
        let mut dead = Vec::new();
        let mut any = 0;
        for (k, item) in items.iter().enumerate() {
            if alive[k] {
                valid &= holds(item, w);
            } else {
                let fail = !holds(item, w);
                if fail != 0 {
                    dead.push((u32::try_from(k).unwrap_or(NONE), fail));
                    any |= fail;
                    if h_r.is_some_and(|h| h[k]) {
                        hr_dead_ok &= !fail;
                    }
                }
            }
        }
        // A loop only loses items, so the live items are in `H_r` too: the model state is
        // valid when the live items hold and so do the items dropped since the round began.
        Fold {
            valid,
            hr_ok: valid & hr_dead_ok,
            dead,
            any,
        }
    }

    /// The lane to report for the failing lanes `fails` (valid ones): the lowest without a
    /// dead violation, else the lowest.
    pub(super) fn choose(&self, fails: u64) -> u32 {
        let good = fails & !self.any;
        if good != 0 {
            good.trailing_zeros()
        } else {
            fails.trailing_zeros()
        }
    }

    /// The parents of a witness in `lane`: the dead items that fail there.
    pub(super) fn parents(&self, prov: &Prov, lane: u32) -> Parents {
        let mut acc = Parents::none();
        for &(j, mask) in &self.dead {
            if mask >> lane & 1 == 1 {
                prov.absorb(&mut acc, j);
            }
        }
        acc
    }
}
