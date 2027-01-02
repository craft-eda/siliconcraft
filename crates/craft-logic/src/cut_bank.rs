//! The one cut bank: the cut sets of a body that the roots of a walk read, made when a root needs
//! them and freed when no reader needs them any more. It is generic over the store that holds the
//! sets ([`CutSets`]): the rewrite bank ([`crate::rwr::CutBank`], the cut store of ABC `rewrite`)
//! is its only store; the serial loop of `dc2` keeps its own sets ([`crate::dar_cut::Cuts`]).
//!
//! **Model.** The serial loop of ABC `rewrite` makes the cuts of a node at its visit, from the
//! cuts its fanins hold at that time (`Abc_NodeGetCutsRecursive`, `abcCut.c`), and drops the cuts
//! of every node an edit takes out of the table (`Abc_AigAndDelete`, `abcAig.c`). The bank keeps
//! every set equal to the one a fill of the body as it is makes (the exact bank of the round): the
//! sets of the sites of a wave are made before the wave, down to the sets it holds that no edit
//! has touched, by level in parallel ([`Bank::prepare`]); the decisions of the wave only read.
//!
//! **Edits.** After the splices of a wave ([`Bank::note_splice`]) the sets of the nodes the edits
//! took out of the table are dropped, and every node above an edit that was made before is marked
//! stale, without making a set: the mark goes up through the readers that were made before (a node
//! whose set is freed too, because a set above it was made from its set) and stops at a node that
//! was never made, which no set above can read. A stale set is made again when a site needs it or
//! a set above it that a site needs, from the sets below it that are not stale, so every set a
//! decision reads is the one a fill makes. A node is marked once until its set is made again, and
//! each mark looks at every reader of the node (made or not), so the work of the marks is the
//! readers of the nodes marked and of the nodes an edit set or made ([`BankStats::scanned`]), each
//! mark paid for by the make of the node before; the work of the sets is the sets a site needs.
//!
//! **Memory.** ABC bounds the cuts of a network that it does not edit with the fanout counts of
//! the nodes (`fDrop`, `Cut_NodeTryDroppingCuts`, `cutApi.c`): a node frees its cuts when every
//! reader has made its own. The bank keeps for each gate the number of readers that have no set
//! yet; a set is freed when that count is 0 and the node is more than [`FREE_LAG`] ids below the
//! first site of the wave (its decision is made). A gate that an edit makes, or whose operands an
//! edit sets, is a reader of its fanins without a set.
//!
//! The sets held are the sets of the frontier of the walk (the nodes with a reader above the
//! walk) and the sets of the last [`FREE_LAG`] ids behind it. The bound is the frontier plus
//! 2^20 sets of at most 250 cuts of 20 bytes each, 5.2 GB, and what a body holds is far below it
//! (1.46 M sets at the peak on `xiangshan.minimal`, 16.0 M gates). The lag exists because a gate
//! that an edit makes reads the sets of its fanins, and a set that was freed is made again with
//! every set below it that was freed too; the arrays of the bank are 19 bytes for each id (reader
//! count 4, the fanins counted 8, visit stamp 4, seen, stale and how the set was lost 1 each).
//!
//! **Cost.** The sets of a wave are made in parallel, one task for each node of a round
//! (`craft_kernel::try_map`) once a round has `PAR_ROUND` nodes or more; a round is the nodes whose
//! fanins in the wave are all made by the rounds before (the depth in the graph of the nodes to
//! make, not the level of the body, which is a few nodes wide for consecutive ids). The walk that
//! finds the nodes to make is serial and costs the nodes made. A splice costs its edit and the
//! marks above it.

use crate::network::{LocalLit, Reader};
use crate::storage::Storage;
use craft_api::diag::Diagnostic;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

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

    /// Keeps the set of `id`.
    fn store(&mut self, id: u32, set: Self::Set);

    /// Drops the set of `id`.
    fn forget(&mut self, id: u32);
}

