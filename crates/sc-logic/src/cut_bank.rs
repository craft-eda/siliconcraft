//! The one cut bank: the cut sets of every node of a body, filled by level in parallel and
//! refreshed before each wave of edits. It is generic over the store that holds the sets
//! ([`CutSets`]): the rewrite bank ([`crate::rwr::CutBank`], the cut store of ABC `rewrite`) and the
//! dar bank ([`crate::dar_cut::DarBank`], the 8 slots of 4 leaves of the `dar` package) are two
//! stores of this one bank, so the fill and the refresh exist once.
//!
//! The serial loops make the set of a node at its visit, from the sets of its fanins as the edits
//! before it left them. A bank makes the sets before the wave, in parallel, and follows the edits of
//! the wave before the next one. What a store computes is a pure function of the sets of the fanins
//! and the network ([`CutSets::compute_set`]), so the serial loop and the bank call the same code.

use crate::network::Reader;
use crate::storage::Storage;
use sc_api::diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

/// What a node is for the bank.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// A node whose set is made from its fanins ([`CutSets::compute_set`]).
    Gate,
    /// A node that is a leaf of the cuts of its readers: it gets the set of itself.
    Leaf,
    /// A node without a set.
    Other,
}

/// A store of cut sets with the part of the computation that the bank needs.
pub trait CutSets: Sync + Sized {
    /// One set, as [`CutSets::compute_set`] makes it and [`CutSets::store`] keeps it.
    type Set: Send;

    /// An empty store for the body `aig`.
    fn start<S: Storage>(aig: &S) -> Self;

    /// What node `id` of `aig` is for this store.
    fn role<S: Storage>(aig: &S, id: u32) -> Role;

    /// Gives the leaf `id` the set of itself.
    fn set_input<S: Storage>(&mut self, aig: &S, id: u32);

    /// Whether `id` has a set.
    fn has(&self, id: u32) -> bool;

    /// The set of the gate `id` from the sets of its fanins that this store holds and the current
    /// references, without storing it: a pure function of those, so the sets of one level are made
    /// in parallel and the serial loop makes one at its visit with the same code. `None` when `id`
    /// is no gate.
    fn compute_set<S: Storage>(&self, aig: &S, id: u32) -> Option<Self::Set>;

    /// Whether `new` differs, for the readers of `id`, from the set the store holds (no set counts as
    /// different). A refresh makes the readers of a node again only when this is true.
    fn changed(&self, id: u32, new: &Self::Set) -> bool;

    /// Keeps the set of `id`.
    fn store(&mut self, id: u32, set: Self::Set);

    /// Drops the set of `id`.
    fn forget(&mut self, id: u32);

    /// Whether a fault of the session turns the refresh off (the test of the refresh needs it).
    #[inline]
    fn refresh_skipped<S: Storage>(_aig: &S) -> bool {
        false
    }
}

/// The cut sets of every node of a body in the store `T`.
///
/// Memory: one set for each gate and leaf (the work of the walk) and, while a level is made, the
/// sets of that level; the store states its own size per node. The bank lives for the steps of one
/// pass over the body and is dropped with it.
pub struct Bank<T: CutSets> {
    sets: T,
}

impl<T: CutSets> Bank<T> {
    /// The sets of every gate of `aig`: the leaves get the set of themselves, then the gates of each
    /// level are made in parallel from the sets of the levels below (a gate reads only fanins of a
    /// lower level) and stored in id order, so the bank does not depend on the thread count.
    ///
    /// # Errors
    /// The error of the parallel map (none is raised by the computation itself).
    pub fn fill<S: Storage>(aig: &S) -> Result<Bank<T>, Diagnostic> {
        let mut sets = T::start(aig);
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        for id in 0..aig.num_ids() {
            match T::role(aig, id) {
                Role::Gate => {
                    if aig.is_live(id) {
                        let l = aig.level(id) as usize;
                        if by_level.len() <= l {
                            by_level.resize_with(l + 1, Vec::new);
                        }
                        by_level[l].push(id);
                    }
                }
                Role::Leaf => {
                    if aig.is_live(id) {
                        sets.set_input(aig, id);
                    }
                }
                Role::Other => {}
            }
        }
        for ids in by_level {
            let made = sc_kernel::try_map(&ids, |_, &n| Ok(sets.compute_set(aig, n)))?;
            for (&n, set) in ids.iter().zip(made) {
                if let Some(set) = set {
                    sets.store(n, set);
                }
            }
        }
        Ok(Bank { sets })
    }

    /// Follows the edits of a wave. `gone` are the nodes they took out of the table of gates and
    /// `frontier` the nodes whose operands they set or that they made (the readers of a replaced
    /// root, the gates the cascade rewired, every node the build and the cascade made, XOR rows
    /// included).
    ///
    /// The sets of `gone` are dropped, a leaf without a set gets the set of itself, and the gates of
    /// the frontier, the live nodes of `gone` and, from them upward, the readers of every gate whose
    /// set changed ([`CutSets::changed`]) are made again from the sets of their fanins, in order of
    /// level. A set names a removed node only in the closure of those gates (a cut of a gate has a
    /// leaf of a fanin's cut, so the first gates that name a leaf are its readers), so afterwards no
    /// set names a removed node.
    ///
    /// For a store whose sets do not read references (the rewrite store), every set is then the one
    /// a fill of the body as it is would make. For a store that reads references to choose slots
    /// and values (the dar store), a set outside the closure keeps the values and evictions made
    /// under the references of its own making: it is not remade when only the references of its
    /// leaves changed (a departure from the serial loop, which makes the set at the visit).
    ///
    /// Serial, and edit-sized: a gate is made again only if a set below it changed, so the work
    /// follows the edits of the wave and never the body. Returns the gates made again, in the order
    /// they were made.
    pub fn refresh<S: Storage>(&mut self, aig: &S, gone: &[u32], frontier: &[u32]) -> Vec<u32> {
        if T::refresh_skipped(aig) {
            return Vec::new();
        }
        for &n in gone {
            self.sets.forget(n);
        }
        let mut work: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        let readers_of = |n: u32, work: &mut BTreeMap<u32, BTreeSet<u32>>| {
            for r in aig.fanouts(n) {
                if let Reader::Gate(g) = r
                    && T::role(aig, g) == Role::Gate
                    && aig.is_live(g)
                {
                    work.entry(aig.level(g)).or_default().insert(g);
                }
            }
        };
        for &n in frontier.iter().chain(gone) {
            if !aig.is_live(n) {
                continue;
            }
            match T::role(aig, n) {
                Role::Gate => {
                    work.entry(aig.level(n)).or_default().insert(n);
                }
                Role::Leaf if !self.sets.has(n) => {
                    // a leaf made or taken out of the table: its set is itself again, and its
                    // readers change
                    self.sets.set_input(aig, n);
                    readers_of(n, &mut work);
                }
                _ => {}
            }
        }
        let mut redone = Vec::new();
        while let Some((_, nodes)) = work.pop_first() {
            for n in nodes {
                let Some(set) = self.sets.compute_set(aig, n) else {
                    continue;
                };
                let changed = self.sets.changed(n, &set);
                self.sets.store(n, set);
                redone.push(n);
                if changed {
                    readers_of(n, &mut work);
                }
            }
        }
        redone
    }

    /// The store, to read its sets.
    #[must_use]
    pub fn sets(&self) -> &T {
        &self.sets
    }
}