/// The counters of a bank.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankStats {
    /// Sets made.
    pub made: u64,
    /// Sets made for a node that had a set before (freed or dropped, and needed again).
    pub made_again: u64,
    /// Sets freed because every reader had its own.
    pub freed: u64,
    /// Sets dropped because an edit took the node out of the table.
    pub dropped: u64,
    /// Sets made again for a node that held no set and whose set was last freed. A node that was
    /// freed and then marked stale is counted here, not under `made_stale`.
    pub made_after_free: u64,
    /// Sets made again for a node whose set an edit dropped.
    pub made_after_drop: u64,
    /// Sets made again for a node that still held its set, marked stale by an edit.
    pub made_stale: u64,
    /// Readers looked at by the marks of the stale sets (the readers of every node marked and of
    /// every node an edit set or made).
    pub scanned: u64,
    /// Nodes marked stale.
    pub marked: u64,
    /// Rounds of [`Bank::prepare`] that made sets (the depth of the graph of the nodes made).
    pub rounds: u64,
    /// Sets held now.
    pub held: u64,
    /// The most sets held at any time.
    pub held_peak: u64,
}

/// The faults of the tests, all off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each fault is its own independent switch of the tests"
)]
pub struct BankFaults {
    /// A set is not dropped when an edit takes its node out of the table.
    pub keep_gone: bool,
    /// A gate an edit makes or rewires is not counted as a reader of its fanins.
    pub readers_not_counted: bool,
    /// The sets of the sites of a wave are freed as soon as they are made, when no gate reads
    /// them (the decision finds none).
    pub free_made_sites: bool,
    /// No set is ever freed by the reader counts.
    pub never_free: bool,
    /// The nodes above an edit are not marked: a set above it is kept as it was.
    pub keep_stale: bool,
    /// The sets are made in rounds of the level of the body, as the first bank did, and not in
    /// rounds of the depth in the graph of the nodes to make (the result is the same, the rounds
    /// are narrower).
    pub global_rounds: bool,
}

/// The set of the node was freed.
const LOST_FREED: u8 = 1;
/// The set of the node was dropped by an edit.
const LOST_DROPPED: u8 = 2;

/// How many ids below the first site of a wave a set stays when no reader needs it any more: the
/// sets of the last 2^20 gates behind the walk are held besides the frontier. The value is on the
/// plateau of the measurements on the design page (a lag of 2^19, 2^20 and 2^21 make 7.6 M, 7.5 M
/// and 7.2 M sets on `snitch_cluster.default`, against 10.9 M with none, and hold 0.9 M, 1.4 M
/// and 2.5 M sets at the peak).
pub const FREE_LAG: u32 = 1 << 20;

/// The fewest gates of a round of [`Bank::make`] that run as a parallel map: a set costs tens of
/// microseconds (a merge of two lists of cuts), so a few of them pay for the map.
const PAR_ROUND: usize = 4;

/// The gates of `needed` (ascending by (level, id)) in rounds by their local level, each round in
/// the order of `needed`: a gate is in the round after the deepest fanin that is in `needed`.
/// Work: one sort of the ids and one binary search for each fanin, so the cost is
/// O(n log n) in the size of `needed` and the memory grows with the wave, not the design.
fn local_rounds<S: Storage>(aig: &S, needed: &[u32]) -> Vec<Vec<u32>> {
    let mut by_id: Vec<(u32, usize)> = needed.iter().copied().zip(0..).collect();
    by_id.sort_unstable();
    let mut local = vec![0usize; needed.len()];
    let mut rounds: Vec<Vec<u32>> = Vec::new();
    for (k, &n) in needed.iter().enumerate() {
        let mut depth = 0;
        if let Some((_, f)) = aig.cut_gate(n) {
            for l in f {
                if let Ok(at) = by_id.binary_search_by_key(&l.node(), |e| e.0) {
                    let j = by_id[at].1;
                    debug_assert!(
                        j < k,
                        "a gate reads a fanin of its own level or above: the levels are not kept"
                    );
                    depth = depth.max(local[j] + 1);
                }
            }
        }
        local[k] = depth;
        if rounds.len() <= depth {
            rounds.resize_with(depth + 1, Vec::new);
        }
        rounds[depth].push(n);
    }
    rounds
}

/// The gates of `needed` (ascending by (level, id)) in rounds by the level of the body: the
/// rounds of the first bank, kept for the fault `global_rounds`.
fn global_rounds<S: Storage>(aig: &S, needed: &[u32]) -> Vec<Vec<u32>> {
    let mut rounds: Vec<Vec<u32>> = Vec::new();
    let mut level = None;
    for &n in needed {
        if level != Some(aig.level(n)) {
            level = Some(aig.level(n));
            rounds.push(Vec::new());
        }
        if let Some(r) = rounds.last_mut() {
            r.push(n);
        }
    }
    rounds
}

/// The marker of a gate that is not counted on a fanin.
const NONE: [u32; 2] = [u32::MAX; 2];

/// The cut sets of the nodes of a body in the store `T`, made when the sites of a wave need them.
pub struct Bank<T: CutSets> {
    sets: T,
    /// For each node, the gate readers that have no set yet.
    unmade: Vec<u32>,
    /// For each gate that is counted in `unmade`, the fanins it is counted on (`NONE` for a gate
    /// that is not counted: it has a set, or it is dead, or the walk is past it).
    counted_on: Vec<[u32; 2]>,
    /// The lowest site of the latest wave: a gate below it that an edit rewires is not counted,
    /// because the walk does not come back to make its set.
    walk: u32,
    /// For each node, whether a set was made for it before.
    seen: Vec<bool>,
    /// For each node, whether an edit may have changed what a fresh make of its set gives: a node
    /// that was made before and has a node an edit set or made in its cone. The set it holds (if
    /// any) is made again when a site needs it.
    stale: Vec<bool>,
    /// The visit stamp of the walk that finds the nodes to make.
    stamp_of: Vec<u32>,
    stamp: u32,
    /// The ids behind the walk below which a set is freed ([`FREE_LAG`]).
    free_lag: u32,
    /// For each node whose set is gone, how it went: [`LOST_FREED`] or [`LOST_DROPPED`].
    lost: Vec<u8>,
    /// The nodes whose count fell to 0, lowest first.
    freeable: BinaryHeap<Reverse<u32>>,
    stats: BankStats,
    faults: BankFaults,
}

impl<T: CutSets> Bank<T> {
    /// A bank of `aig` with no set: every live gate is a reader of its fanins that has none.
    #[must_use]
    pub fn new<S: Storage>(aig: &S) -> Bank<T> {
        let n = aig.num_ids() as usize;
        let mut unmade = vec![0u32; n];
        let mut counted_on = vec![NONE; n];
        for id in 0..aig.num_ids() {
            if T::role(aig, id) == Role::Gate
                && aig.is_live(id)
                && let Some((_, f)) = aig.cut_gate(id)
            {
                counted_on[id as usize] = f.map(LocalLit::node);
                for l in f {
                    unmade[l.node() as usize] += 1;
                }
            }
        }
        Bank {
            sets: T::start(aig),
            unmade,
            counted_on,
            walk: 0,
            seen: vec![false; n],
            stale: vec![false; n],
            stamp_of: vec![0; n],
            stamp: 0,
            free_lag: FREE_LAG,
            lost: vec![0; n],
            freeable: BinaryHeap::new(),
            stats: BankStats::default(),
            faults: BankFaults::default(),
        }
    }

    /// The lag of the frees ([`FREE_LAG`]): a test sets 0 to free the sets as soon as the frontier
    /// of the walk leaves them.
    pub fn set_free_lag(&mut self, lag: u32) {
        self.free_lag = lag;
    }

    /// The bank with the faults of a test.
    pub fn set_faults(&mut self, faults: BankFaults) {
        self.faults = faults;
    }

    fn fit(&mut self, n: usize) {
        if self.unmade.len() < n {
            self.unmade.resize(n, 0);
            self.counted_on.resize(n, NONE);
            self.seen.resize(n, false);
            self.stale.resize(n, false);
            self.stamp_of.resize(n, 0);
            self.lost.resize(n, 0);
        }
    }

    /// Follows the edits of a wave without making a set: the sets of `gone`, the nodes the edits
    /// took out of the table of gates (the removed cone and the gates whose operands were set), are
    /// dropped (`Abc_AigAndDelete`), and each live gate of `gone` and `new` (the gates the edits
    /// made) is a reader without a set of its fanins.
    pub fn note_splice<S: Storage>(&mut self, aig: &S, gone: &[u32], new: &[u32]) {
        self.fit(aig.num_ids() as usize);
        let mut all: Vec<u32> = gone.iter().chain(new).copied().collect();
        all.sort_unstable();
        all.dedup();
        for &n in gone {
            if self.sets.has(n) && !self.faults.keep_gone {
                self.sets.forget(n);
                self.lost[n as usize] = LOST_DROPPED;
                self.stats.dropped += 1;
                self.stats.held -= 1;
            }
            // the gate is counted on the fanins it had; it is counted again on the ones it has
            self.uncount(n);
        }
        if !self.faults.keep_stale {
            self.mark_stale(aig, &all);
        }
        if self.faults.readers_not_counted {
            return;
        }
        for n in all {
            if n >= self.walk
                && aig.is_live(n)
                && !self.sets.has(n)
                && T::role(aig, n) == Role::Gate
                && let Some((_, f)) = aig.cut_gate(n)
            {
                self.counted_on[n as usize] = f.map(LocalLit::node);
                for l in f {
                    self.unmade[l.node() as usize] += 1;
                }
            }
        }
    }

    /// Marks the nodes above the nodes `seeds`, which an edit set or made, that were made before:
    /// what a fresh make of their set gives may differ from the set they hold, or held. The mark
    /// goes up through the nodes that were made before (also those whose set is freed, a set above
    /// them was made from theirs) and stops at a node that has none, which no set above can read;
    /// a node is marked once until its set is made again, so the work is the nodes marked.
    fn mark_stale<S: Storage>(&mut self, aig: &S, seeds: &[u32]) {
        let mut stack: Vec<u32> = seeds.to_vec();
        while let Some(n) = stack.pop() {
            for r in aig.fanouts(n) {
                self.stats.scanned += 1;
                if let Reader::Gate(g) = r
                    && self.seen[g as usize]
                    && !self.stale[g as usize]
                {
                    self.stale[g as usize] = true;
                    self.stats.marked += 1;
                    stack.push(g);
                }
            }
        }
    }

    /// `n` is no longer a reader without a set of the fanins it was counted on.
    fn uncount(&mut self, n: u32) {
        let on = std::mem::replace(&mut self.counted_on[n as usize], NONE);
        for m in on {
            if m != u32::MAX {
                self.lose_reader(m);
            }
        }
    }

    fn lose_reader(&mut self, m: u32) {
        let c = &mut self.unmade[m as usize];
        if *c > 0 {
            *c -= 1;
            if *c == 0 {
                self.freeable.push(Reverse(m));
            }
        }
    }

    /// Makes the sets the `sites` of a wave need and do not have, exactly from the sets of their
    /// fanins, down to the sets that exist; a missing set of a fanin is made the same way. The
    /// nodes more than [`FREE_LAG`] ids below the lowest site whose readers all have a set are
    /// freed first.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn prepare<S: Storage>(&mut self, aig: &S, sites: &[u32]) -> Result<(), Diagnostic> {
        self.fit(aig.num_ids() as usize);
        let first = sites.iter().copied().min().unwrap_or(0);
        self.walk = self.walk.max(first);
        let free_below = first.saturating_sub(self.free_lag);
        while let Some(&Reverse(n)) = self.freeable.peek() {
            if n >= free_below {
                break;
            }
            self.freeable.pop();
            self.free_if_unread(n);
        }
        let needed = self.walk(aig, sites);
        self.make(aig, &needed)?;
        if self.faults.free_made_sites {
            for &s in sites {
                if self.unmade[s as usize] == 0 {
                    self.free_if_unread(s);
                }
            }
        }
        self.stats.held_peak = self.stats.held_peak.max(self.stats.held);
        Ok(())
    }

    fn free_if_unread(&mut self, n: u32) {
        if self.unmade[n as usize] == 0 && !self.faults.never_free && self.sets.has(n) {
            self.sets.forget(n);
            self.lost[n as usize] = LOST_FREED;
            self.stats.freed += 1;
            self.stats.held -= 1;
        }
    }

    /// The gates of the cones of `sites` that have no set, by (level, id): an explicit stack down
    /// to the sets that exist, leaves get the set of themselves. Nodes of another region and
    /// barriers are leaves of their readers' cuts (`CutStore::compute_set`) and need no walk.
    fn walk<S: Storage>(&mut self, aig: &S, sites: &[u32]) -> Vec<u32> {
        self.stamp += 1;
        let stamp = self.stamp;
        let mut stack: Vec<u32> = sites.iter().rev().copied().collect();
        let mut needed = Vec::new();
        while let Some(n) = stack.pop() {
            if self.stamp_of[n as usize] == stamp {
                continue;
            }
            self.stamp_of[n as usize] = stamp;
            if !aig.is_live(n) || (self.sets.has(n) && !self.stale[n as usize]) {
                continue;
            }
            match T::role(aig, n) {
                Role::Leaf => {
                    self.sets.set_input(aig, n);
                    self.stats.held += 1;
                }
                Role::Gate => {
                    needed.push(n);
                    if let Some((_, f)) = aig.cut_gate(n) {
                        let tag = aig.cut_tag(n);
                        for l in f {
                            let m = l.node();
                            if aig.cut_tag(m) == tag && !aig.cut_barrier(m) {
                                stack.push(m);
                            }
                        }
                    }
                }
                Role::Other => {}
            }
        }
        needed.sort_unstable_by_key(|&n| (aig.level(n), n));
        needed
    }

    /// Makes the sets of `needed` and stores them. A set is made from the sets of its fanins only,
    /// so the gates go in rounds by their depth in the graph of `needed` (the local level: 0 when
    /// every fanin holds a set already, else one above the deepest fanin in `needed`), and the
    /// gates of a round are independent. A wave of consecutive ids has a few gates for each global
    /// level but most gates at local level 0, so this is the parallelism the global level lacks.
    /// A round runs in parallel from [`PAR_ROUND`] gates; the sets are stored round by round in
    /// the order of `needed`, and a set is a function of the sets of its fanins, so the bank does
    /// not depend on the thread count or on the rounds.
    fn make<S: Storage>(&mut self, aig: &S, needed: &[u32]) -> Result<(), Diagnostic> {
        let rounds = if self.faults.global_rounds {
            global_rounds(aig, needed)
        } else {
            local_rounds(aig, needed)
        };
        for ids in &rounds {
            self.stats.rounds += 1;
            let made: Vec<Option<T::Set>> = if ids.len() < PAR_ROUND {
                ids.iter().map(|&n| self.sets.compute_set(aig, n)).collect()
            } else {
                let sets = &self.sets;
                craft_kernel::try_map(ids, |_, &n| Ok(sets.compute_set(aig, n)))?
            };
            for (&n, set) in ids.iter().zip(made) {
                if let Some(set) = set {
                    self.stored(n, set);
                }
            }
        }
        Ok(())
    }

    /// Stores the set of `n`: each fanin has one reader less without a set.
    fn stored(&mut self, n: u32, set: T::Set) {
        let had = self.sets.has(n);
        if !had {
            self.stats.held += 1;
        }
        self.stale[n as usize] = false;
        self.sets.store(n, set);
        self.stats.made += 1;
        if std::mem::replace(&mut self.seen[n as usize], true) {
            self.stats.made_again += 1;
            match (had, self.lost[n as usize]) {
                (true, _) => self.stats.made_stale += 1,
                (false, LOST_DROPPED) => self.stats.made_after_drop += 1,
                (false, _) => self.stats.made_after_free += 1,
            }
        }
        self.lost[n as usize] = 0;
        self.uncount(n);
        if self.unmade[n as usize] == 0 {
            self.freeable.push(Reverse(n));
        }
    }

    /// The store, to read its sets.
    #[must_use]
    pub fn sets(&self) -> &T {
        &self.sets
    }

    /// The counters.
    #[must_use]
    pub fn stats(&self) -> BankStats {
        self.stats
    }
}
