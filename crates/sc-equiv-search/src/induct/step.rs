//! One round of [`StepCheck::Each`] on a reduced model (untrusted).
//!
//! The round's model is a structurally hashed AIG of the two frames of the step, built only
//! for the cones of the items, in three moves:
//!
//! 1. Speculative reduction, as the signal correspondence of `scorr` \[@mishchenko08\] and
//!    the register correspondence of \[@vaneijk00\]: a live item that equates two frame-0
//!    latches, or a latch and a constant, and that has no excuse left at frame 0, makes them
//!    one variable of the model. Frame-0 latches are free, so this only narrows frame 0 to the
//!    states in which the item holds: it is the item's hypothesis, not an assumption on top of
//!    it. Its excuse is left when it is `first` (0 in this case, see below) or a guard that
//!    another merged item makes 0, as an x rail that a live `gx == 0` sets. Every other live
//!    item `e | a == b` on latches with an open excuse becomes structural ([`reparam`]):
//!    the variable of `b` stands for `e ? b' : a` with `b'` free, which gives exactly the
//!    frame-0 states where the item holds, so the item is settled. Every other live item
//!    stays a frame-0 hypothesis: its literal in the model, asserted.
//! 2. Sweeping, as FRAIG \[@mishchenko05\] and the SAT sweeping of \[@kuehlmann02\], with the
//!    engineering of \[@mishchenko06c\]: the model is simulated on random words and its nodes
//!    are put in classes by their values; in topological order each node is checked against
//!    the first node of its class by a SAT call with [`SWEEP_SHARE`] of the round's conflict
//!    limit, and merged into it when they are equal. A counterexample is kept and every 64 of them are
//!    simulated together to split the classes; the solver holds only the cones of its calls
//!    and is made again once it has [`RECYCLE_VARS`] variables and [`RECYCLE_CALLS`] calls. The merges are equalities of
//!    the logic alone, true in every state. The sweep also merges under x rails: a gold
//!    value (built after its x rail `e`, or a gold gate under the rail its fanout shares)
//!    and a partner that agree wherever `e` is 0 ([`Sweep::guarded_pairs`]); a call under
//!    `e == 0` that shows `e | k == p` makes the later one `e ? k : p`, again an equality of
//!    the logic alone. A register pair whose next-state cones agree after the merges has
//!    the violation literal 0 and needs no call.
//! 3. One call per live item whose violation at frame 1 is not the constant 0: the cone of
//!    the violation and the frame-0 hypotheses whose cone lies inside it (the start set, no
//!    new variable). A model is completed to a frame-0 state and every hypothesis the solver
//!    does not hold is evaluated in it (on its cone only); the ones it violates are added and the call is made
//!    again, until the state satisfies all of them ([`Hyps`]). Consecutive items whose cones
//!    meet share a solver (up to [`GROUP_VARS`] variables), so learned clauses serve the
//!    group; a learned clause follows from the clauses, and every hypothesis added is a true
//!    hypothesis. The call costs the cone and the hypotheses the refinement needs.
//! 4. A step call that runs out is called once more when its group ends, in the same solver,
//!    if another call ran there after it ([`retry_group`]); otherwise its item is dropped.
//!
//! The step from the reset state (`first` set at frame 0) does not depend on the round: the
//! frame-0 state is the reset state, where every live bad property holds (the base case
//! showed it for every reset state) and every candidate is excused by `first`. It is checked
//! once, in the first round, with the latches at their reset values: a bounded model check of
//! the step after reset. Every later step model takes `first` as 0 at frame 0.
//!
//! An AIG without latches (a combinational miter) has no state and no marker: an item at
//! frame 1 reads the frame-1 inputs alone, a hypothesis the frame-0 inputs alone, so no call
//! takes a hypothesis and each call is the plain query of its item, swept. There is no reset
//! round, and the plain base case, which does not sweep, is skipped (`fixed_point`).
//!
//! The fixed point is the one of the plain encoding, but for items whose call runs out for
//! good, which only weakens the set. Every other drop is a real counterexample to induction:
//! the model of the call, with every leaf it does not encode 0, is a full frame-0 state that
//! satisfies all hypotheses of the round (the refinement checked each one), and the item fails
//! at frame 1 in it. A call that is unsatisfiable on fewer hypotheses is unsatisfiable on all
//! of them. The refinement ends: each pass adds a hypothesis the solver does not hold.
//! A merge of the sweep is a true equality, so it changes no answer; a structural
//! hypothesis gives the same frame-0 states as the asserted one.
//!
//! Cost per round, with `C` the nodes of the cones of the live items in the model: building
//! and simulating it `O(C)`, the substitution `O(n)` per pass (a pass per guard level), each
//! 64 sweep counterexamples `O(C)` to simulate and split the classes, each sweep call the
//! cones it adds to a solver of at most [`RECYCLE_VARS`] variables (plus one cone), each item
//! call `O(cone + its start set)` to encode, `O(model + hypotheses)` to evaluate a model and
//! once more per refinement pass, the guarded pairs `O(C)` per rail for at most
//! [`GUARD_PASSES`] rails, and a call per pair (a pair under its own rail at the item
//! limit). Memory `O(C)` words.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and solver literals of small gates"
)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, RailMap};
use sc_sat::{BatSolver, Lit as SLit, Model, SatResult, SatSolver};

use super::sweeplog::{
    CONE_CAP, ExhaustedPair, NO_SCOPE, REGION_DEPTH, ScopeTable, SweepCall, SweepEnd, sides_label,
};
use super::{
    Induction, Item, Lanes, PHASE_ROW_CALLS, Parents, PhaseProgress, Rel, RoundLog, Run,
    SWEEP_ROW_CALLS, StepCheck, Witness,
};
use crate::SearchStop;

/// A literal of a round's model: `2 * node + complement`. Node 0 is the constant 0.
type G = u32;
const G0: G = 0;
const G1: G = 1;
pub(super) const NONE: G = u32::MAX;
/// A structure id not made yet.
const UNSET: u32 = u32::MAX - 1;

/// The random simulation words of each node.
const RANDOM_WORDS: usize = 4;
/// The sweep makes its solver again when it has more than [`RECYCLE_VARS`] variables and
/// has answered [`RECYCLE_CALLS`] calls since it was made (both measured on ibex-small, see the
/// design page).
const RECYCLE_VARS: u32 = 5000;
/// The conflicts of a sweep call: the round's limit divided by this, a tenth (measured on
/// ibex-small, see the design page).
const SWEEP_SHARE: u64 = 10;
const RECYCLE_CALLS: u64 = 100;
/// The words of the sweep in which every x latch is 0: there a gold value with its x rail at
/// 0 is compared with its partner.
const XFREE_WORDS: usize = 2;
/// The guarded search: per guard, the nodes that agree with a node it guards wherever it is 0.
/// The guards that get a pass of the guarded search per round, the most used first.
const GUARD_PASSES: usize = 256;
/// The lanes a guard must leave at 0 for its pass.
const GUARD_LANES: u32 = 32;
/// The variables of a step solver after which the next item starts a new one.
const GROUP_VARS: u32 = 200_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(super) enum Leaf {
    /// A frame-0 latch (the representative of its class), by index.
    Latch(u32),
    /// A frame-0 input, by index.
    In0(u32),
    /// A frame-1 input, by index.
    In1(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum GNode {
    Zero,
    Leaf(Leaf),
    And(G, G),
}

fn node(g: G) -> usize {
    (g >> 1) as usize
}

fn neg(g: G) -> bool {
    g & 1 == 1
}

fn lit_of(n: usize) -> G {
    u32::try_from(2 * n).unwrap_or(NONE)
}

/// The word `w` of literal `g` from the per-node words `col`.
fn wlit(col: &[u64], g: G) -> u64 {
    col[node(g)] ^ if neg(g) { !0 } else { 0 }
}

/// The `SplitMix64` finaliser (Steele, Lea and Flood, OOPSLA 2014).
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The random word `w` of a leaf: the same leaf has the same words in every round.
fn leaf_word(leaf: Leaf, w: usize) -> u64 {
    let (tag, i) = match leaf {
        Leaf::Latch(i) => (1u64, i),
        Leaf::In0(i) => (2, i),
        Leaf::In1(i) => (3, i),
    };
    mix(mix(tag << 40 ^ u64::from(i)) ^ (w as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// A structurally hashed AIG.
struct Graph {
    nodes: Vec<GNode>,
    strash: HashMap<(G, G), G>,
}

impl Graph {
    fn new() -> Graph {
        Graph {
            nodes: vec![GNode::Zero],
            strash: HashMap::new(),
        }
    }

    fn leaf(&mut self, leaf: Leaf) -> G {
        self.nodes.push(GNode::Leaf(leaf));
        lit_of(self.nodes.len() - 1)
    }

    /// The and of `a` and `b`, simplified and hashed.
    fn and(&mut self, a: G, b: G) -> G {
        if a == G0 || b == G0 || a == b ^ 1 {
            return G0;
        }
        if a == G1 || a == b {
            return b;
        }
        if b == G1 {
            return a;
        }
        let key = (a.min(b), a.max(b));
        if let Some(&g) = self.strash.get(&key) {
            return g;
        }
        self.nodes.push(GNode::And(key.0, key.1));
        let g = lit_of(self.nodes.len() - 1);
        self.strash.insert(key, g);
        g
    }

    fn or(&mut self, a: G, b: G) -> G {
        self.and(a ^ 1, b ^ 1) ^ 1
    }

    /// `s ? t : e`.
    fn mux(&mut self, s: G, t: G, e: G) -> G {
        let p = self.and(s, t);
        let q = self.and(s ^ 1, e);
        self.or(p, q)
    }

    /// `a == b`.
    fn eq(&mut self, a: G, b: G) -> G {
        let p = self.and(a, b ^ 1);
        let q = self.and(a ^ 1, b);
        self.and(p ^ 1, q ^ 1)
    }
}

/// The Tseitin encoding of nodes of a [`Graph`] in one solver, made on demand.
pub(super) struct Tseitin {
    lits: Vec<Option<SLit>>,
    /// The nodes encoded as leaves, in the order they were encoded.
    leaves: Vec<u32>,
}

impl Tseitin {
    pub(super) const fn new() -> Tseitin {
        Tseitin {
            lits: Vec::new(),
            leaves: Vec::new(),
        }
    }

    fn get(&self, g: G) -> Option<SLit> {
        self.lits
            .get(node(g))
            .copied()
            .flatten()
            .map(|s| if neg(g) { !s } else { s })
    }

    /// The solver literal of `g`, adding the clauses of its cone that are not there yet.
    pub(super) fn lit(&mut self, nodes: &[GNode], s: &mut BatSolver, g: G) -> SLit {
        if self.lits.len() < nodes.len() {
            self.lits.resize(nodes.len(), None);
        }
        let mut stack = vec![node(g)];
        while let Some(&n) = stack.last() {
            if self.lits[n].is_some() {
                stack.pop();
                continue;
            }
            let out = match nodes[n] {
                GNode::Zero => {
                    let v = SLit::pos(s.new_var());
                    s.add_clause(&[!v]);
                    Some(v)
                }
                GNode::Leaf(_) => {
                    self.leaves.push(u32::try_from(n).unwrap_or(NONE));
                    Some(SLit::pos(s.new_var()))
                }
                GNode::And(a, b) => match (self.get(a), self.get(b)) {
                    (Some(sa), Some(sb)) => {
                        let v = SLit::pos(s.new_var());
                        s.add_clause(&[!v, sa]);
                        s.add_clause(&[!v, sb]);
                        s.add_clause(&[v, !sa, !sb]);
                        Some(v)
                    }
                    (sa, sb) => {
                        if sa.is_none() {
                            stack.push(node(a));
                        }
                        if sb.is_none() {
                            stack.push(node(b));
                        }
                        None
                    }
                },
            };
            if let Some(v) = out {
                self.lits[n] = Some(v);
                stack.pop();
            }
        }
        match self.get(g) {
            Some(v) => v,
            None => unreachable!("the cone was encoded"),
        }
    }

    /// Forgets the encoding of the cones of `roots` (all of it, when only those cones were
    /// encoded), so a new solver can take it again without a table of the size of `nodes`.
    pub(super) fn forget(&mut self, nodes: &[GNode], roots: &[G]) {
        self.leaves.clear();
        let mut stack: Vec<usize> = roots
            .iter()
            .filter(|&&g| g != NONE)
            .map(|&g| node(g))
            .collect();
        while let Some(k) = stack.pop() {
            if self.lits.get(k).copied().flatten().is_none() {
                continue;
            }
            self.lits[k] = None;
            if let GNode::And(a, b) = nodes[k] {
                stack.push(node(a));
                stack.push(node(b));
            }
        }
    }

    /// The value of `g` in `m`: a constant, or an encoded node; 0 for a node it lacks.
    #[cfg(test)]
    fn value(&self, m: &Model, g: G) -> bool {
        if node(g) == 0 {
            return neg(g);
        }
        self.get(g).is_some_and(|s| m.lit_value(s))
    }
}

/// What the sweep of a round did.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct SweepLog {
    /// Its solver calls.
    pub calls: u64,
    /// The nodes it merged.
    pub merges: u64,
    /// The calls that found a difference.
    pub cex: u64,
    /// The conflicts of its calls.
    pub conflicts: u64,
    /// The merges of a node into a mux of its guard (an equality where the guard is 0).
    pub guarded: u64,
    /// The calls that proved the pair equal.
    pub unsat: u64,
    /// The calls that ran out of conflicts.
    pub exhausted: u64,
    /// The conflicts of the calls that proved the pair equal.
    pub conflicts_unsat: u64,
    /// The conflicts of the calls that found a difference.
    pub conflicts_sat: u64,
    /// The conflicts of the calls that ran out of conflicts.
    pub conflicts_exhausted: u64,
    /// The most variables the sweep solver held at the start of a call.
    pub max_vars: u64,
    /// The pairs of the calls that [`SweepCache`] had answered `Unsat`, in an earlier round or
    /// earlier in this sweep (a node made again over merged fanins): taken without a call in
    /// mode `On`.
    pub kept_unsat: u64,
    /// The pairs it had answered with a difference.
    pub kept_sat: u64,
}

/// The ids of structures [`SweepCache`] holds. A table entry takes 24 bytes and the table has
/// twice as many buckets as entries at most, so it is 100 MiB full and 150 MiB while it grows.
const CANON_CAP: usize = 1 << 21;
/// The answers [`SweepCache`] keeps. An answer takes about 40 bytes (60 MiB, 90 MiB while the
/// table grows).
const ANSWER_CAP: usize = 1 << 20;
/// The leaf values of the refutations [`SweepCache`] keeps, in words of 8 bytes (32 MiB).
const CEX_CAP: usize = 1 << 22;
/// The nodes the cones of one refutation may have for its leaves to be walked. A difference
/// over larger cones is kept without leaves: it still stands for the call, but gives no
/// counterexample.
const CONE_WALK_CAP: usize = 1 << 16;

/// The newest refutations the cache remembers for the next sweep to simulate before its first
/// call, so that its classes start where the last round left them (64 of them per pass of the
/// sweep's own refinement).
const POOL_START: usize = 4096;

/// How a loop uses its [`SweepCache`]. The tests set the other modes; a run is always `On`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "the tests compare the modes; a run is always On")
)]
pub(super) enum CacheMode {
    /// A call whose pair was answered in an earlier round takes that answer.
    On,
    /// Every call is made; one that finds its pair in the cache checks that the answer is the
    /// one kept (a panic otherwise). For tests.
    Verify,
    /// No cache.
    Off,
}

/// What a sweep call answered, for a pair of structures.
enum Kept {
    Unsat,
    /// The leaves of the cones that differ, packed by [`pack_leaf`], with their values (none
    /// when the cones were too large to walk).
    Sat(Arc<[u64]>),
}

/// The answers of the sweep calls of the rounds of a loop, by the structure of what they
/// compare.
///
/// A sweep call asks whether two nodes of the swept model (and, for a guarded merge, a guard)
/// are equal. The solver holds the cones of the calls and nothing else (no hypothesis and no
/// frame-0 assumption: the merges are equalities of the logic alone), and every clause it
/// holds is a definition of a node or follows from definitions. So the answer is a function
/// of the cones: two calls whose nodes have the same structure down to the leaves give the same
/// answer, whatever else the rounds differ in (latch classes, substitutions, the live
/// hypotheses). A leaf is a free variable, named by its kind and index. Structure is
/// canonical here, without a hash: a table gives every leaf and every pair of canonical
/// literals (ordered) an id, in the order they are first asked, so equal ids mean equal
/// structure. Only the nodes in the cones of the calls get an id (a node no call asks about
/// costs nothing). When the table is full a node has no id and its calls are made: from then
/// on the cache only serves the structures it already knows, which ends its use in a loop
/// whose cones change faster than the cap (a larger cap, or dropping the ids of structures
/// no round has asked about lately, would change it).
///
/// The bound of the memory: the table of ids [`CANON_CAP`], the answers [`ANSWER_CAP`], the
/// words of the refutations [`CEX_CAP`] and the pool of [`POOL_START`] references, so about
/// 0.35 GiB at most with a table growing, besides a `u32` per node of the sweep's graph.
///
/// `Unsat` and a difference are facts of the logic, so they are kept for the loop. A call that
/// runs out of conflicts is not kept. A kept `Unsat` is the answer of the call, or a stronger
/// one when the call would have run out.
pub(super) struct SweepCache {
    ids: HashMap<(u64, u64), u32>,
    answers: HashMap<(u32, u32, u32), Kept>,
    cex_words: usize,
    /// The newest [`POOL_START`] refutations, oldest first: the counterexamples a sweep starts
    /// from.
    pool: VecDeque<Arc<[u64]>>,
    pub(super) mode: CacheMode,
}

impl SweepCache {
    pub(super) fn new() -> SweepCache {
        let mut ids = HashMap::new();
        ids.insert((0, 0), 0);
        SweepCache {
            ids,
            answers: HashMap::new(),
            cex_words: 0,
            pool: VecDeque::new(),
            mode: default_mode(),
        }
    }

    /// The id of a structure, made when new; `NONE` when the table is full.
    fn intern(&mut self, key: (u64, u64)) -> u32 {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        if self.ids.len() >= CANON_CAP {
            return NONE;
        }
        let id = u32::try_from(self.ids.len()).unwrap_or(NONE);
        self.ids.insert(key, id);
        id
    }
}

#[cfg(not(test))]
fn default_mode() -> CacheMode {
    CacheMode::On
}

#[cfg(test)]
thread_local! {
    static TEST_MODE: std::cell::Cell<CacheMode> = const { std::cell::Cell::new(CacheMode::On) };
    /// The kept answers that a call of the solver confirmed in this thread.
    static VERIFIED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The kept answers confirmed by a call so far in this thread.
#[cfg(test)]
pub(super) fn verified() -> u64 {
    VERIFIED.with(std::cell::Cell::get)
}

/// Sets the mode that the loops of this thread take.
#[cfg(test)]
pub(super) fn set_test_mode(mode: CacheMode) {
    TEST_MODE.with(|m| m.set(mode));
}

#[cfg(test)]
fn default_mode() -> CacheMode {
    TEST_MODE.with(std::cell::Cell::get)
}

/// A leaf and its value in one word: kind in bits 33 and up, index below, value in bit 0.
fn pack_leaf(leaf: Leaf, v: bool) -> u64 {
    let (kind, i) = match leaf {
        Leaf::Latch(i) => (0u64, i),
        Leaf::In0(i) => (1, i),
        Leaf::In1(i) => (2, i),
    };
    kind << 33 | u64::from(i) << 1 | u64::from(v)
}

fn unpack_leaf(w: u64) -> (Leaf, bool) {
    let i = u32::try_from((w >> 1) & 0xFFFF_FFFF).unwrap_or(0);
    let leaf = match w >> 33 {
        0 => Leaf::Latch(i),
        1 => Leaf::In0(i),
        _ => Leaf::In1(i),
    };
    (leaf, w & 1 == 1)
}

/// The answer of a sweep call and, for a difference, the leaves of its cones with their values.
type Solved = (Option<bool>, Option<Arc<[u64]>>);

/// The sweep of one model `r` into a swept copy `out`.
struct Sweep<'r> {
    r: &'r Graph,
    out: Graph,
    /// Per node of `r`, its literal in `out` (`NONE` until made).
    map: Vec<G>,
    /// The random words per node of `r`, one column per word.
    words: Vec<Vec<u64>>,
    /// Per node of `r`, its class (`NONE`: alone).
    class_of: Vec<u32>,
    /// The classes, members in increasing order.
    classes: Vec<Vec<u32>>,
    /// The classes of two nodes or more that still hold a node not made (ids into `classes`,
    /// in the order they were made). A class with all its nodes made is never read again.
    live: Vec<u32>,
    /// The node being made: the nodes below it are made.
    cur: usize,
    /// The leaves of `out` with the leaf of `r` they were made from, by increasing node of `out`.
    leaf_r: Vec<(u32, u32)>,
    /// The counterexamples not simulated yet: per leaf of `r` a call has seen, one bit per
    /// counterexample that saw it and the value it had there. A leaf a counterexample did not
    /// see takes the random bit of [`leaf_word`].
    cex: HashMap<u32, (u64, u64)>,
    npending: u32,
    batches: usize,
    /// The words of the counterexamples of the nodes simulated by [`Sweep::refine`], valid
    /// where `stamp` is `epoch`.
    sim: Vec<u64>,
    stamp: Vec<u32>,
    epoch: u32,
    stack: Vec<u32>,
    /// The nodes visited by the handling of counterexamples.
    #[cfg(test)]
    work: u64,
    /// Whether to use the reference handling of counterexamples, which scans every node.
    #[cfg(test)]
    reference: bool,
    /// The times the solver was made again.
    #[cfg(test)]
    recycles: u64,
    #[cfg(test)]
    pending_ref: Vec<u64>,
    solver: BatSolver,
    enc: Tseitin,
    since_recycle: u64,
    conflicts: u64,
    log: SweepLog,
    /// Per node of `r`, the guard of its guarded merges (a literal of `r`, `NONE`: none).
    guard: Vec<G>,
    /// Per node of `r`, whether its guard is its own x rail (a gold value of the design).
    own_rail: Vec<bool>,
    /// The conflict limit of an item call, which a pair under an own x rail gets.
    item_conflicts: u64,
    /// The pairs of the guarded search ([`Sweep::guarded_pairs`]), by their later node,
    /// descending, so the next one is last.
    pairs: Vec<Pair>,
    /// The round, the mode and the start time of the sweep, for its progress rows.
    at: SweepAt,
    /// The answers of the earlier rounds of the loop.
    cache: &'r RefCell<SweepCache>,
    /// Per node of `out`, its structure id in the cache (`UNSET`: not made, `NONE`: none).
    canon: Vec<u32>,
    /// The node of `r` of each leaf that one node has, for the leaves of a kept refutation.
    leaf_node: HashMap<Leaf, u32>,
    /// The leaves that two nodes of `r` have: two variables of one name, so no id.
    leaf_twice: HashSet<Leaf>,
    /// Stamps for the walk of a cone ([`Sweep::cone_leaves`]).
    walk: Vec<u32>,
    walk_epoch: u32,
    /// Whether the sweep logs its calls ([`Sweep::enable_log`]); the fields below are empty
    /// when it does not.
    logging: bool,
    /// Per node of `r`, whether it was merged into another node.
    merged: Vec<bool>,
    /// Per node of `r`, the sides of the latches in its cone (bit 0 gold, bit 1 impl).
    mask: Vec<u8>,
    /// The scopes of the register names, and per latch leaf of `r` the common scope of its
    /// gold members and of its impl members ([`class_leaf_scopes`]).
    scopes: Option<Arc<ScopeTable>>,
    leaf_scope: Vec<[u32; 2]>,
    /// Scratch of the region column, reused by every call: the latch leaves of the cones, and
    /// per side the leaf count per scope with the list of the scopes it touched (reset by that
    /// list, so a call costs in proportion to its cones).
    leaf_buf: Vec<u32>,
    scope_count: [Vec<u32>; 2],
    scope_touched: [Vec<u32>; 2],
    /// The nodes of the call that is made.
    ctx: CallCtx,
    /// The pairs whose call ran out of conflicts.
    open: Vec<ExhaustedPair>,
}

/// How a call ended, for its log row.
#[derive(Clone, Copy)]
struct CallEnd {
    /// 0 unsat, 1 sat, 2 exhausted.
    outcome: usize,
    spent: u64,
    vars: u32,
    since: u64,
    /// The conflict limit of the call.
    limit: u64,
}

/// The side mask of each latch leaf of a round's model by its index (bit 0: a gold latch, bit
/// 1: an impl latch). `sides` is the side of each latch of the AIG (1 gold, 2 impl) and
/// `root_of` the class root of latch `k` (the leaf index plus 1, 0 for the constant): a leaf
/// stands for its whole class, so it has the sides of all its members.
fn class_leaf_sides(sides: &[u8], mut root_of: impl FnMut(u32) -> u32) -> Vec<u8> {
    let mut out = vec![0u8; sides.len()];
    for (k, &s) in sides.iter().enumerate() {
        let root = root_of(u32::try_from(k).unwrap_or(u32::MAX));
        if root != 0
            && let Some(m) = out.get_mut(root as usize - 1)
        {
            *m |= s & 3;
        }
    }
    out
}

/// The common scope of the gold latches and of the impl latches of each latch leaf of a round's
/// model by its index, like [`class_leaf_sides`] ([`NO_SCOPE`] for a side without a member).
fn class_leaf_scopes(
    sides: &[u8],
    table: &ScopeTable,
    mut root_of: impl FnMut(u32) -> u32,
) -> Vec<[u32; 2]> {
    let mut out = vec![[NO_SCOPE; 2]; sides.len()];
    for (k, &s) in sides.iter().enumerate() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        let root = root_of(k);
        let side = match s & 3 {
            1 => 0,
            2 => 1,
            _ => continue,
        };
        if root != 0
            && let Some(m) = out.get_mut(root as usize - 1)
        {
            m[side] = table.common(m[side], table.latch(k));
        }
    }
    out
}

/// The nodes a sweep call is for, for its log row.
#[derive(Clone, Copy, Default)]
struct CallCtx {
    node: u32,
    head: u32,
    /// 0 for a class call, 1 for a guarded one.
    kind: u8,
}

/// Where a sweep runs, for its progress rows.
#[derive(Clone, Copy, Default)]
struct SweepAt {
    round: u32,
    reset: bool,
    start: std::time::Duration,
}

/// A pair of the guarded search: `later` and `earlier` (nodes of `r`) agree, complemented
/// when `inv`, wherever the guard `e` (a literal of `r`) is 0.
#[derive(Clone, Copy)]
struct Pair {
    later: u32,
    earlier: u32,
    inv: bool,
    e: G,
    /// Whether `e` is the x rail of the gold node itself, not one taken from its fanout.
    own: bool,
}

impl<'r> Sweep<'r> {
    /// The sweep of `r`. `force` holds, per node, the value of an x latch leaf in the words
    /// below [`XFREE_WORDS`] (the literal of the x rail 0 there); `guard` the guard of each
    /// node ([`guards`]) and `own_rail` whether it is the node's own x rail.
    fn new(
        r: &'r Graph,
        conflicts: u64,
        item_conflicts: u64,
        force: &[Option<bool>],
        guard: Vec<G>,
        own_rail: Vec<bool>,
        cache: &'r RefCell<SweepCache>,
    ) -> Sweep<'r> {
        let n = r.nodes.len();
        let mut words = vec![vec![0u64; n]; RANDOM_WORDS];
        for (w, col) in words.iter_mut().enumerate() {
            for k in 0..n {
                let v = match r.nodes[k] {
                    GNode::Zero => 0,
                    GNode::Leaf(leaf) => match force.get(k).copied().flatten() {
                        Some(v) if w < XFREE_WORDS => {
                            if v {
                                !0
                            } else {
                                0
                            }
                        }
                        _ => leaf_word(leaf, w),
                    },
                    GNode::And(a, b) => wlit(col, a) & wlit(col, b),
                };
                col[k] = v;
            }
        }
        let mut s = Sweep {
            r,
            out: Graph::new(),
            map: vec![NONE; n],
            words,
            class_of: vec![NONE; n],
            classes: Vec::new(),
            live: Vec::new(),
            cur: 0,
            leaf_r: Vec::new(),
            cex: HashMap::new(),
            npending: 0,
            batches: 0,
            sim: vec![0; n],
            stamp: vec![0; n],
            epoch: 0,
            stack: Vec::new(),
            #[cfg(test)]
            work: 0,
            #[cfg(test)]
            reference: false,
            #[cfg(test)]
            recycles: 0,
            #[cfg(test)]
            pending_ref: Vec::new(),
            solver: BatSolver::new(),
            enc: Tseitin::new(),
            since_recycle: 0,
            conflicts,
            log: SweepLog::default(),
            guard,
            own_rail,
            item_conflicts,
            pairs: Vec::new(),
            at: SweepAt::default(),
            cache,
            canon: vec![0],
            leaf_node: HashMap::new(),
            leaf_twice: HashSet::new(),
            walk: Vec::new(),
            walk_epoch: 0,
            logging: false,
            merged: Vec::new(),
            mask: Vec::new(),
            scopes: None,
            leaf_scope: Vec::new(),
            leaf_buf: Vec::new(),
            scope_count: [Vec::new(), Vec::new()],
            scope_touched: [Vec::new(), Vec::new()],
            ctx: CallCtx::default(),
            open: Vec::new(),
        };
        s.pairs = s.guarded_pairs();
        s.index_leaves();
        s.map[0] = G0;
        // Classes by the words, complemented so that bit 0 of word 0 is 0.
        let mut by_key: HashMap<Vec<u64>, u32> = HashMap::new();
        for k in 0..n {
            let flip = if s.phase(k) { !0u64 } else { 0 };
            let key: Vec<u64> = s.words.iter().map(|col| col[k] ^ flip).collect();
            let next = u32::try_from(s.classes.len()).unwrap_or(NONE);
            let c = *by_key.entry(key).or_insert(next);
            if c == next {
                s.classes.push(Vec::new());
            }
            s.classes[c as usize].push(u32::try_from(k).unwrap_or(NONE));
        }
        // The classes of one node are never read.
        s.classes.retain(|c| c.len() > 1);
        s.settle_classes();
        s.live = (0..u32::try_from(s.classes.len()).unwrap_or(NONE)).collect();
        s
    }

    fn phase(&self, k: usize) -> bool {
        self.words[0][k] & 1 == 1
    }

    /// Marks the members of classes of one node as alone.
    fn settle_classes(&mut self) {
        for (c, ms) in self.classes.iter().enumerate() {
            let c = if ms.len() > 1 {
                u32::try_from(c).unwrap_or(NONE)
            } else {
                NONE
            };
            for &m in ms {
                self.class_of[m as usize] = c;
            }
        }
    }

    /// The words of node `k0` under the pending counterexamples (bit `j` for counterexample
    /// `j`), simulating the cone not simulated yet in this pass. Iterative, each node once.
    fn value(&mut self, k0: usize) -> u64 {
        let r = self.r;
        self.stack.push(u32::try_from(k0).unwrap_or(NONE));
        while let Some(&t) = self.stack.last() {
            let k = t as usize;
            if self.stamp[k] == self.epoch {
                self.stack.pop();
                continue;
            }
            let v = match r.nodes[k] {
                GNode::Zero => 0,
                GNode::Leaf(leaf) => {
                    let (seen, val) = self.cex.get(&t).copied().unwrap_or((0, 0));
                    (val & seen) | (leaf_word(leaf, RANDOM_WORDS + self.batches) & !seen)
                }
                GNode::And(a, b) => {
                    let (na, nb) = (node(a), node(b));
                    let (da, db) = (self.stamp[na] == self.epoch, self.stamp[nb] == self.epoch);
                    if !da {
                        self.stack.push(u32::try_from(na).unwrap_or(NONE));
                    }
                    if !db {
                        self.stack.push(u32::try_from(nb).unwrap_or(NONE));
                    }
                    if !(da && db) {
                        continue;
                    }
                    wlit(&self.sim, a) & wlit(&self.sim, b)
                }
            };
            #[cfg(test)]
            {
                self.work += 1;
            }
            self.sim[k] = v;
            self.stamp[k] = self.epoch;
            self.stack.pop();
        }
        self.sim[k0]
    }

    /// Simulates the pending counterexamples and splits the classes by them. Only a class
    /// that still holds a node not made is split, and only the cones of its members are
    /// simulated, so the work is that of those classes, not of the model.
    fn refine(&mut self) {
        #[cfg(test)]
        if self.reference {
            return self.refine_ref();
        }
        if self.npending == 0 {
            return;
        }
        let mask = if self.npending >= 64 {
            !0u64
        } else {
            (1u64 << self.npending) - 1
        };
        self.epoch += 1;
        let live = std::mem::take(&mut self.live);
        let mut next = Vec::with_capacity(live.len());
        for c in live {
            let ms = std::mem::take(&mut self.classes[c as usize]);
            if ms.last().is_none_or(|&l| (l as usize) < self.cur) {
                continue;
            }
            // The parts in the order of their first member.
            let mut index: HashMap<u64, usize> = HashMap::new();
            let mut parts: Vec<Vec<u32>> = Vec::new();
            for m in ms {
                let flip = if self.phase(m as usize) { !0u64 } else { 0 };
                let v = (self.value(m as usize) ^ flip) & mask;
                let p = *index.entry(v).or_insert_with(|| {
                    parts.push(Vec::new());
                    parts.len() - 1
                });
                parts[p].push(m);
            }
            let mut reuse = Some(c);
            for part in parts {
                if part.len() < 2 {
                    for &m in &part {
                        self.class_of[m as usize] = NONE;
                    }
                    continue;
                }
                let id = reuse.take().unwrap_or_else(|| {
                    self.classes.push(Vec::new());
                    u32::try_from(self.classes.len() - 1).unwrap_or(NONE)
                });
                for &m in &part {
                    self.class_of[m as usize] = id;
                }
                if part.last().is_some_and(|&l| (l as usize) >= self.cur) {
                    next.push(id);
                    self.classes[id as usize] = part;
                } else {
                    // Made already, never read again.
                    for &m in &part {
                        self.class_of[m as usize] = NONE;
                    }
                }
            }
        }
        self.live = next;
        self.cex.clear();
        self.npending = 0;
        self.batches += 1;
    }

    /// Adds the leaf values of `m` (a model of the sweep solver) as a counterexample. A leaf
    /// the solver does not hold takes a random value ([`Sweep::value`]); only the leaves the
    /// solver holds are visited here.
    fn add_cex(&mut self, m: &Model) {
        #[cfg(test)]
        if self.reference {
            return self.add_cex_ref(m);
        }
        let bit = 1u64 << self.npending;
        for &on in &self.enc.leaves {
            let Ok(p) = self.leaf_r.binary_search_by_key(&on, |x| x.0) else {
                continue;
            };
            let Some(s) = self.enc.lits[on as usize] else {
                continue;
            };
            let e = self.cex.entry(self.leaf_r[p].1).or_insert((0, 0));
            e.0 |= bit;
            if m.lit_value(s) {
                e.1 |= bit;
            }
            #[cfg(test)]
            {
                self.work += 1;
            }
        }
        self.npending += 1;
        if self.npending == 64 {
            self.refine();
        }
    }

    /// The reference of [`Sweep::refine`]: simulates the whole model and rebuilds every class.
    #[cfg(test)]
    fn refine_ref(&mut self) {
        if self.npending == 0 {
            return;
        }
        let n = self.r.nodes.len();
        let mut col = std::mem::take(&mut self.pending_ref);
        for k in 0..n {
            if let GNode::And(a, b) = self.r.nodes[k] {
                let v = wlit(&col, a) & wlit(&col, b);
                col[k] = v;
                self.work += 1;
            }
        }
        let mask = if self.npending >= 64 {
            !0u64
        } else {
            (1u64 << self.npending) - 1
        };
        let old = std::mem::take(&mut self.classes);
        for ms in old {
            if ms.len() < 2 {
                continue;
            }
            let mut index: HashMap<u64, usize> = HashMap::new();
            let mut parts: Vec<Vec<u32>> = Vec::new();
            for m in ms {
                let flip = if self.phase(m as usize) { !0u64 } else { 0 };
                let v = (col[m as usize] ^ flip) & mask;
                let p = *index.entry(v).or_insert_with(|| {
                    parts.push(Vec::new());
                    parts.len() - 1
                });
                parts[p].push(m);
            }
            self.classes.extend(parts);
        }
        self.class_of.fill(NONE);
        self.settle_classes();
        self.live = (0..u32::try_from(self.classes.len()).unwrap_or(NONE))
            .filter(|&c| self.classes[c as usize].len() > 1)
            .collect();
        self.pending_ref = vec![0; n];
        self.npending = 0;
        self.batches += 1;
    }

    /// The reference of [`Sweep::add_cex`]: scans every node for a leaf.
    #[cfg(test)]
    fn add_cex_ref(&mut self, m: &Model) {
        let bit = 1u64 << self.npending;
        for k in 0..self.r.nodes.len() {
            self.work += 1;
            let GNode::Leaf(leaf) = self.r.nodes[k] else {
                continue;
            };
            let g = self.map[k];
            let v = if g != NONE && self.enc.get(g).is_some() {
                self.enc.value(m, g)
            } else {
                leaf_word(leaf, RANDOM_WORDS + self.batches) & bit != 0
            };
            if v {
                self.pending_ref[k] |= bit;
            }
        }
        self.npending += 1;
        if self.npending == 64 {
            self.refine();
        }
    }

    /// The leaves of `r`: the node of each leaf that one node has, and the leaves that two have.
    fn index_leaves(&mut self) {
        if self.cache.borrow().mode == CacheMode::Off {
            return;
        }
        for (k, nd) in self.r.nodes.iter().enumerate() {
            if let GNode::Leaf(l) = nd
                && self
                    .leaf_node
                    .insert(*l, u32::try_from(k).unwrap_or(NONE))
                    .is_some()
            {
                self.leaf_twice.insert(*l);
            }
        }
        for l in &self.leaf_twice {
            self.leaf_node.remove(l);
        }
    }

    /// The structure id of `g` as a literal (`NONE`: none), made for the cone of `g` only.
    fn canon_lit(&mut self, g: G) -> u32 {
        if self.canon.len() < self.out.nodes.len() {
            self.canon.resize(self.out.nodes.len(), UNSET);
        }
        let mut cache = self.cache.borrow_mut();
        let mut stack = vec![node(g)];
        while let Some(&k) = stack.last() {
            if self.canon[k] != UNSET {
                stack.pop();
                continue;
            }
            let id = match self.out.nodes[k] {
                GNode::Zero => 0,
                GNode::Leaf(l) if self.leaf_twice.contains(&l) => NONE,
                GNode::Leaf(l) => cache.intern((1, pack_leaf(l, false))),
                GNode::And(a, b) => {
                    let (ca, cb) = (self.canon[node(a)], self.canon[node(b)]);
                    if ca == UNSET || cb == UNSET {
                        if ca == UNSET {
                            stack.push(node(a));
                        }
                        if cb == UNSET {
                            stack.push(node(b));
                        }
                        continue;
                    }
                    if ca == NONE || cb == NONE {
                        NONE
                    } else {
                        let (la, lb) = (ca << 1 | u32::from(neg(a)), cb << 1 | u32::from(neg(b)));
                        let (lo, hi) = (la.min(lb), la.max(lb));
                        cache.intern((2, u64::from(lo) << 32 | u64::from(hi)))
                    }
                }
            };
            self.canon[k] = id;
            stack.pop();
        }
        match self.canon[node(g)] {
            NONE => NONE,
            id => id << 1 | u32::from(neg(g)),
        }
    }

    /// The leaves of the cones of `roots` in `out` with their value in `m`, each node once;
    /// none when the cones have more than [`CONE_WALK_CAP`] nodes (the walk costs at most
    /// that, next to the encoding of the same cones that the call made).
    fn cone_leaves(&mut self, m: &Model, roots: &[G]) -> Option<Arc<[u64]>> {
        self.walk_epoch = self.walk_epoch.wrapping_add(1);
        if self.walk.len() < self.out.nodes.len() {
            self.walk.resize(self.out.nodes.len(), 0);
        }
        let mut stack: Vec<usize> = roots
            .iter()
            .filter(|&&g| g != NONE)
            .map(|&g| node(g))
            .collect();
        let mut words = Vec::new();
        let mut walked = 0usize;
        while let Some(k) = stack.pop() {
            if self.walk[k] == self.walk_epoch {
                continue;
            }
            self.walk[k] = self.walk_epoch;
            walked += 1;
            if walked > CONE_WALK_CAP {
                return None;
            }
            match self.out.nodes[k] {
                GNode::Zero => {}
                GNode::Leaf(l) => {
                    if let Some(sl) = self.enc.lits.get(k).copied().flatten() {
                        words.push(pack_leaf(l, m.lit_value(sl)));
                    }
                }
                GNode::And(a, b) => {
                    stack.push(node(a));
                    stack.push(node(b));
                }
            }
        }
        words.sort_unstable();
        Some(words.into())
    }

    /// Simulates the newest kept refutations of earlier rounds, so that the classes start
    /// split by them. Classes only choose which pairs a call is made for: every merge is
    /// still proved.
    fn start_from_pool(&mut self) {
        if self.cache.borrow().mode == CacheMode::Off {
            return;
        }
        let pool: Vec<Arc<[u64]>> = self.cache.borrow().pool.iter().cloned().collect();
        for w in &pool {
            self.add_kept_cex(w);
        }
    }

    /// Adds a kept refutation as a counterexample: the leaves it names that `r` has.
    fn add_kept_cex(&mut self, words: &[u64]) {
        if words.is_empty() {
            return;
        }
        let bit = 1u64 << self.npending;
        for &w in words {
            let (leaf, v) = unpack_leaf(w);
            let Some(&k) = self.leaf_node.get(&leaf) else {
                continue;
            };
            let e = self.cex.entry(k).or_insert((0, 0));
            e.0 |= bit;
            if v {
                e.1 |= bit;
            }
        }
        self.npending += 1;
        if self.npending == 64 {
            self.refine();
        }
    }

    /// Whether `x == y` in `out`: `Some(true)` equal, `Some(false)` a difference (kept as a
    /// counterexample), `None` out of conflicts.
    /// With a guard `e` (not `NONE`) the call is under `e == 0`: `Some(true)` is `e | x == y`.
    /// A pair whose structure an earlier round answered takes that answer ([`SweepCache`]).
    fn prove(
        &mut self,
        run: &Run,
        x: G,
        y: G,
        e: G,
        conflicts: u64,
    ) -> Result<Option<bool>, SearchStop> {
        let mode = self.cache.borrow().mode;
        let mut key = None;
        // What the cache holds for the pair: nothing, `Unsat`, or a difference.
        let mut known: Option<Option<Arc<[u64]>>> = None;
        if mode != CacheMode::Off {
            let (cx, cy) = (self.canon_lit(x), self.canon_lit(y));
            let ce = if e == NONE {
                NONE - 1
            } else {
                self.canon_lit(e)
            };
            if cx != NONE && cy != NONE && ce != NONE {
                let k = (cx, cy, ce);
                known = self.cache.borrow().answers.get(&k).map(|a| match a {
                    Kept::Unsat => None,
                    Kept::Sat(w) => Some(Arc::clone(w)),
                });
                key = Some(k);
            }
        }
        match &known {
            Some(None) => self.log.kept_unsat += 1,
            Some(Some(_)) => self.log.kept_sat += 1,
            None => {}
        }
        if mode == CacheMode::On {
            match &known {
                Some(None) => return Ok(Some(true)),
                Some(Some(w)) => {
                    self.add_kept_cex(w);
                    return Ok(Some(false));
                }
                None => {}
            }
        }
        let (verdict, cex) = self.solve_pair(run, x, y, e, conflicts, key.is_some())?;
        let Some(k) = key else {
            return Ok(verdict);
        };
        let mut cache = self.cache.borrow_mut();
        match (verdict, known) {
            (Some(true), Some(Some(_))) | (Some(false), Some(None)) => {
                panic!("the sweep cache answered {k:?} otherwise than the solver")
            }
            (Some(true), None) => {
                if cache.answers.len() < ANSWER_CAP {
                    cache.answers.insert(k, Kept::Unsat);
                }
            }
            (Some(false), None) => {
                let w = cex.unwrap_or_else(|| Arc::from([]));
                if cache.answers.len() < ANSWER_CAP && cache.cex_words + w.len() <= CEX_CAP {
                    cache.cex_words += w.len();
                    if !w.is_empty() {
                        if cache.pool.len() == POOL_START {
                            cache.pool.pop_front();
                        }
                        cache.pool.push_back(Arc::clone(&w));
                    }
                    cache.answers.insert(k, Kept::Sat(w));
                }
            }
            // The answer is the kept one (checked in mode `Verify`), or the call ran out.
            (Some(_), Some(_)) => {
                #[cfg(test)]
                VERIFIED.with(|v| v.set(v.get() + 1));
            }
            (None, _) => {}
        }
        Ok(verdict)
    }

    /// The call of [`Sweep::prove`]: with the leaves of the difference when `want_cex`.
    fn solve_pair(
        &mut self,
        run: &Run,
        x: G,
        y: G,
        e: G,
        conflicts: u64,
        want_cex: bool,
    ) -> Result<Solved, SearchStop> {
        if self.solver.num_vars() > RECYCLE_VARS && self.since_recycle >= RECYCLE_CALLS {
            self.solver = BatSolver::new();
            self.enc = Tseitin::new();
            self.since_recycle = 0;
            #[cfg(test)]
            {
                self.recycles += 1;
            }
        }
        let since = self.since_recycle;
        self.since_recycle += 1;
        let sx = self.enc.lit(&self.out.nodes, &mut self.solver, x);
        let sy = self.enc.lit(&self.out.nodes, &mut self.solver, y);
        let se = (e != NONE).then(|| self.enc.lit(&self.out.nodes, &mut self.solver, e));
        let d = SLit::pos(self.solver.new_var());
        self.solver.add_clause(&[!d, sx, sy]);
        self.solver.add_clause(&[!d, !sx, !sy]);
        let mut assume = vec![d];
        assume.extend(se.map(|v| !v));
        let vars = self.solver.num_vars();
        self.log.max_vars = self.log.max_vars.max(u64::from(vars));
        let check = StepCheck::Each {
            conflicts,
            lanes: false,
        };
        let c0 = self.solver.stats().conflicts;
        let r = run.solve_within(&mut self.solver, &assume, check)?;
        // A call that a stop cut is no call: `calls` is `unsat + sat + exhausted`.
        self.log.calls += 1;
        let spent = self.solver.stats().conflicts - c0;
        self.log.conflicts += spent;
        let outcome = match r {
            SatResult::Unsat(_) => {
                self.log.unsat += 1;
                self.log.conflicts_unsat += spent;
                0
            }
            SatResult::Sat(_) => {
                self.log.cex += 1;
                self.log.conflicts_sat += spent;
                1
            }
            SatResult::Exhausted => {
                self.log.exhausted += 1;
                self.log.conflicts_exhausted += spent;
                2
            }
        };
        if self.logging {
            self.log_call(
                run,
                [x, y, e],
                CallEnd {
                    outcome,
                    spent,
                    vars,
                    since,
                    limit: conflicts,
                },
            );
        }
        if self.log.calls.is_multiple_of(SWEEP_ROW_CALLS) {
            self.row(run, "sweep_calls");
        }
        // The difference literal is used once.
        self.solver.add_clause(&[!d]);
        Ok(match r {
            SatResult::Unsat(_) => (Some(true), None),
            SatResult::Sat(m) => {
                let cex = if want_cex {
                    self.cone_leaves(&m, &[x, y, e])
                } else {
                    None
                };
                self.add_cex(&m);
                (Some(false), cex)
            }
            SatResult::Exhausted => (None, None),
        })
    }

    /// Starts the log of the calls of this sweep when the run has a sink for it. `leaf_sides`
    /// is the side mask per latch leaf of `r` by its index ([`class_leaf_sides`]).
    fn enable_log(
        &mut self,
        run: &Run,
        leaf_sides: &[u8],
        scopes: Option<(Arc<ScopeTable>, Vec<[u32; 2]>)>,
    ) {
        if !run.sweep_logging() {
            return;
        }
        self.logging = true;
        if let Some((table, leaf)) = scopes {
            self.scope_count = [vec![0; table.len()], vec![0; table.len()]];
            self.scopes = Some(table);
            self.leaf_scope = leaf;
        }
        self.merged = vec![false; self.r.nodes.len()];
        let mut mask = vec![0u8; self.r.nodes.len()];
        for (k, nd) in self.r.nodes.iter().enumerate() {
            mask[k] = match *nd {
                GNode::Leaf(Leaf::Latch(i)) => leaf_sides.get(i as usize).copied().unwrap_or(0) & 3,
                GNode::Zero | GNode::Leaf(_) => 0,
                GNode::And(a, b) => mask[node(a)] | mask[node(b)],
            };
        }
        self.mask = mask;
    }

    /// The AND nodes of the cone of `g` in `out`, at most [`CONE_CAP`]; with `leaves` it pushes
    /// the latch leaves it reads, in the same bounded walk.
    fn cone_ands(&mut self, g: G, mut leaves: Option<&mut Vec<u32>>) -> u32 {
        self.walk_epoch = self.walk_epoch.wrapping_add(1);
        if self.walk.len() < self.out.nodes.len() {
            self.walk.resize(self.out.nodes.len(), 0);
        }
        let mut stack = vec![node(g)];
        let mut ands = 0u32;
        while let Some(k) = stack.pop() {
            if self.walk[k] == self.walk_epoch {
                continue;
            }
            self.walk[k] = self.walk_epoch;
            if let GNode::And(a, b) = self.out.nodes[k] {
                ands += 1;
                if ands >= CONE_CAP {
                    return CONE_CAP;
                }
                stack.push(node(a));
                stack.push(node(b));
            } else if let (GNode::Leaf(Leaf::Latch(i)), Some(leaves)) =
                (self.out.nodes[k], leaves.as_deref_mut())
            {
                leaves.push(i);
            }
        }
        ands
    }

    /// The `region` column of a call from the latch leaves of its cones: each leaf once, by the
    /// scope of its gold and of its impl members cut to [`REGION_DEPTH`]. Memory is the scratch
    /// (sized by the scopes once); work is the leaves of the cones.
    fn region_label(&mut self, leaves: &mut Vec<u32>) -> String {
        let Some(t) = self.scopes.clone() else {
            return "-".to_owned();
        };
        leaves.sort_unstable();
        leaves.dedup();
        for &i in leaves.iter() {
            let Some(s) = self.leaf_scope.get(i as usize) else {
                continue;
            };
            for (side, &sc) in s.iter().enumerate() {
                if sc == NO_SCOPE {
                    continue;
                }
                let d = t.at_depth(sc, REGION_DEPTH);
                let c = &mut self.scope_count[side][d as usize];
                if *c == 0 {
                    self.scope_touched[side].push(d);
                }
                *c += 1;
            }
        }
        let mut counts: [Vec<(u32, u32)>; 2] = [Vec::new(), Vec::new()];
        for (side, out) in counts.iter_mut().enumerate() {
            for d in self.scope_touched[side].drain(..) {
                out.push((d, std::mem::take(&mut self.scope_count[side][d as usize])));
            }
        }
        t.label([&counts[0], &counts[1]])
    }

    /// Reports a call that ended to the log sink.
    fn log_call(&mut self, run: &Run, [x, y, e]: [G; 3], end: CallEnd) {
        let CallEnd {
            outcome,
            spent,
            vars,
            since,
            limit,
        } = end;
        let mut leaves = std::mem::take(&mut self.leaf_buf);
        leaves.clear();
        let cone_own = self.cone_ands(x, Some(&mut leaves));
        let cone_target = self.cone_ands(y, Some(&mut leaves));
        let region = self.region_label(&mut leaves);
        self.leaf_buf = leaves;
        let (k, head) = (self.ctx.node as usize, self.ctx.head as usize);
        let fanins_merged = match self.r.nodes[k] {
            GNode::And(a, b) => u8::from(self.merged[node(a)]) + u8::from(self.merged[node(b)]),
            _ => 0,
        };
        let sides = sides_label(
            matches!(self.r.nodes[head], GNode::Zero),
            matches!(self.r.nodes[head], GNode::Leaf(_)),
            self.mask[k],
            self.mask[head],
        );
        run.emit_call(SweepCall {
            loop_no: 0,
            round: self.at.round,
            reset: self.at.reset,
            node: self.ctx.node,
            head: self.ctx.head,
            kind: super::sweeplog::KIND_NAMES[usize::from(self.ctx.kind)],
            outcome: super::sweeplog::OUTCOME_NAMES[outcome],
            conflicts: spent,
            vars,
            cone_own,
            cone_target,
            sides,
            fanins_merged,
            since_recycle: since,
            region,
        });
        if outcome == 2 {
            self.open.push(ExhaustedPair {
                x,
                y,
                e,
                node: self.ctx.node,
                head: self.ctx.head,
                kind: self.ctx.kind,
                vars,
                conflicts: spent,
                limit,
            });
        }
    }

    /// Hands the swept graph and the open pairs to the log sink (`complete`: the sweep ran to
    /// its end).
    fn finish_log(&self, run: &Run, complete: bool) {
        if !self.logging {
            return;
        }
        run.emit_end(SweepEnd {
            loop_no: 0,
            round: self.at.round,
            reset: self.at.reset,
            complete,
            limit: self.conflicts,
            item_conflicts: self.item_conflicts,
            nodes: &self.out.nodes,
            pairs: &self.open,
        });
    }

    /// Reports the sweep so far (`kind`: `sweep_calls`, `sweep` or `cut`).
    fn row(&self, run: &Run, kind: &'static str) {
        run.emit_phase(PhaseProgress {
            round: self.at.round,
            reset: self.at.reset,
            kind,
            calls: self.log.calls,
            sat: self.log.cex,
            unsat: self.log.unsat,
            exhausted: self.log.exhausted,
            solver_vars_max: self.log.max_vars,
            conflicts_unsat: self.log.conflicts_unsat,
            conflicts_sat: self.log.conflicts_sat,
            conflicts_exhausted: self.log.conflicts_exhausted,
            kept_unsat: self.log.kept_unsat,
            kept_sat: self.log.kept_sat,
            merges: self.log.merges + self.log.guarded,
            ands: self.out.nodes.len() as u64,
            swept: self.r.nodes.len() as u64,
            ms: run.ms_since(self.at.start),
            slowest_call_us: run.group_slowest.get(),
            ..PhaseProgress::default()
        });
    }

    /// Makes `out` from `r`, node by node in topological order, each node merged into the
    /// first node of its class when a call shows them equal.
    fn run(&mut self, run: &Run) -> Result<(), SearchStop> {
        for k in 1..self.r.nodes.len() {
            self.cur = k;
            let g = match self.r.nodes[k] {
                GNode::Zero => G0,
                GNode::Leaf(leaf) => {
                    let g = self.out.leaf(leaf);
                    self.leaf_r.push((
                        u32::try_from(node(g)).unwrap_or(NONE),
                        u32::try_from(k).unwrap_or(NONE),
                    ));
                    g
                }
                GNode::And(a, b) => {
                    let (ma, mb) = (self.tr(a), self.tr(b));
                    let own = self.out.and(ma, mb);
                    let g = self.against_class(run, k, own)?;
                    let g = if g == own {
                        self.against_guarded(run, k, own)?
                    } else {
                        g
                    };
                    if self.logging {
                        self.merged[k] = g != own;
                    }
                    g
                }
            };
            self.map[k] = g;
        }
        Ok(())
    }

    /// The literal node `k` (made as `own`) takes: the first node of its class if a call
    /// shows them equal, else `own`.
    fn against_class(&mut self, run: &Run, k: usize, own: G) -> Result<G, SearchStop> {
        let c = self.class_of[k];
        if c == NONE {
            return Ok(own);
        }
        let first = self.classes[c as usize][0] as usize;
        if first >= k {
            return Ok(own);
        }
        let target = self.map[first] ^ u32::from(self.phase(first) != self.phase(k));
        if target == own {
            return Ok(own);
        }
        self.ctx = CallCtx {
            node: u32::try_from(k).unwrap_or(NONE),
            head: u32::try_from(first).unwrap_or(NONE),
            kind: 0,
        };
        if self.prove(run, own, target, NONE, self.conflicts)? == Some(true) {
            self.log.merges += 1;
            return Ok(target);
        }
        Ok(own)
    }

    /// The pairs of the guarded search. Each node with a guard `e` made before it (a gold
    /// node and its x rail) is looked up among the nodes without a guard by its words where
    /// `e` is 0, one pass per guard: the [`GUARD_PASSES`] guards of the most nodes (then the
    /// lowest literal), each with at least [`GUARD_LANES`] lanes at 0. The first node of a
    /// key (the lowest) is the partner. Cost `O(GUARD_PASSES * n)` time, `O(n)` memory.
    fn guarded_pairs(&self) -> Vec<Pair> {
        let n = self.r.nodes.len();
        let mut by_guard: HashMap<G, Vec<u32>> = HashMap::new();
        let mut partners: Vec<u32> = Vec::new();
        for k in 1..n {
            let e = self.guard[k];
            let id = u32::try_from(k).unwrap_or(NONE);
            if e == NONE {
                partners.push(id);
            } else if node(e) != 0 && node(e) < k && matches!(self.r.nodes[k], GNode::And(..)) {
                by_guard.entry(e).or_default().push(id);
            }
        }
        let mut guards: Vec<(G, Vec<u32>)> = by_guard.into_iter().collect();
        guards.sort_unstable_by(|x, y| y.1.len().cmp(&x.1.len()).then(x.0.cmp(&y.0)));
        let mut out = Vec::new();
        let mut table: HashMap<[u64; RANDOM_WORDS], u32> = HashMap::new();
        for (e, golds) in guards.into_iter().take(GUARD_PASSES) {
            let mut mask = [0u64; RANDOM_WORDS];
            for (w, m) in mask.iter_mut().enumerate() {
                *m = !wlit(&self.words[w], e);
            }
            if mask.iter().map(|m| m.count_ones()).sum::<u32>() < GUARD_LANES {
                continue;
            }
            // The first lane where `e` is 0: a key is complemented to be 0 there.
            let Some((w0, l0)) = mask
                .iter()
                .enumerate()
                .find(|(_, m)| **m != 0)
                .map(|(w, m)| (w, m.trailing_zeros()))
            else {
                continue;
            };
            let key = |k: usize| -> ([u64; RANDOM_WORDS], bool) {
                let inv = (self.words[w0][k] >> l0) & 1 == 1;
                let flip = if inv { !0u64 } else { 0 };
                let mut out = [0u64; RANDOM_WORDS];
                for (w, o) in out.iter_mut().enumerate() {
                    *o = (self.words[w][k] ^ flip) & mask[w];
                }
                (out, inv)
            };
            table.clear();
            for &p in &partners {
                let (kp, _) = key(p as usize);
                if kp != [0; RANDOM_WORDS] {
                    table.entry(kp).or_insert(p);
                }
            }
            for k in golds {
                let (kk, ik) = key(k as usize);
                let Some(&p) = table.get(&kk) else {
                    continue;
                };
                let ip = (self.words[w0][p as usize] >> l0) & 1 == 1;
                out.push(Pair {
                    later: k.max(p),
                    earlier: k.min(p),
                    inv: ik != ip,
                    e,
                    own: self.own_rail[k as usize],
                });
            }
        }
        out.sort_unstable_by_key(|x| std::cmp::Reverse((x.later, x.earlier, x.e)));
        out
    }

    /// The guarded merge of node `k` (made as `own`, not merged by its class): for each pair
    /// whose later node is `k`, a call under `e == 0`; when it shows `e | k == p`, `k`
    /// becomes `e ? k : p`, an equality of the logic alone.
    fn against_guarded(&mut self, run: &Run, k: usize, own: G) -> Result<G, SearchStop> {
        let mut result = own;
        while let Some(&pair) = self.pairs.last() {
            if pair.later as usize > k {
                break;
            }
            self.pairs.pop();
            if pair.later as usize != k || result != own {
                continue;
            }
            let target = self.map[pair.earlier as usize] ^ u32::from(pair.inv);
            let ge = self.tr(pair.e);
            if ge == G1 || node(target) == node(own) {
                continue;
            }
            let limit = if pair.own {
                self.item_conflicts
            } else {
                self.conflicts
            };
            self.ctx = CallCtx {
                node: u32::try_from(k).unwrap_or(NONE),
                head: pair.earlier,
                kind: 1,
            };
            let rr = self.prove(run, own, target, ge, limit)?;
            if rr == Some(true) {
                self.log.guarded += 1;
                result = self.out.mux(ge, own, target);
            }
        }
        Ok(result)
    }

    /// The literal of `out` for literal `g` of `r`.
    fn tr(&self, g: G) -> G {
        self.map[node(g)] ^ u32::from(neg(g))
    }
}

thread_local! {
    /// The encoding table of the probe of this thread: one table of the nodes of the graph that
    /// every pair of the thread reuses (it is empty between pairs, see [`Tseitin::forget`]).
    static PROBE_TABLE: RefCell<Tseitin> = const { RefCell::new(Tseitin::new()) };
}

/// The answer of the call of `x`, `y` (under `e == 0` unless `e` is `NONE`) on the swept graph
/// `nodes` in a new solver within `limit` conflicts, and the conflicts it used (the probe of
/// `sweeplog`).
pub(super) fn probe_pair(nodes: &[GNode], x: G, y: G, e: G, limit: u64) -> (&'static str, u64) {
    PROBE_TABLE.with(|t| {
        let mut enc = t.borrow_mut();
        let mut solver = BatSolver::new();
        let sx = enc.lit(nodes, &mut solver, x);
        let sy = enc.lit(nodes, &mut solver, y);
        let se = (e != NONE).then(|| enc.lit(nodes, &mut solver, e));
        let d = SLit::pos(solver.new_var());
        solver.add_clause(&[!d, sx, sy]);
        solver.add_clause(&[!d, !sx, !sy]);
        let mut assume = vec![d];
        assume.extend(se.map(|v| !v));
        let r = solver.solve(
            &assume,
            sc_sat::Budget::conflicts(limit),
            &sc_kernel::Job::new(None),
        );
        let used = solver.stats().conflicts;
        enc.forget(nodes, &[x, y, e]);
        let name = match r {
            Ok(SatResult::Unsat(_)) => "unsat",
            Ok(SatResult::Sat(_)) => "sat",
            Ok(SatResult::Exhausted) => "exhausted",
            Err(_) => "stopped",
        };
        (name, used)
    })
}

/// The guard of each node of `r`: its own (`own`, the x rail of a gold value node), else the
/// guard every node it feeds has, if they all have the same one. In an adder of gold the
/// carries feed only the sum, so they take the x rail of the sum. A guard only chooses
/// which pairs the sweep tries; every merge is proved.
fn guards(r: &Graph, own: &[G]) -> Vec<G> {
    const MIXED: G = NONE - 1;
    let n = r.nodes.len();
    let mut from_fanout = vec![NONE; n];
    let mut out = vec![NONE; n];
    for k in (1..n).rev() {
        let o = own.get(k).copied().unwrap_or(NONE);
        let gk = if o != NONE {
            o
        } else if from_fanout[k] == MIXED {
            NONE
        } else {
            from_fanout[k]
        };
        out[k] = gk;
        if let GNode::And(a, b) = r.nodes[k] {
            for c in [node(a), node(b)] {
                let f = &mut from_fanout[c];
                *f = if gk == NONE || (*f != NONE && *f != gk) {
                    MIXED
                } else {
                    gk
                };
            }
        }
    }
    out
}

/// The part of the model the sweep covers: the cones of the violations, with the cone of the
/// guard of every node in it. The start set of a call is defined by this region (the
/// hypotheses whose root is in it); a hypothesis that used to merge into a cone may now enter
/// through the refinement. It is a graph of its own, in the order of the model, so
/// every array of the sweep is sized by the region. A merge proved in the region is an
/// equality of the logic alone, so it holds for the whole model; the classes of the sweep
/// hold region nodes only.
struct Region {
    /// The region as a graph (no hash table: it is only read).
    graph: Graph,
    /// Per node of the region, its node in the model.
    global: Vec<u32>,
    /// Per node of the model, its node in the region (`NONE`: outside).
    local: Vec<u32>,
}

impl Region {
    /// The region of `roots` in `m`; `guard` is the guard per node of `m` ([`guards`]).
    fn new(m: &Graph, roots: &[G], guard: &[G]) -> Region {
        let n = m.nodes.len();
        let mut mark = vec![false; n];
        mark[0] = true;
        let mut stack: Vec<usize> = Vec::new();
        for &g in roots {
            if !std::mem::replace(&mut mark[node(g)], true) {
                stack.push(node(g));
            }
        }
        while let Some(k) = stack.pop() {
            let mut next = [None, None, None];
            if let GNode::And(a, b) = m.nodes[k] {
                next[0] = Some(node(a));
                next[1] = Some(node(b));
            }
            if let Some(&e) = guard.get(k)
                && e != NONE
            {
                next[2] = Some(node(e));
            }
            for c in next.into_iter().flatten() {
                if !std::mem::replace(&mut mark[c], true) {
                    stack.push(c);
                }
            }
        }
        let mut local = vec![NONE; n];
        let mut graph = Graph {
            nodes: Vec::new(),
            strash: HashMap::new(),
        };
        let mut global = Vec::new();
        for k in 0..n {
            if !mark[k] {
                continue;
            }
            local[k] = u32::try_from(graph.nodes.len()).unwrap_or(NONE);
            global.push(u32::try_from(k).unwrap_or(NONE));
            let tr = |g: G| (local[node(g)] << 1) | (g & 1);
            graph.nodes.push(match m.nodes[k] {
                GNode::And(a, b) => GNode::And(tr(a), tr(b)),
                other => other,
            });
        }
        Region {
            graph,
            global,
            local,
        }
    }

    /// A literal of the model as one of the region (its node must be inside).
    fn lit(&self, g: G) -> G {
        (self.local[node(g)] << 1) | (g & 1)
    }
}

/// The literal in `out` of the literal `g` of the model `nodes`: `map` holds per node the
/// literal of the nodes already made, and a node it lacks is copied as it is (raw, hashed),
/// with its cone. Iterative, each node once.
fn lift(out: &mut Graph, nodes: &[GNode], map: &mut [G], g: G) -> G {
    let mut stack = vec![node(g)];
    while let Some(&k) = stack.last() {
        if map[k] != NONE {
            stack.pop();
            continue;
        }
        let made = match nodes[k] {
            GNode::Zero => Some(G0),
            GNode::Leaf(leaf) => Some(out.leaf(leaf)),
            GNode::And(a, b) => {
                let (ma, mb) = (map[node(a)], map[node(b)]);
                if ma == NONE {
                    stack.push(node(a));
                }
                if mb == NONE {
                    stack.push(node(b));
                }
                (ma != NONE && mb != NONE).then(|| out.and(ma ^ (a & 1), mb ^ (b & 1)))
            }
        };
        if let Some(v) = made {
            map[k] = v;
            stack.pop();
        }
    }
    map[node(g)] ^ (g & 1)
}

/// A union-find with parity over the constant (0) and the latches (`1 + index`).
struct Classes {
    parent: Vec<u32>,
    parity: Vec<bool>,
}

impl Classes {
    fn new(latches: usize) -> Classes {
        Classes {
            parent: (0..=u32::try_from(latches).unwrap_or(u32::MAX)).collect(),
            parity: vec![false; latches + 1],
        }
    }

    /// The root of `x` and the parity of `x` against it.
    fn find(&mut self, x: u32) -> (u32, bool) {
        let mut path = Vec::new();
        let mut r = x;
        while self.parent[r as usize] != r {
            path.push(r);
            r = self.parent[r as usize];
        }
        // From the node next to the root outwards: each parity against the root.
        let mut acc = false;
        for &p in path.iter().rev() {
            acc ^= self.parity[p as usize];
            self.parity[p as usize] = acc;
            self.parent[p as usize] = r;
        }
        (r, path.first().is_some_and(|&p| self.parity[p as usize]))
    }

    /// Makes `value(x) == value(y) ^ t`; `false` (and no change) if that contradicts the
    /// classes.
    fn union(&mut self, x: u32, y: u32, t: bool) -> bool {
        let (rx, px) = self.find(x);
        let (ry, py) = self.find(y);
        let t = t ^ px ^ py;
        if rx == ry {
            return !t;
        }
        let (lo, hi) = (rx.min(ry), rx.max(ry));
        self.parent[hi as usize] = lo;
        self.parity[hi as usize] = t;
        true
    }
}

/// Which case of the step a model is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    /// Frame 0 is the reset state: latches at their reset values, no hypotheses.
    Reset,
    /// Frame 0 has `first` at 0 and the live items as hypotheses.
    Step,
}

/// The shared inputs of the rounds.
pub(super) struct Ctx<'a> {
    pub aig: &'a Aig,
    pub items: &'a [Item],
    /// The latch of `first` (a reset marker: reset value 1, next state 0); `None` for an AIG
    /// without latches, which has no state and so no reset step.
    pub first: Option<u32>,
    /// Per AIG variable, the latch index plus 1, or 0.
    pub latch_of: Vec<u32>,
    /// Per AIG variable, the x rail of the gold value it is (`Lit::FALSE`: none).
    rail_of: Vec<Lit>,
    /// The x rails that are latch literals, each once, in literal order.
    x_latches: Vec<Lit>,
    /// The answers of the sweeps of the rounds of this loop.
    cache: RefCell<SweepCache>,
}

impl<'a> Ctx<'a> {
    /// The context when `first` is a reset marker (a latch literal with reset value 1 and
    /// next state 0) or the AIG has no latch (then `first` must be the constant 0), else
    /// `None`: then the plain encoding is used.
    ///
    /// Without a latch, an item at frame 1 reads the frame-1 inputs alone and a frame-0
    /// hypothesis the frame-0 inputs alone, so a step call is the plain query of the item on
    /// a copy of the inputs: its answer is the answer of the base case, and the sweep
    /// applies to it.
    pub fn new(aig: &'a Aig, items: &'a [Item], first: Lit, rails: &RailMap) -> Option<Ctx<'a>> {
        let latch_free = aig.latches().is_empty();
        if latch_free && first != Lit::FALSE {
            return None;
        }
        if !latch_free && (first.is_negated() || first.is_const()) {
            return None;
        }
        let mut latch_of = vec![0u32; aig.num_vars() as usize + 1];
        let mut marker = None;
        for (k, l) in aig.latches().iter().enumerate() {
            let k = u32::try_from(k).ok()?;
            latch_of[l.var as usize] = k + 1;
            if l.var == first.var() && l.init == Init::One && l.next == Lit::FALSE {
                marker = Some(k);
            }
        }
        let mut rail_of = vec![Lit::FALSE; latch_of.len()];
        let mut x_latches = Vec::new();
        for (v, x) in rails.iter() {
            if let Some(r) = rail_of.get_mut(v.var() as usize) {
                *r = x;
            }
            if latch_of.get(x.var() as usize).is_some_and(|&k| k > 0) {
                x_latches.push(x);
            }
        }
        x_latches.sort_unstable();
        x_latches.dedup();
        Some(Ctx {
            aig,
            items,
            first: if latch_free { None } else { Some(marker?) },
            latch_of,
            rail_of,
            x_latches,
            cache: RefCell::new(SweepCache::new()),
        })
    }

    /// The class node of `l` if it is a constant or a latch literal, with its complement.
    fn class_of(&self, l: Lit) -> Option<(u32, bool)> {
        if l.var() == 0 {
            return Some((0, l.is_negated()));
        }
        match self.latch_of.get(l.var() as usize) {
            Some(&k) if k > 0 => Some((k, l.is_negated())),
            _ => None,
        }
    }
}

/// The model of one round and the frame-0 latches it maps to.
struct Model2<'c, 'a> {
    cx: &'c Ctx<'a>,
    g: Graph,
    mode: Mode,
    classes: Classes,
    /// Per AIG variable, its literal at frame 0 and 1 (`NONE` until made).
    f0: Vec<G>,
    f1: Vec<G>,
    /// Per class root (latch index plus 1), its leaf, or the mux that stands for it
    /// ([`reparam`]).
    leaf_of: HashMap<u32, G>,
    /// Per AIG variable, bit `f` set once its x rail at frame `f` was asked for.
    asked: Vec<u8>,
    /// Per node of `g`, the x rail of the gold value it is (`NONE`: none).
    own: Vec<G>,
}

impl Model2<'_, '_> {
    fn latch0(&mut self, k: u32) -> G {
        let latch = &self.cx.aig.latches()[k as usize];
        if self.mode == Mode::Reset {
            match latch.init {
                Init::Zero => return G0,
                Init::One => return G1,
                Init::Free => {}
            }
            return *self
                .leaf_of
                .entry(k + 1)
                .or_insert_with(|| self.g.leaf(Leaf::Latch(k)));
        }
        let (root, p) = self.classes.find(k + 1);
        let base = if root == 0 {
            G0
        } else {
            *self
                .leaf_of
                .entry(root)
                .or_insert_with(|| self.g.leaf(Leaf::Latch(root - 1)))
        };
        base ^ u32::from(p)
    }

    /// The literal of AIG literal `l` at `frame` (0 or 1).
    fn lit(&mut self, frame: usize, l: Lit) -> G {
        let mut stack = vec![(frame, l.var())];
        while let Some(&(f, v)) = stack.last() {
            let table = if f == 0 { &self.f0 } else { &self.f1 };
            if table[v as usize] != NONE {
                stack.pop();
                continue;
            }
            // The x rail of a gold value is made before the value, so that a merge of the
            // value under its rail can use it. A rail that needs the value (none should)
            // comes after it and is not used.
            let node_v = self.cx.aig.node(v);
            let x = self.cx.rail_of[v as usize];
            let railed = !x.is_const()
                && match node_v {
                    Some(Node::And(..)) => true,
                    Some(Node::Latch(_)) => f == 1,
                    _ => false,
                };
            if railed {
                let bit = 1u8 << f;
                if table[x.var() as usize] == NONE && self.asked[v as usize] & bit == 0 {
                    self.asked[v as usize] |= bit;
                    stack.push((f, x.var()));
                    continue;
                }
            }
            let out = match node_v {
                None => Some(G0),
                Some(Node::Input(i)) => {
                    let i = u32::try_from(i).unwrap_or(u32::MAX);
                    Some(
                        self.g
                            .leaf(if f == 0 { Leaf::In0(i) } else { Leaf::In1(i) }),
                    )
                }
                Some(Node::Latch(id)) => {
                    let k = u32::try_from(id.index()).unwrap_or(u32::MAX);
                    if f == 0 {
                        Some(self.latch0(k))
                    } else {
                        let next = self.cx.aig.latches()[k as usize].next;
                        let s = self.f0[next.var() as usize];
                        if s == NONE {
                            stack.push((0, next.var()));
                            None
                        } else {
                            Some(s ^ u32::from(next.is_negated()))
                        }
                    }
                }
                Some(Node::And(a, b)) => {
                    let t = if f == 0 { &self.f0 } else { &self.f1 };
                    let (sa, sb) = (t[a.var() as usize], t[b.var() as usize]);
                    if sa != NONE && sb != NONE {
                        let ga = sa ^ u32::from(a.is_negated());
                        let gb = sb ^ u32::from(b.is_negated());
                        Some(self.g.and(ga, gb))
                    } else {
                        if sa == NONE {
                            stack.push((f, a.var()));
                        }
                        if sb == NONE {
                            stack.push((f, b.var()));
                        }
                        None
                    }
                }
            };
            if let Some(g) = out {
                if f == 0 {
                    self.f0[v as usize] = g;
                } else {
                    self.f1[v as usize] = g;
                }
                stack.pop();
                let tx = if f == 0 { &self.f0 } else { &self.f1 }[x.var() as usize];
                if railed && tx != NONE {
                    let e = tx ^ u32::from(x.is_negated());
                    let k = node(g);
                    if self.own.len() < self.g.nodes.len() {
                        self.own.resize(self.g.nodes.len(), NONE);
                    }
                    if matches!(self.g.nodes[k], GNode::And(..))
                        && node(e) < k
                        && self.own[k] == NONE
                    {
                        self.own[k] = e;
                    }
                }
            }
        }
        let t = if frame == 0 { &self.f0 } else { &self.f1 };
        t[l.var() as usize] ^ u32::from(l.is_negated())
    }

    /// The literal "`item` holds at `frame`".
    fn holds(&mut self, frame: usize, item: &Item) -> G {
        let rel = match item.rel {
            Rel::Equal(a, b) | Rel::Inverse(a, b) => {
                let (x, y) = (self.lit(frame, a), self.lit(frame, b));
                let eq = self.g.eq(x, y);
                if matches!(item.rel, Rel::Equal(..)) {
                    eq
                } else {
                    eq ^ 1
                }
            }
            Rel::Holds(a) => self.lit(frame, a),
        };
        let mut acc = rel;
        for &e in &item.excuse {
            let ge = self.lit(frame, e);
            acc = self.g.or(acc, ge);
        }
        acc
    }
}

/// The merges of the step case: every live item that equates latches (or a latch and a
/// constant) with no excuse left at frame 0. Returns per item whether it is settled at frame
/// 0 (merged, or excused there for good).
fn merge(cx: &Ctx<'_>, alive: &[bool], classes: &mut Classes) -> Vec<bool> {
    let n = cx.items.len();
    let mut done = vec![false; n];
    // `first` is 0 in the step case.
    if let Some(f) = cx.first {
        classes.union(f + 1, 0, false);
    }
    loop {
        let mut changed = false;
        for (i, item) in cx.items.iter().enumerate() {
            if !alive[i] || done[i] {
                continue;
            }
            // The excuses: each must be a known 0; a known 1 settles the item.
            let mut open = false;
            let mut excused = false;
            for &e in &item.excuse {
                match cx.class_of(e).map(|(c, p)| (classes.find(c), p)) {
                    Some(((0, q), p)) => {
                        if q ^ p {
                            excused = true;
                        }
                    }
                    _ => open = true,
                }
            }
            if excused {
                done[i] = true;
                changed = true;
                continue;
            }
            if open {
                continue;
            }
            let (a, b, inv) = match item.rel {
                Rel::Equal(a, b) => (a, b, false),
                Rel::Inverse(a, b) => (a, b, true),
                Rel::Holds(a) => (a, Lit::FALSE, true),
            };
            let (Some((ca, pa)), Some((cb, pb))) = (cx.class_of(a), cx.class_of(b)) else {
                continue;
            };
            // A contradiction keeps the item as a hypothesis. It does not occur with a reset
            // marker: every live item holds in every state one step after reset.
            if classes.union(ca, cb, inv ^ pa ^ pb) {
                done[i] = true;
                changed = true;
            }
        }
        if !changed {
            return done;
        }
    }
}

/// A frame-0 hypothesis `e | a == b` on latches, made structural: the class root of `b`
/// stands for `e ? b' : a` with `b'` its own free leaf ([`reparam`]).
struct Sub {
    root: u32,
    a: Lit,
    /// The complement of the target against `a` (the relation and the parities of `b`).
    flip: bool,
    excuse: Vec<Lit>,
}

/// The hypotheses of the step case that become structural, as a register correspondence
/// with an excuse: `e | a == b` on latches holds in exactly the frame-0 states that the
/// substitution `b := e ? b' : a` (`b'` free) gives, when `b` is not read by `a` or `e`.
/// So the substitution narrows nothing and loses nothing, and the hypothesis is settled.
/// A root is substituted once and never read by another substitution (the roots read and
/// the roots substituted are disjoint), so the substitutions do not chain. In item order.
fn reparam(cx: &Ctx<'_>, alive: &[bool], settled: &mut [bool], classes: &mut Classes) -> Vec<Sub> {
    let roots = cx.aig.latches().len() + 1;
    let (mut sub, mut read) = (vec![false; roots], vec![false; roots]);
    let mut out = Vec::new();
    for (i, item) in cx.items.iter().enumerate() {
        if !alive[i] || settled[i] {
            continue;
        }
        let (a, b, inv) = match item.rel {
            Rel::Equal(a, b) => (a, b, false),
            Rel::Inverse(a, b) => (a, b, true),
            Rel::Holds(_) => continue,
        };
        let (Some((ca, _)), Some((cb, nb))) = (cx.class_of(a), cx.class_of(b)) else {
            continue;
        };
        let (ra, _) = classes.find(ca);
        let (rb, pb) = classes.find(cb);
        let mut reads = vec![ra];
        let mut ok = rb != 0;
        for &e in &item.excuse {
            match cx.class_of(e) {
                Some((c, _)) => reads.push(classes.find(c).0),
                None => ok = false,
            }
        }
        let rb_u = rb as usize;
        ok = ok && !sub[rb_u] && !read[rb_u] && reads.iter().all(|&r| r != rb && !sub[r as usize]);
        if !ok {
            continue;
        }
        sub[rb_u] = true;
        for r in reads {
            read[r as usize] = true;
        }
        settled[i] = true;
        out.push(Sub {
            root: rb,
            a,
            flip: inv ^ pb ^ nb,
            excuse: item.excuse.clone(),
        });
    }
    out
}

/// One round in `mode`: builds the round's model from the items live now, sweeps it, checks
/// each live item at frame 1 and drops the ones that fail (or whose call runs out). Adds to
/// `log`.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the round shares the tables of the loop"
)]
pub(super) fn run_round(
    cx: &Ctx<'_>,
    run: &Run,
    conflicts: u64,
    lanes: &Lanes<'_>,
    mode: Mode,
    alive: &mut [bool],
    round: u64,
    log: &mut RoundLog,
    out: &mut Induction,
) -> Result<(), SearchStop> {
    let started = run.start.elapsed();
    let aig = cx.aig;
    let n = cx.items.len();
    let vars = aig.num_vars() as usize + 1;
    let mut classes = Classes::new(aig.latches().len());
    let mut settled = match mode {
        Mode::Reset => vec![true; n],
        Mode::Step => merge(cx, alive, &mut classes),
    };
    let subs = match mode {
        Mode::Reset => Vec::new(),
        Mode::Step => reparam(cx, alive, &mut settled, &mut classes),
    };
    let mut m = Model2 {
        cx,
        g: Graph::new(),
        mode,
        classes,
        f0: vec![NONE; vars],
        f1: vec![NONE; vars],
        leaf_of: HashMap::new(),
        asked: vec![0; vars],
        own: Vec::new(),
    };
    for sub in &subs {
        let mut e = G0;
        for &x in &sub.excuse {
            let gx = m.lit(0, x);
            e = m.g.or(e, gx);
        }
        let target = m.lit(0, sub.a) ^ u32::from(sub.flip);
        let free = m.g.leaf(Leaf::Latch(sub.root - 1));
        let base = m.g.mux(e, free, target);
        m.leaf_of.insert(sub.root, base);
    }
    // The frame-0 hypotheses that are not merged, and the violations at frame 1. Without a
    // latch no hypothesis shares a variable with a violation, so none is built.
    let mut hyps: Vec<G> = Vec::new();
    for (i, item) in cx.items.iter().enumerate() {
        if alive[i] && !settled[i] && cx.first.is_some() {
            hyps.push(m.holds(0, item));
        }
    }
    let mut viol: Vec<(usize, G)> = Vec::new();
    for (i, item) in cx.items.iter().enumerate() {
        if alive[i] {
            viol.push((i, m.holds(1, item) ^ 1));
        }
    }
    // The frame-0 latches and inputs, for the lanes.
    let latch_g: Vec<G> = (0..aig.latches().len())
        .map(|k| m.latch0(u32::try_from(k).unwrap_or(u32::MAX)))
        .collect();
    let input_g: Vec<G> = aig
        .inputs()
        .map(|(_, v)| m.lit(0, Lit::new(v, false)))
        .collect();
    // The frame-1 inputs of the model, kept with a stored counterexample state.
    let next_input_g: Vec<G> = aig
        .inputs()
        .map(|(_, v)| m.lit(1, Lit::new(v, false)))
        .collect();

    let reset = matches!(mode, Mode::Reset);
    let round_no = u32::try_from(round).unwrap_or(u32::MAX);
    // The sweep covers the cones of the violations only; the start sets are defined by that
    // region. Every other hypothesis is copied unswept after the sweep and may enter a call
    // through the refinement.
    let guard_all = guards(&m.g, &m.own);
    let viol_roots: Vec<G> = viol.iter().map(|&(_, v)| v).collect();
    let region = Region::new(&m.g, &viol_roots, &guard_all);
    run.emit_phase(PhaseProgress {
        round: round_no,
        reset,
        kind: "model",
        ands: m.g.nodes.len() as u64,
        swept: region.graph.nodes.len() as u64,
        ms: run.ms_since(started),
        ..PhaseProgress::default()
    });
    // The x latch leaves, 0 in the words of the sweep below `XFREE_WORDS`.
    let mut force = vec![None; region.graph.nodes.len()];
    for &x in &cx.x_latches {
        let k = cx.latch_of[x.var() as usize] - 1;
        let (root, p) = m.classes.find(k + 1);
        if let Some(&leaf) = m.leaf_of.get(&root)
            && root != 0
            && matches!(m.g.nodes[node(leaf)], GNode::Leaf(_))
            && region.local[node(leaf)] != NONE
        {
            force[region.local[node(leaf)] as usize] = Some(neg(leaf) ^ p ^ x.is_negated());
        }
    }
    let guard_local: Vec<G> = region
        .global
        .iter()
        .map(|&k| match guard_all[k as usize] {
            NONE => NONE,
            e => region.lit(e),
        })
        .collect();
    let own_rail: Vec<bool> = region
        .global
        .iter()
        .map(|&k| m.own.get(k as usize).is_some_and(|&e| e != NONE))
        .collect();
    let sweep_start = run.start.elapsed();
    run.begin_group();
    let mut sweep = Sweep::new(
        &region.graph,
        (conflicts / SWEEP_SHARE).max(1),
        conflicts,
        &force,
        guard_local,
        own_rail,
        &cx.cache,
    );
    sweep.at = SweepAt {
        round: round_no,
        reset,
        start: sweep_start,
    };
    if let Some(sides) = run.sweep_sides() {
        let leaf_sides = class_leaf_sides(&sides, |k| {
            if reset {
                k + 1
            } else {
                m.classes.find(k + 1).0
            }
        });
        let scopes = run.sweep_scopes().map(|t| {
            let leaf = class_leaf_scopes(&sides, &t, |k| {
                if reset {
                    k + 1
                } else {
                    m.classes.find(k + 1).0
                }
            });
            (t, leaf)
        });
        sweep.enable_log(run, &leaf_sides, scopes);
    }
    sweep.start_from_pool();
    let swept = sweep.run(run);
    sweep.row(run, if swept.is_ok() { "sweep" } else { "cut" });
    sweep.finish_log(run, swept.is_ok());
    let sweep_end = run.start.elapsed();
    log.sweep_ms +=
        u64::try_from(run.start.elapsed().saturating_sub(started).as_millis()).unwrap_or(u64::MAX);
    log.sweep_calls += sweep.log.calls;
    log.merges += sweep.log.merges + sweep.log.guarded;
    log.guarded += sweep.log.guarded;
    log.conflicts += sweep.log.conflicts;
    log.sweep_conflicts += sweep.log.conflicts;
    log.sweep_unsat += sweep.log.unsat;
    log.sweep_sat += sweep.log.cex;
    log.sweep_exhausted += sweep.log.exhausted;
    log.kept_unsat += sweep.log.kept_unsat;
    log.kept_sat += sweep.log.kept_sat;
    swept?;
    // The swept nodes by their node in the model; every other node a hypothesis, a latch or
    // an input reads is copied as it is (raw, with its cone), on top of the swept nodes: a
    // merge is an equality of the logic alone, so a raw node over swept ones stays exact.
    let mut to_out = vec![NONE; m.g.nodes.len()];
    for (l, &k) in region.global.iter().enumerate() {
        to_out[k as usize] = sweep.map[l];
    }
    let mut out_g = std::mem::replace(&mut sweep.out, Graph::new());
    let mut lifted = |g: G| lift(&mut out_g, &m.g.nodes, &mut to_out, g);
    let hyps: Vec<G> = hyps
        .into_iter()
        .map(&mut lifted)
        .filter(|&h| h != G1)
        .collect();
    let viol: Vec<(usize, G)> = viol.into_iter().map(|(i, v)| (i, lifted(v))).collect();
    let latch_g: Vec<G> = latch_g.into_iter().map(&mut lifted).collect();
    let input_g: Vec<G> = input_g.into_iter().map(&mut lifted).collect();
    let next_input_g: Vec<G> = next_input_g.into_iter().map(&mut lifted).collect();
    let g = &out_g;

    let nodes = g.nodes.len();
    run.emit_phase(PhaseProgress {
        round: round_no,
        reset,
        kind: "hyps",
        hyps: hyps.len() as u64,
        ands: nodes as u64,
        ms: run.ms_since(sweep_end),
        ..PhaseProgress::default()
    });
    let mut hy = Hyps::new(&g.nodes, &hyps);
    let check = StepCheck::Each {
        conflicts,
        lanes: false,
    };
    // The calls of the round in item order on shared solvers: an item whose cone meets the
    // cones already in the solver joins it (so the learned clauses and the encoding of a
    // shared fanin, the 32 bits of one adder, serve every call), any other item starts a new
    // one, and so does every item once the solver has `GROUP_VARS` variables. A solver
    // holds at most `GROUP_VARS` variables plus one cone and its hypotheses.
    let mut seen = vec![false; nodes];
    let mut s = BatSolver::new();
    let mut t = Tseitin::new();
    let mut used = false;
    // The items of the group whose step call ran out: item, solver literal, the calls made
    // before the end of that call.
    let mut retry: Vec<(usize, SLit, u64)> = Vec::new();
    // The items live at the start of the round: the hypotheses every model satisfies.
    let h_r: Vec<bool> = alive.to_vec();
    let refute = Refute {
        aig,
        lanes,
        mode,
        latch_g: &latch_g,
        input_g: &input_g,
        next_input_g: &next_input_g,
        round,
        h_r: &h_r,
    };
    let mut grp = Group::start(run, log);
    let mut small = Small::default();
    let rows = Rows {
        run,
        round: round_no,
        reset,
        ands: nodes as u64,
    };
    for (i, v) in viol {
        if !alive[i] {
            continue;
        }
        if v == G0 {
            log.settled += 1;
            continue;
        }
        // The cone of the violation.
        let mut stack = vec![node(v)];
        let mut visited = Vec::new();
        while let Some(k) = stack.pop() {
            if seen[k] {
                continue;
            }
            seen[k] = true;
            visited.push(k);
            if let GNode::And(a, b) = g.nodes[k] {
                stack.push(node(a));
                stack.push(node(b));
            }
        }
        let shares = visited
            .iter()
            .any(|&k| t.lits.get(k).is_some_and(Option::is_some));
        for &k in &visited {
            seen[k] = false;
        }
        if used && (!shares || s.num_vars() > GROUP_VARS) {
            let ended = retry_group(
                run, conflicts, &mut s, &mut t, &mut hy, &refute, &retry, alive, log, out,
            );
            rows.end_group(ended.is_ok(), &grp, s.num_vars(), log, &mut small);
            ended?;
            retry.clear();
            s = BatSolver::new();
            t = Tseitin::new();
            hy.reset();
            grp = Group::start(run, log);
        }
        if !used || !shares || s.num_vars() == 0 {
            log.groups += 1;
        }
        used = true;
        let sv = t.lit(&g.nodes, &mut s, v);
        // The start set: the hypotheses whose cone lies in the cone of the violation.
        hy.assert_inside(&visited, &mut t, &mut s);
        let answer = hy.solve(run, check, &mut s, &mut t, sv, log);
        if answer.is_err() {
            rows.end_group(false, &grp, s.num_vars(), log, &mut small);
        }
        match answer? {
            Answer::Unsat => {}
            Answer::Cti => refute.drop_item(i, &mut hy, &t, alive, log, out),
            Answer::Exhausted if matches!(mode, Mode::Step) => {
                retry.push((i, sv, log.calls));
            }
            // A call of the reset round has no hypothesis, and no design has needed a second
            // call there: the item goes.
            Answer::Exhausted => {
                log.exhausted += 1;
                log.dropped += 1;
                alive[i] = false;
                out.exhausted_now.push(i);
                out.prov.set(i, Witness::Exhausted, Parents::none(), None);
            }
        }
        if (log.calls - grp.calls0).is_multiple_of(PHASE_ROW_CALLS) {
            rows.group_row("calls", &grp, s.num_vars(), log);
        }
    }
    let ended = retry_group(
        run, conflicts, &mut s, &mut t, &mut hy, &refute, &retry, alive, log, out,
    );
    if used || ended.is_err() {
        rows.end_group(ended.is_ok(), &grp, s.num_vars(), log, &mut small);
    }
    rows.flush_small(&mut small);
    ended
}

/// The rows of the item calls of one round.
struct Rows<'a> {
    run: &'a Run<'a>,
    round: u32,
    reset: bool,
    ands: u64,
}

impl Rows<'_> {
    /// A row of the group `grp` (`calls`, `group` or `cut`), from its counters so far.
    fn group_row(&self, kind: &'static str, grp: &Group, vars: u32, log: &RoundLog) {
        self.run.emit_phase(PhaseProgress {
            round: self.round,
            reset: self.reset,
            kind,
            group: log.groups,
            group_vars: u64::from(vars),
            calls: log.calls - grp.calls0,
            sat: log.sat - grp.sat0,
            exhausted: log.exhausted - grp.exhausted0,
            drops: log.dropped - grp.dropped0,
            retries: log.retries - grp.retries0,
            refines: log.refines - grp.refines0,
            ands: self.ands,
            ms: self.run.ms_since(grp.start),
            slowest_call_us: self.run.group_slowest.get(),
            ..PhaseProgress::default()
        });
    }

    /// The end of a group. A group of at least [`PHASE_ROW_CALLS`] calls gets a `group` row,
    /// a smaller one goes into `small` (one `groups` row per round), and a group a stop ended
    /// gets a `cut` row after the `groups` row.
    fn end_group(&self, ok: bool, grp: &Group, vars: u32, log: &RoundLog, small: &mut Small) {
        if !ok {
            self.flush_small(small);
            self.group_row("cut", grp, vars, log);
        } else if log.calls - grp.calls0 >= PHASE_ROW_CALLS {
            self.group_row("group", grp, vars, log);
        } else {
            small.groups += 1;
            small.calls += log.calls - grp.calls0;
            small.sat += log.sat - grp.sat0;
            small.exhausted += log.exhausted - grp.exhausted0;
            small.drops += log.dropped - grp.dropped0;
            small.retries += log.retries - grp.retries0;
            small.refines += log.refines - grp.refines0;
            small.ms += self.run.ms_since(grp.start);
            small.slowest_call_us = small.slowest_call_us.max(self.run.group_slowest.get());
        }
    }

    /// The `groups` row of the small groups so far, if there are any.
    fn flush_small(&self, small: &mut Small) {
        let s = std::mem::take(small);
        if s.groups == 0 {
            return;
        }
        self.run.emit_phase(PhaseProgress {
            round: self.round,
            reset: self.reset,
            kind: "groups",
            groups: s.groups,
            calls: s.calls,
            sat: s.sat,
            exhausted: s.exhausted,
            drops: s.drops,
            retries: s.retries,
            refines: s.refines,
            ands: self.ands,
            ms: s.ms,
            slowest_call_us: s.slowest_call_us,
            ..PhaseProgress::default()
        });
    }
}

/// The groups of a round with fewer than [`PHASE_ROW_CALLS`] calls, summed for one row.
#[derive(Default)]
struct Small {
    groups: u64,
    calls: u64,
    sat: u64,
    exhausted: u64,
    drops: u64,
    retries: u64,
    refines: u64,
    ms: u64,
    slowest_call_us: u64,
}

/// The counters of a group of item calls at its start, for its rows.
struct Group {
    start: std::time::Duration,
    calls0: u64,
    sat0: u64,
    dropped0: u64,
    retries0: u64,
    refines0: u64,
    exhausted0: u64,
}

impl Group {
    fn start(run: &Run, log: &RoundLog) -> Group {
        run.begin_group();
        Group {
            start: run.start.elapsed(),
            calls0: log.calls,
            sat0: log.sat,
            dropped0: log.dropped,
            retries0: log.retries,
            refines0: log.refines,
            exhausted0: log.exhausted,
        }
    }
}

/// The answer of a step call after the refinement of [`Hyps::solve`].
enum Answer {
    Unsat,
    /// A counterexample to induction: the model of the call, completed by [`Hyps::point`], is
    /// a frame-0 state where all hypotheses of the round hold and the item fails at frame 1.
    Cti,
    Exhausted,
}

/// The frame-0 hypotheses of a round (literals of the swept model) and which of them the
/// solver of the current group holds.
///
/// A call starts with the hypotheses whose cone lies in the cone of its violation (the root of
/// the hypothesis is a node of that cone): they add no variable. A model of it is completed to
/// a frame-0 state (the values of its leaves, every leaf the call does not encode 0, every
/// node by its gate) and every hypothesis the solver does not hold is evaluated in it. Those
/// that fail are added with their cones and the call is made again, until the state satisfies
/// all of them. Only then is the model a counterexample to induction of the plain encoding:
/// the state satisfies every hypothesis, so every item of the round start, and the item fails
/// at frame 1. Each pass adds at least one hypothesis the solver does not hold, so it ends
/// after at most as many passes as there are hypotheses; the worst case is the closure of the
/// earlier encoding. An unsatisfiable answer on a subset is unsatisfiable on all.
///
/// Work: a model is evaluated only on the cones of the hypotheses not yet held (and, for a
/// counterexample, of the latches and inputs the lanes read), each node once per model
/// (`val` is memoised, the touched nodes are cleared at the next model), so a pass costs the
/// cones it evaluates and not the model. The two arrays `val` and `touched` are the only
/// ones sized by the model, once per round.
struct Hyps<'g> {
    nodes: &'g [GNode],
    lits: Vec<G>,
    /// The hypotheses by the node of their literal.
    at: HashMap<usize, Vec<u32>>,
    asserted: Vec<bool>,
    asserted_list: Vec<u32>,
    /// The last model and the values of the nodes evaluated in it: 0 not yet, 1 false, 2 true.
    model: Option<Model>,
    val: Vec<u8>,
    touched: Vec<u32>,
    /// The nodes evaluated so far (a counter of the work).
    evals: u64,
    /// Off, a model is taken as it is (a test of what the refinement is for).
    refine: bool,
}

impl<'g> Hyps<'g> {
    fn new(nodes: &'g [GNode], lits: &[G]) -> Hyps<'g> {
        let mut at: HashMap<usize, Vec<u32>> = HashMap::new();
        for (i, &h) in lits.iter().enumerate() {
            at.entry(node(h))
                .or_default()
                .push(u32::try_from(i).unwrap_or(u32::MAX));
        }
        Hyps {
            nodes,
            lits: lits.to_vec(),
            at,
            asserted: vec![false; lits.len()],
            asserted_list: Vec::new(),
            model: None,
            val: vec![0; nodes.len()],
            touched: Vec::new(),
            evals: 0,
            refine: true,
        }
    }

    /// The same without the refinement.
    #[cfg(test)]
    fn without_refinement(mut self) -> Hyps<'g> {
        self.refine = false;
        self
    }

    /// The solver is made again: it holds no hypothesis.
    fn reset(&mut self) {
        for i in self.asserted_list.drain(..) {
            self.asserted[i as usize] = false;
        }
    }

    fn assert(&mut self, i: u32, t: &mut Tseitin, s: &mut BatSolver) {
        if std::mem::replace(&mut self.asserted[i as usize], true) {
            return;
        }
        self.asserted_list.push(i);
        let sh = t.lit(self.nodes, s, self.lits[i as usize]);
        s.add_clause(&[sh]);
    }

    /// Adds the hypotheses whose literal is a node of `cone` (a cone `t` has encoded, so they
    /// add no variable) and the constant ones.
    fn assert_inside(&mut self, cone: &[usize], t: &mut Tseitin, s: &mut BatSolver) {
        let mut found: Vec<u32> = self.at.get(&0).cloned().unwrap_or_default();
        for k in cone {
            if let Some(v) = self.at.get(k) {
                found.extend_from_slice(v);
            }
        }
        for i in found {
            self.assert(i, t, s);
        }
    }

    /// A new model: forgets the values of the last one.
    fn set_model(&mut self, model: Model) {
        for k in self.touched.drain(..) {
            self.val[k as usize] = 0;
        }
        self.model = Some(model);
    }

    /// The value of `g` in the frame-0 state of the last model: an encoded leaf as the model
    /// has it, any other leaf 0, a gate by its inputs. Visits only the nodes of the cone of
    /// `g` that no earlier call of this model visited.
    fn point(&mut self, t: &Tseitin, g: G) -> bool {
        let Some(model) = self.model.take() else {
            return neg(g);
        };
        let mut stack = vec![node(g)];
        while let Some(&n) = stack.last() {
            if self.val[n] != 0 {
                stack.pop();
                continue;
            }
            let v = match self.nodes[n] {
                GNode::Zero => Some(false),
                GNode::Leaf(_) => Some(
                    t.lits
                        .get(n)
                        .copied()
                        .flatten()
                        .is_some_and(|l| model.lit_value(l)),
                ),
                GNode::And(a, b) => {
                    let (ka, kb) = (self.val[node(a)], self.val[node(b)]);
                    if ka == 0 {
                        stack.push(node(a));
                    }
                    if kb == 0 {
                        stack.push(node(b));
                    }
                    (ka != 0 && kb != 0).then(|| ((ka == 2) ^ neg(a)) && ((kb == 2) ^ neg(b)))
                }
            };
            if let Some(v) = v {
                self.val[n] = if v { 2 } else { 1 };
                self.touched.push(u32::try_from(n).unwrap_or(u32::MAX));
                self.evals += 1;
                stack.pop();
            }
        }
        self.model = Some(model);
        (self.val[node(g)] == 2) ^ neg(g)
    }

    /// The call `sv` with the refinement; counts its calls and passes in `log`.
    fn solve(
        &mut self,
        run: &Run,
        check: StepCheck,
        s: &mut BatSolver,
        t: &mut Tseitin,
        sv: SLit,
        log: &mut RoundLog,
    ) -> Result<Answer, SearchStop> {
        loop {
            let c0 = s.stats().conflicts;
            let res = run.solve_within(s, &[sv], check);
            log.calls += 1;
            log.assumed += 1;
            log.conflicts += s.stats().conflicts - c0;
            match res? {
                SatResult::Unsat(_) => return Ok(Answer::Unsat),
                SatResult::Exhausted => return Ok(Answer::Exhausted),
                SatResult::Sat(model) => {
                    self.set_model(model);
                    let mut failing: Vec<u32> = Vec::new();
                    if self.refine {
                        for i in 0..self.lits.len() {
                            if !self.asserted[i] && !self.point(t, self.lits[i]) {
                                failing.push(u32::try_from(i).unwrap_or(u32::MAX));
                            }
                        }
                    }
                    if failing.is_empty() {
                        return Ok(Answer::Cti);
                    }
                    for i in failing {
                        self.assert(i, t, s);
                    }
                    log.refines += 1;
                }
            }
        }
    }
}

/// What a model of an item call drops: the item, and what the lanes around it refute.
struct Refute<'r, 'a> {
    aig: &'a Aig,
    lanes: &'r Lanes<'a>,
    mode: Mode,
    /// The frame-0 latches and inputs in the swept model.
    latch_g: &'r [G],
    input_g: &'r [G],
    /// The frame-1 inputs in the swept model.
    next_input_g: &'r [G],
    round: u64,
    /// The items live at the start of the round.
    h_r: &'r [bool],
}

impl Refute<'_, '_> {
    /// Drops item `i`, violated at frame 1 in the frame-0 state of the last model of `hy`
    /// (which satisfies all hypotheses of the round), and every item the lanes around the
    /// state refute, and records the CTI of an x claim.
    fn drop_item(
        &self,
        i: usize,
        hy: &mut Hyps<'_>,
        t: &Tseitin,
        alive: &mut [bool],
        log: &mut RoundLog,
        out: &mut Induction,
    ) {
        log.sat += 1;
        alive[i] = false;
        out.drops.by_model += 1;
        log.dropped += 1;
        // Only the step from a free state is a CTI; the reset step is a reachable one.
        let step = matches!(self.mode, Mode::Step);
        let rec = if step { self.lanes.rec } else { None };
        let wanted = rec.is_some_and(|r| r.borrow().wants(i));
        if !step {
            out.prov.set(i, Witness::Reset, Parents::none(), None);
        }
        // The state is read for the provenance of a step call too.
        if self.lanes.on || wanted || rec.is_some() || step {
            let state: Vec<bool> = self.latch_g.iter().map(|&l| hy.point(t, l)).collect();
            let ins: Vec<bool> = self.input_g.iter().map(|&l| hy.point(t, l)).collect();
            let mut stored = None;
            if let Some(r) = rec {
                if wanted {
                    r.borrow_mut().record(self.aig, i, &state, &ins);
                }
                // The state dropped item `i`: a later loop replays it.
                let ins1: Vec<bool> = self.next_input_g.iter().map(|&l| hy.point(t, l)).collect();
                stored = r.borrow_mut().store.push(&state, &ins, &ins1);
            }
            let model = [i];
            let d = super::lanes_drop(
                self.lanes.sim,
                self.lanes.aig,
                self.lanes.items,
                alive,
                &state,
                &ins,
                self.round,
                rec,
                &mut out.prov,
                &super::Event {
                    model: if step { &model[..] } else { &[] },
                    h_r: self.h_r,
                    store: stored,
                    lanes: self.lanes.on,
                },
            );
            out.drops.by_lanes += d;
            log.dropped += d;
        }
    }
}

/// The step calls of a group that ran out of conflicts (`retry`: item, solver literal, the
/// calls of the round when it ran out), once more at the end of the group, in item order, in
/// the group's solver with the same conflict limit. A call is made again only if another
/// call ran in this solver after it, so that the solver holds clauses the call has not seen;
/// otherwise, and when it runs out again, the item is dropped, which only weakens the set. A
/// learned clause follows from the clauses, and the solver now also holds hypotheses of later
/// calls, all true of the same frame-0 states: an answer of the second call is the answer of
/// the plain encoding, and a model is refined to satisfy all hypotheses as for any call. An
/// item spends the limit of a call at most twice per round. It runs inside the serial loop of
/// the round's calls and costs its calls.
#[allow(
    clippy::too_many_arguments,
    reason = "the solver of the group, the items and the results of the round"
)]
fn retry_group(
    run: &Run,
    conflicts: u64,
    s: &mut BatSolver,
    t: &mut Tseitin,
    hy: &mut Hyps<'_>,
    refute: &Refute<'_, '_>,
    retry: &[(usize, SLit, u64)],
    alive: &mut [bool],
    log: &mut RoundLog,
    out: &mut Induction,
) -> Result<(), SearchStop> {
    let check = StepCheck::Each {
        conflicts,
        lanes: false,
    };
    for &(i, sv, calls) in retry {
        // A later call's lanes may have dropped it already.
        if !alive[i] {
            continue;
        }
        let res = if log.calls > calls {
            log.retries += 1;
            Some(hy.solve(run, check, s, t, sv, log)?)
        } else {
            None
        };
        match res {
            Some(Answer::Unsat) => log.retried += 1,
            Some(Answer::Cti) => refute.drop_item(i, hy, t, alive, log, out),
            Some(Answer::Exhausted) | None => {
                log.exhausted += 1;
                log.dropped += 1;
                alive[i] = false;
                out.exhausted_now.push(i);
                out.prov.set(i, Witness::Exhausted, Parents::none(), None);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::SearchBudget;

    /// The one item of [`retry_group`], with the solver `s` holding the query `sv`, a call
    /// made after it (`later`) or not, and the conflict limit `conflicts`.
    fn retry_one(
        s: &mut BatSolver,
        sv: SLit,
        later: bool,
        conflicts: u64,
    ) -> (bool, RoundLog, Induction) {
        let run = Run::new(SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(60),
            rounds: 100,
        });
        let aig = Aig::builder().finish().unwrap_or_else(|e| panic!("{e}"));
        let sim = crate::induct::LaneSim::default();
        let lanes = Lanes {
            on: false,
            sim: &sim,
            aig: &aig,
            items: &[],
            latch0: &[],
            input0: &[],
            rec: None,
        };
        let refute = Refute {
            aig: &aig,
            lanes: &lanes,
            mode: Mode::Step,
            latch_g: &[],
            input_g: &[],
            next_input_g: &[],
            round: 1,
            h_r: &[true],
        };
        let mut alive = vec![true];
        let mut log = RoundLog {
            calls: u64::from(later),
            ..RoundLog::default()
        };
        let mut out = Induction {
            lemmas: Vec::new(),
            proves: Vec::new(),
            rounds: 0,
            drops: super::super::Drops::default(),
            stopped: None,
            log: Vec::new(),
            work: 0,
            dropped: Vec::new(),
            roots: Vec::new(),
            root_x: Vec::new(),
            prov: super::super::Prov::default(),
            raw_drops: Vec::new(),
            exhausted_now: Vec::new(),
        };
        let mut t = Tseitin::new();
        let r = retry_group(
            &run,
            conflicts,
            s,
            &mut t,
            &mut Hyps::new(&[], &[]),
            &refute,
            &[(0, sv, 0)],
            &mut alive,
            &mut log,
            &mut out,
        );
        assert_eq!(r, Ok(()));
        (alive[0], log, out)
    }

    /// A random model: `leaves` leaves, then `wide` conjunctions of random subsets of them
    /// (wide enough that the random words do not tell them apart, built in a random order so
    /// that equal ones differ in structure) and some mixed nodes, then `extra` leaves nothing
    /// reads. Before the conjunctions come `pairs` classes of two nodes: the same conjunction of
    /// three leaves of their own, grouped two ways (the sweep proves them equal and they are
    /// made before any counterexample).
    fn random_model(seed: u64, leaves: u32, wide: usize, extra: u32, pairs: usize) -> Graph {
        let mut state = seed;
        let mut next = move |n: usize| {
            state = mix(state.wrapping_add(0x9E37_79B9_7F4A_7C15));
            usize::try_from(state % u64::try_from(n).unwrap_or(1)).unwrap_or(0)
        };
        let mut g = Graph::new();
        let ls: Vec<G> = (0..leaves).map(|i| g.leaf(Leaf::Latch(i))).collect();
        let mut early = seed ^ 0xA5A5_A5A5;
        let mut done = std::collections::HashSet::new();
        let pl: Vec<G> = (0..40).map(|i| g.leaf(Leaf::Latch(1000 + i))).collect();
        while done.len() < pairs {
            early = mix(early.wrapping_add(0x9E37_79B9_7F4A_7C15));
            let (a, b, c) = (
                usize::try_from(early % 40).unwrap_or(0),
                usize::try_from((early >> 8) % 40).unwrap_or(0),
                usize::try_from((early >> 16) % 40).unwrap_or(0),
            );
            let flips = u32::try_from((early >> 24) % 8).unwrap_or(0);
            if a >= b || b >= c || !done.insert((a, b, c, flips)) {
                continue;
            }
            let (x, y, z) = (
                pl[a] ^ (flips & 1),
                pl[b] ^ ((flips >> 1) & 1),
                pl[c] ^ ((flips >> 2) & 1),
            );
            let xy = g.and(x, y);
            g.and(xy, z);
            let yz = g.and(y, z);
            g.and(x, yz);
        }
        let mut subsets: Vec<Vec<G>> = Vec::new();
        for i in 0..wide {
            // Every fourth one repeats an earlier subset, or drops one leaf of it.
            let mut sub: Vec<G> = if i % 4 == 3 && !subsets.is_empty() {
                let mut e = subsets[next(subsets.len())].clone();
                if next(2) == 0 {
                    e.pop();
                }
                e
            } else {
                let size = 12 + next(5);
                (0..size)
                    .map(|_| ls[next(leaves as usize)] ^ u32::from(next(8) == 0))
                    .collect()
            };
            subsets.push(sub.clone());
            // A random order.
            for j in (1..sub.len()).rev() {
                sub.swap(j, next(j + 1));
            }
            let mut acc = sub[0];
            for &x in &sub[1..] {
                acc = g.and(acc, x);
            }
        }
        for _ in 0..wide / 2 {
            let n = g.nodes.len();
            let a = lit_of(next(n)) ^ u32::from(next(2) == 0);
            let b = lit_of(next(n)) ^ u32::from(next(2) == 0);
            g.and(a, b);
        }
        for i in 0..extra {
            g.leaf(Leaf::In1(i));
        }
        g
    }

    /// Sweeps `r`, with the reference handling of counterexamples or the real one.
    fn sweep_of(r: &Graph, reference: bool) -> (Graph, Vec<G>, SweepLog, u64, u64) {
        let run = Run::new(SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(600),
            rounds: 100,
        });
        let n = r.nodes.len();
        let cache = RefCell::new(SweepCache::new());
        // These tests count the calls of the sweep itself.
        cache.borrow_mut().mode = CacheMode::Off;
        let mut s = Sweep::new(
            r,
            1000,
            1000,
            &vec![None; n],
            vec![NONE; n],
            vec![false; n],
            &cache,
        );
        s.reference = reference;
        s.pending_ref = vec![0; n];
        assert_eq!(s.run(&run), Ok(()));
        let log = s.log;
        (
            std::mem::replace(&mut s.out, Graph::new()),
            s.map.clone(),
            log,
            s.work,
            s.recycles,
        )
    }

    /// A model with latch, frame-0 and frame-1 input leaves of one index range (so that only
    /// the kind tells them apart), and gates under a guard: a gold gate `e ? f | w : f` whose
    /// partner is `f`, equal to it wherever the rail `e` is 0 and different from it only on
    /// a rare pattern, so that the sweep pairs them. The guards are per node.
    fn mixed_model(seed: u64) -> (Graph, Vec<G>) {
        let leaves = 8 + u32::try_from(seed % 5).unwrap_or(0);
        let mut g = random_model(seed, leaves, 30, 0, 0);
        let mut state = seed ^ 0x5EED;
        let mut next = move |n: usize| {
            state = mix(state.wrapping_add(0x9E37_79B9_7F4A_7C15));
            usize::try_from(state % u64::try_from(n).unwrap_or(1)).unwrap_or(0)
        };
        let mut pool: Vec<G> = (0..g.nodes.len())
            .filter(|&k| matches!(g.nodes[k], GNode::Leaf(_)))
            .map(lit_of)
            .collect();
        for j in 0..4 {
            pool.push(g.leaf(Leaf::In0(j)));
            pool.push(g.leaf(Leaf::In1(j)));
        }
        let mut all = pool.clone();
        for _ in 0..40 {
            let (x, y) = (all[next(all.len())], all[next(all.len())]);
            let n = g.and(x ^ u32::from(next(2) == 0), y ^ u32::from(next(2) == 0));
            all.push(n);
        }
        let mut gadgets = Vec::new();
        for _ in 0..4 {
            let pick = |next: &mut dyn FnMut(usize) -> usize, g: &mut Graph, n: usize| {
                let mut acc = pool[next(pool.len())];
                for _ in 1..n {
                    let x = pool[next(pool.len())] ^ u32::from(next(2) == 0);
                    acc = g.and(acc, x);
                }
                acc
            };
            let e = pool[next(pool.len())];
            let f = pick(&mut next, &mut g, 3);
            let w = pick(&mut next, &mut g, 12);
            let fo = g.or(f, w);
            let k = g.mux(e, fo, f);
            gadgets.push((node(k), e));
        }
        let mut guard = vec![NONE; g.nodes.len()];
        for (k, e) in gadgets {
            if node(e) < k && matches!(g.nodes[k], GNode::And(..)) {
                guard[k] = e;
            }
        }
        (g, guard)
    }

    /// `r` with the leaf `from` taken as the leaf `to`, as a round whose classes merged two
    /// latches builds its model: the cones that do not read `from` stay as they were. The
    /// guards follow their nodes.
    fn relabel(r: &Graph, guard: &[G], from: Leaf, to: Leaf) -> (Graph, Vec<G>) {
        let mut g = Graph::new();
        let mut leaves: HashMap<Leaf, G> = HashMap::new();
        let mut map = vec![G0; r.nodes.len()];
        for (k, nd) in r.nodes.iter().enumerate() {
            map[k] = match *nd {
                GNode::Zero => G0,
                GNode::Leaf(l) => {
                    let l = if l == from { to } else { l };
                    *leaves.entry(l).or_insert_with(|| g.leaf(l))
                }
                GNode::And(a, b) => {
                    let (ma, mb) = (
                        map[node(a)] ^ u32::from(neg(a)),
                        map[node(b)] ^ u32::from(neg(b)),
                    );
                    g.and(ma, mb)
                }
            };
        }
        let mut out = vec![NONE; g.nodes.len()];
        for (k, &e) in guard.iter().enumerate() {
            if e == NONE {
                continue;
            }
            let (nk, ge) = (node(map[k]), map[node(e)] ^ u32::from(neg(e)));
            if node(ge) < nk && node(ge) != 0 && out[nk] == NONE {
                out[nk] = ge;
            }
        }
        (g, out)
    }

    /// Sweeps `r` with its guards and `cache` in `mode`; the function of each node of `r` in
    /// the swept graph, on 512 random assignments, and the log.
    fn sweep_with(
        r: &Graph,
        guard: &[G],
        cache: &RefCell<SweepCache>,
        mode: CacheMode,
    ) -> (Vec<[u64; 8]>, SweepLog) {
        let run = Run::new(SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(600),
            rounds: 100,
        });
        cache.borrow_mut().mode = mode;
        let n = r.nodes.len();
        let mut s = Sweep::new(
            r,
            1000,
            1000,
            &vec![None; n],
            guard.to_vec(),
            vec![false; n],
            cache,
        );
        s.start_from_pool();
        assert_eq!(s.run(&run), Ok(()));
        let log = s.log;
        let out = std::mem::replace(&mut s.out, Graph::new());
        let mut val = vec![[0u64; 8]; out.nodes.len()];
        for (k, nd) in out.nodes.iter().enumerate() {
            let mut row = [0u64; 8];
            for (w, slot) in row.iter_mut().enumerate() {
                *slot = match *nd {
                    GNode::Zero => 0,
                    GNode::Leaf(l) => leaf_word(l, 100 + w),
                    GNode::And(a, b) => {
                        let f = |g: G| val[node(g)][w] ^ if neg(g) { !0 } else { 0 };
                        f(a) & f(b)
                    }
                };
            }
            val[k] = row;
        }
        let funcs = s
            .map
            .iter()
            .map(|&g| {
                let mut v = val[node(g)];
                if neg(g) {
                    for x in &mut v {
                        *x = !*x;
                    }
                }
                v
            })
            .collect();
        (funcs, log)
    }

    #[test]
    fn the_cache_of_a_sweep_gives_the_swept_model_of_the_full_sweep() {
        let (mut taken_unsat, mut taken_sat, mut guarded) = (0, 0, 0);
        let verified0 = verified();
        for seed in 0..400u64 {
            let (a, ga) = mixed_model(seed);
            // A latch, a frame-0 input or a frame-1 input of one index goes to another.
            let j = u32::try_from(seed % 4).unwrap_or(0);
            let (from, to) = match seed % 3 {
                0 => (Leaf::Latch(j), Leaf::In0(j + 1)),
                1 => (Leaf::In0(j), Leaf::In1(j)),
                _ => (Leaf::In1(j), Leaf::Latch(j + 2)),
            };
            let (b, gb) = relabel(&a, &ga, from, to);
            // The first round fills the cache. The second, over a changed model, is swept
            // from it and, to see every kept answer against the solver, with all calls made.
            let cache = RefCell::new(SweepCache::new());
            sweep_with(&a, &ga, &cache, CacheMode::On);
            let (full, _) = sweep_with(&b, &gb, &RefCell::new(SweepCache::new()), CacheMode::Off);
            let (kept, lk) = sweep_with(&b, &gb, &cache, CacheMode::On);
            // The classes depend on the counterexamples, so the swept graphs may merge
            // different nodes; each node of the model has the same function in both.
            assert_eq!(kept, full, "seed {seed}");
            let (checked, lv) = sweep_with(&b, &gb, &cache, CacheMode::Verify);
            assert_eq!(checked, full, "verify, seed {seed}");
            taken_unsat += lk.kept_unsat + lv.kept_unsat;
            taken_sat += lk.kept_sat + lv.kept_sat;
            guarded += lk.guarded;
        }
        // Both kinds of answer are kept and used (the test is not between runs that never hit),
        // guarded pairs merge, and a call of the solver confirmed the kept answers.
        assert!(
            taken_unsat >= 400 && taken_sat >= 400,
            "{taken_unsat} {taken_sat}"
        );
        assert!(guarded >= 400, "{guarded}");
        assert!(verified() - verified0 >= 400, "{}", verified() - verified0);
    }

    fn assert_same(seed: u64, leaves: u32, wide: usize) -> SweepLog {
        let r = random_model(seed, leaves, wide, 0, 0);
        let (og, om, ol, _, _) = sweep_of(&r, true);
        let (ng, nm, nl, _, recycles) = sweep_of(&r, false);
        // The solver is made again (the leaves of its encoding start over) in the run.
        assert!(recycles >= 1, "seed {seed}: {recycles}");
        assert_eq!(ng.nodes, og.nodes, "output graph, seed {seed}");
        assert_eq!(nm, om, "map, seed {seed}");
        assert_eq!(
            (nl.calls, nl.merges, nl.cex, nl.conflicts, nl.guarded),
            (ol.calls, ol.merges, ol.cex, ol.conflicts, ol.guarded),
            "counts, seed {seed}"
        );
        nl
    }

    #[test]
    fn the_sweep_with_many_counterexamples_equals_the_reference() {
        let mut most = 0;
        let mut merged = 0;
        for seed in 1..=6 {
            let l = assert_same(seed, 24, 400);
            most = most.max(l.cex);
            merged += l.merges;
        }
        // The models must have many counterexamples (several refinement passes) and merges.
        assert!(most >= 200, "{most}");
        assert!(merged >= 50, "{merged}");
    }

    #[test]
    fn the_work_of_a_counterexample_does_not_grow_with_nodes_nothing_reads() {
        let (small, big) = (
            random_model(7, 24, 400, 0, 0),
            random_model(7, 24, 400, 20_000, 0),
        );
        let (_, _, l0, w0, _) = sweep_of(&small, false);
        let (_, _, l1, w1, _) = sweep_of(&big, false);
        assert!(l0.cex >= 200, "{}", l0.cex);
        assert_eq!((l0.calls, l0.cex), (l1.calls, l1.cex));
        assert_eq!(w0, w1);
        // The reference scans every node: its work does grow (the test can fail).
        let (_, _, _, r0, _) = sweep_of(&small, true);
        let (_, _, _, r1, _) = sweep_of(&big, true);
        assert!(r1 >= r0 + 20_000 * l0.cex, "{r0} {r1}");
        assert!(w1 < r1 / 100, "{w1} {r1}");
    }

    #[test]
    fn the_work_of_a_counterexample_does_not_grow_with_classes_already_made() {
        let (plain, early) = (
            random_model(7, 24, 400, 0, 0),
            random_model(7, 24, 400, 0, 20_000),
        );
        let (_, _, l0, w0, _) = sweep_of(&plain, false);
        let (_, _, l1, w1, _) = sweep_of(&early, false);
        // The 20,000 classes of two nodes are made and merged before the first counterexample.
        assert!(l1.merges >= l0.merges + 19_000, "{l0:?} {l1:?}");
        assert!(l0.cex >= 200 && l1.cex >= 200, "{l0:?} {l1:?}");
        // A class whose nodes are all made is not simulated again. The solver the early calls
        // leave behind changes the counterexamples of the rest, so the work is about equal, not
        // equal; simulating the early classes would add about 40,000 nodes to each pass.
        assert!(w1 <= w0 + w0 / 2, "{w0} {w1}");
    }

    #[test]
    fn the_sweep_counts_its_calls_by_answer() {
        let r = random_model(3, 24, 300, 0, 0);
        let (_, _, l, _, _) = sweep_of(&r, false);
        assert_eq!(l.calls, l.unsat + l.cex + l.exhausted);
        assert!(l.unsat > 0 && l.cex > 0 && l.max_vars > 0);
    }

    #[test]
    fn a_second_call_that_is_unsatisfiable_keeps_the_item() {
        let mut s = BatSolver::new();
        let x = SLit::pos(s.new_var());
        s.add_clause(&[!x]);
        let (alive, log, out) = retry_one(&mut s, x, true, 1000);
        assert!(alive);
        assert_eq!((log.retries, log.retried, log.dropped), (1, 1, 0));
        assert_eq!(out.drops.by_model, 0);
    }

    #[test]
    fn a_second_call_with_a_model_drops_the_item_as_a_counterexample() {
        let mut s = BatSolver::new();
        let x = SLit::pos(s.new_var());
        let (alive, log, out) = retry_one(&mut s, x, true, 1000);
        assert!(!alive);
        assert_eq!((log.retries, log.sat, log.retried), (1, 1, 0));
        assert_eq!((log.exhausted, out.drops.by_model), (0, 1));
        // Not an item that ran out: `note_drops` logs it as a counterexample.
        assert_eq!(out.exhausted_now, Vec::<usize>::new());
    }

    /// Six pigeons in five holes under the assumption `x`: no call settles it in one conflict.
    fn pigeons(s: &mut BatSolver) -> SLit {
        let x = SLit::pos(s.new_var());
        let p: Vec<Vec<SLit>> = (0..6)
            .map(|_| (0..5).map(|_| SLit::pos(s.new_var())).collect())
            .collect();
        for row in &p {
            let mut c: Vec<SLit> = row.clone();
            c.push(!x);
            s.add_clause(&c);
        }
        for h in 0..5 {
            let hole: Vec<SLit> = p.iter().map(|row| row[h]).collect();
            for (a, &pa) in hole.iter().enumerate() {
                for &pb in &hole[a + 1..] {
                    s.add_clause(&[!pa, !pb]);
                }
            }
        }
        x
    }

    #[test]
    fn a_second_call_that_runs_out_again_drops_the_item() {
        let mut s = BatSolver::new();
        let x = pigeons(&mut s);
        let (alive, log, out) = retry_one(&mut s, x, true, 1);
        assert!(!alive);
        assert_eq!((log.retries, log.exhausted, log.dropped), (1, 1, 1));
        assert_eq!(out.exhausted_now, vec![0]);
    }

    #[test]
    fn a_call_with_no_later_call_gets_no_second_call() {
        let mut s = BatSolver::new();
        let x = SLit::pos(s.new_var());
        s.add_clause(&[!x]);
        let (alive, log, out) = retry_one(&mut s, x, false, 1000);
        assert!(!alive);
        assert_eq!((log.retries, log.exhausted), (0, 1));
        assert_eq!(out.exhausted_now, vec![0]);
    }

    /// A chain `y1 == y2`, `y2 == y3`, ..., `y(n-1) == yn`, `!yn` of `n` hypotheses and the
    /// query `y1`: unsatisfiable under all of them, satisfiable under any `n - 1`. No root of
    /// a hypothesis is in the cone of the query, so the start set is empty.
    fn chain(n: usize, refine: bool) -> (Answer, RoundLog) {
        let (a, log, _) = chain_padded(n, refine, 0);
        (a, log)
    }

    /// [`chain`] in a model with `pad` more nodes that no hypothesis or query reads; also
    /// the nodes the refinement evaluated.
    fn chain_padded(n: usize, refine: bool, pad: usize) -> (Answer, RoundLog, u64) {
        let mut g = Graph::new();
        let y: Vec<G> = (0..n)
            .map(|k| g.leaf(Leaf::Latch(u32::try_from(k).unwrap_or(0))))
            .collect();
        let mut junk = g.leaf(Leaf::In1(0));
        for k in 0..pad {
            let leaf = g.leaf(Leaf::In0(u32::try_from(k).unwrap_or(0)));
            junk = g.and(junk, leaf);
        }
        let mut hyps: Vec<G> = (0..n - 1).map(|k| g.eq(y[k], y[k + 1])).collect();
        hyps.push(y[n - 1] ^ 1);
        let run = Run::new(SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(60),
            rounds: 100,
        });
        let mut hy = Hyps::new(&g.nodes, &hyps);
        if !refine {
            hy = hy.without_refinement();
        }
        let (mut s, mut t, mut log) = (BatSolver::new(), Tseitin::new(), RoundLog::default());
        let sv = t.lit(&g.nodes, &mut s, y[0]);
        hy.assert_inside(&[node(y[0])], &mut t, &mut s);
        let check = StepCheck::Each {
            conflicts: 1000,
            lanes: false,
        };
        let a = hy
            .solve(&run, check, &mut s, &mut t, sv, &mut log)
            .unwrap_or_else(|e| panic!("{e:?}"));
        let _ = junk;
        (a, log, hy.evals)
    }

    #[test]
    fn the_work_of_the_refinement_is_bounded_by_the_cones_not_by_the_model() {
        let n = 8;
        let (a, log, small) = chain_padded(n, true, 0);
        let (b, _, padded) = chain_padded(n, true, 20_000);
        assert!(matches!(a, Answer::Unsat) && matches!(b, Answer::Unsat));
        // The cones of the hypotheses: n leaves, n - 1 equalities of three gates each. Each
        // pass evaluates the cones of the hypotheses not held yet, each node once per model.
        let cones = (n + 3 * (n - 1)) as u64;
        assert!(
            small <= log.refines * cones,
            "{small} > {} * {cones}",
            log.refines
        );
        // 20,000 more nodes in the model change nothing.
        assert_eq!(small, padded);
    }

    #[test]
    fn a_hypothesis_outside_the_cone_of_the_item_keeps_it() {
        let (a, log) = chain(2, true);
        assert!(matches!(a, Answer::Unsat));
        assert_eq!((log.refines, log.calls), (2, 3));
    }

    #[test]
    fn without_the_refinement_that_item_is_dropped_wrongly() {
        let (a, log) = chain(2, false);
        assert!(matches!(a, Answer::Cti));
        assert_eq!((log.refines, log.calls), (0, 1));
    }

    #[test]
    fn the_refinement_ends_and_counts_one_pass_per_hypothesis_added() {
        for n in [3, 8, 40] {
            let (a, log) = chain(n, true);
            assert!(matches!(a, Answer::Unsat), "{n}");
            assert_eq!((log.refines, log.calls), (n as u64, n as u64 + 1), "{n}");
        }
    }

    /// Leaves `a`, `b`, `c`; the violation `a & b`, the hypothesis `b & c` read by nobody.
    fn region_graph() -> (Graph, G, G) {
        let mut g = Graph::new();
        let a = g.leaf(Leaf::Latch(0));
        let b = g.leaf(Leaf::Latch(1));
        let c = g.leaf(Leaf::Latch(2));
        let viol = g.and(a, b);
        let hyp = g.and(b, c);
        (g, viol, hyp)
    }

    #[test]
    fn the_region_leaves_out_a_node_that_only_a_hypothesis_reads() {
        let (g, viol, hyp) = region_graph();
        let r = Region::new(&g, &[viol], &vec![NONE; g.nodes.len()]);
        // The constant, `a`, `b` and the violation: not `c`, not the hypothesis.
        assert_eq!(r.graph.nodes.len(), 4);
        assert_eq!(g.nodes.len(), 6);
        assert_eq!(r.local[node(hyp)], NONE);
        assert_eq!(r.local[node(viol)], 3);
        // The hypothesis cone is inside the region when its root is in a violation cone.
        let r = Region::new(&g, &[viol, hyp], &vec![NONE; g.nodes.len()]);
        assert_eq!(r.graph.nodes.len(), 6);
    }

    #[test]
    fn the_region_takes_the_cone_of_a_guard() {
        let (g, viol, hyp) = region_graph();
        let mut guard = vec![NONE; g.nodes.len()];
        guard[node(viol)] = hyp;
        let r = Region::new(&g, &[viol], &guard);
        assert_eq!(r.graph.nodes.len(), 6);
        assert_eq!(r.lit(hyp ^ 1), (r.local[node(hyp)] << 1) | 1);
    }

    #[test]
    fn a_node_outside_the_region_is_copied_over_the_swept_ones() {
        // A hypothesis `b & c` outside the region, reading `b` of the region. The sweep
        // maps `b` to another literal; the copy must use it.
        let (g, viol, hyp) = region_graph();
        let r = Region::new(&g, &[viol], &vec![NONE; g.nodes.len()]);
        let mut out = Graph::new();
        let mut map = vec![NONE; g.nodes.len()];
        map[0] = G0;
        // The swept copy has `a` and `b` as the same node (a merge), `a & b` is `a`.
        let a = out.leaf(Leaf::Latch(0));
        map[node(lit_of(1))] = a;
        map[node(lit_of(2))] = a;
        map[node(viol)] = a;
        assert_eq!(r.local[node(hyp)], NONE);
        let h = lift(&mut out, &g.nodes, &mut map, hyp);
        // `c` is a new leaf and the hypothesis is `a & c`.
        let GNode::And(x, y) = out.nodes[node(h)] else {
            panic!("not a gate");
        };
        assert_eq!(x.min(y), a);
        assert!(matches!(
            out.nodes[node(x.max(y))],
            GNode::Leaf(Leaf::Latch(2))
        ));
        // Lifting twice gives the same node, a complemented literal its complement.
        assert_eq!(lift(&mut out, &g.nodes, &mut map, hyp), h);
        assert_eq!(lift(&mut out, &g.nodes, &mut map, hyp ^ 1), h ^ 1);
    }

    /// What a logged sweep handed to its sinks.
    struct Logged {
        calls: Vec<SweepCall>,
        ends: Vec<(bool, Vec<GNode>, Vec<ExhaustedPair>)>,
        phases: Vec<crate::induct::PhaseProgress>,
        log: SweepLog,
        out: Vec<GNode>,
        map: Vec<G>,
    }

    /// Sweeps `r` with `limit` conflicts per call (`logged`: with a sink for the log). The
    /// latches alternate between the sides, so that the labels differ.
    fn logged_sweep(r: &Graph, guard: &[G], limit: u64, logged: bool) -> Logged {
        let alternating: Vec<u8> = (0..1100u32).map(|i| 1 + u8::from(i % 2 == 1)).collect();
        logged_sweep_sides(r, guard, limit, logged, &alternating, &[])
    }

    /// [`logged_sweep`] with the side mask of each latch leaf given.
    fn logged_sweep_sides(
        r: &Graph,
        guard: &[G],
        limit: u64,
        logged: bool,
        leaf_sides: &[u8],
        names: &[String],
    ) -> Logged {
        use crate::induct::{Progress, Row, SweepEvent};
        use std::sync::Mutex;
        let calls = Mutex::new(Vec::new());
        let ends = Mutex::new(Vec::new());
        let phases = Mutex::new(Vec::new());
        let sides: Vec<u8> = leaf_sides.to_vec();
        let mut progress = Progress::new(|row| {
            if let Row::Phase(p) = row {
                phases.lock().unwrap().push(*p);
            }
        });
        if logged {
            progress = progress.with_sweep_log(sides, names, |e| match e {
                SweepEvent::Call(c) => calls.lock().unwrap().push((**c).clone()),
                SweepEvent::End(end) => ends.lock().unwrap().push((
                    end.complete,
                    end.nodes.to_vec(),
                    end.pairs.to_vec(),
                )),
            });
        }
        let run = Run::new(SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(600),
            rounds: 100,
        })
        .report_to(Some(&progress));
        let n = r.nodes.len();
        let cache = RefCell::new(SweepCache::new());
        cache.borrow_mut().mode = CacheMode::Off;
        // A pair under a guard is under the x rail of its own gold node: the limit of an item.
        let mut s = Sweep::new(
            r,
            limit,
            limit / 2,
            &vec![None; n],
            guard.to_vec(),
            guard.iter().map(|&e| e != NONE).collect(),
            &cache,
        );
        let table = Arc::new(ScopeTable::new(names));
        let sides_of: Vec<u8> = leaf_sides.to_vec();
        let ls = class_leaf_scopes(&sides_of, &table, |k| k + 1);
        s.enable_log(&run, leaf_sides, Some((table, ls)));
        assert_eq!(s.run(&run), Ok(()));
        s.row(&run, "sweep");
        s.finish_log(&run, true);
        let log = s.log;
        let (out, map) = (
            std::mem::replace(&mut s.out, Graph::new()).nodes,
            s.map.clone(),
        );
        drop(run);
        drop(progress);
        Logged {
            calls: calls.into_inner().unwrap(),
            ends: ends.into_inner().unwrap(),
            phases: phases.into_inner().unwrap(),
            log,
            out,
            map,
        }
    }

    /// The sweeps of the log tests: models with guarded pairs and models with hard classes,
    /// at a limit that some calls reach.
    fn log_models() -> Vec<(Graph, Vec<G>)> {
        let mut v = Vec::new();
        for seed in 0..6 {
            v.push(mixed_model(seed));
        }
        for seed in 1..=3 {
            let g = random_model(seed, 24, 400, 0, 0);
            let n = g.nodes.len();
            v.push((g, vec![NONE; n]));
        }
        v
    }

    #[test]
    fn the_rows_of_the_log_sum_to_the_counts_of_the_sweep() {
        let (mut unsat, mut sat, mut exhausted, mut guarded) = (0, 0, 0, 0);
        let mut labels = std::collections::BTreeSet::new();
        let mut limits = std::collections::BTreeSet::new();
        let (mut merged_fanins, mut biggest) = (0u64, 0u32);
        for (r, g) in log_models() {
            let l = logged_sweep(&r, &g, 2, true);
            let count = |o: &str| l.calls.iter().filter(|c| c.outcome == o).count() as u64;
            let conf = |o: &str| {
                l.calls
                    .iter()
                    .filter(|c| c.outcome == o)
                    .map(|c| c.conflicts)
                    .sum::<u64>()
            };
            assert_eq!(l.calls.len() as u64, l.log.calls);
            assert_eq!(count("unsat"), l.log.unsat);
            assert_eq!(count("sat"), l.log.cex);
            assert_eq!(count("exhausted"), l.log.exhausted);
            assert_eq!(conf("unsat"), l.log.conflicts_unsat);
            assert_eq!(conf("sat"), l.log.conflicts_sat);
            assert_eq!(conf("exhausted"), l.log.conflicts_exhausted);
            assert_eq!(
                l.log.conflicts_unsat + l.log.conflicts_sat + l.log.conflicts_exhausted,
                l.log.conflicts
            );
            // The phase row of the sweep carries the same numbers.
            let row = l.phases.iter().find(|p| p.kind == "sweep").unwrap();
            assert_eq!(
                (row.unsat, row.sat, row.exhausted, row.calls),
                (l.log.unsat, l.log.cex, l.log.exhausted, l.log.calls)
            );
            assert_eq!(
                (
                    row.conflicts_unsat,
                    row.conflicts_sat,
                    row.conflicts_exhausted
                ),
                (
                    l.log.conflicts_unsat,
                    l.log.conflicts_sat,
                    l.log.conflicts_exhausted
                )
            );
            // One end, with the open pairs of the exhausted calls in order.
            assert_eq!(l.ends.len(), 1);
            let (complete, nodes, pairs) = &l.ends[0];
            assert!(*complete);
            assert_eq!(nodes, &l.out);
            assert_eq!(pairs.len() as u64, l.log.exhausted);
            let exhausted_rows: Vec<&SweepCall> = l
                .calls
                .iter()
                .filter(|c| c.outcome == "exhausted")
                .collect();
            for (p, c) in pairs.iter().zip(exhausted_rows) {
                assert_eq!((p.node, p.head, p.conflicts), (c.node, c.head, c.conflicts));
                assert_eq!(p.vars, c.vars);
                // The limit of its own call: a class call has the limit of the sweep, a guarded
                // call here (under an own rail) the limit of an item, half of it.
                assert_eq!(p.limit, if p.kind == 0 { 2 } else { 1 });
                limits.insert((p.kind, p.limit));
            }
            unsat += l.log.unsat;
            sat += l.log.cex;
            exhausted += l.log.exhausted;
            guarded += l.calls.iter().filter(|c| c.kind == "guarded").count();
            for c in &l.calls {
                labels.insert(c.sides);
                assert!(c.fanins_merged <= 2 && c.cone_own <= CONE_CAP);
                merged_fanins += u64::from(c.fanins_merged);
                biggest = biggest.max(c.cone_own.max(c.cone_target));
            }
        }
        assert!(
            unsat > 0 && sat > 0 && exhausted > 0 && guarded > 0,
            "{unsat} {sat} {exhausted} {guarded}"
        );
        assert!(labels.len() >= 2, "{labels:?}");
        assert!(
            limits.contains(&(0, 2)) && limits.contains(&(1, 1)),
            "{limits:?}"
        );
        assert!(
            merged_fanins > 0 && biggest > 2,
            "{merged_fanins} {biggest}"
        );
    }

    #[test]
    fn the_log_changes_nothing_the_sweep_makes() {
        for (r, g) in log_models() {
            let a = logged_sweep(&r, &g, 2, true);
            let b = logged_sweep(&r, &g, 2, false);
            assert!(b.calls.is_empty() && b.ends.is_empty());
            assert_eq!(a.out, b.out);
            assert_eq!(a.map, b.map);
            assert_eq!(
                (
                    a.log.calls,
                    a.log.merges,
                    a.log.cex,
                    a.log.conflicts,
                    a.log.guarded
                ),
                (
                    b.log.calls,
                    b.log.merges,
                    b.log.cex,
                    b.log.conflicts,
                    b.log.guarded
                )
            );
        }
    }

    /// The fresh-solver rule, written out without the probe.
    fn direct(nodes: &[GNode], p: &ExhaustedPair, limit: u64) -> (&'static str, u64) {
        let mut s = BatSolver::new();
        let mut enc = Tseitin::new();
        let (sx, sy) = (enc.lit(nodes, &mut s, p.x), enc.lit(nodes, &mut s, p.y));
        let d = SLit::pos(s.new_var());
        s.add_clause(&[!d, sx, sy]);
        s.add_clause(&[!d, !sx, !sy]);
        let mut assume = vec![d];
        if p.e != NONE {
            let se = enc.lit(nodes, &mut s, p.e);
            assume.push(!se);
        }
        let r = s.solve(
            &assume,
            sc_sat::Budget::conflicts(limit),
            &sc_kernel::Job::new(None),
        );
        let name = match r {
            Ok(SatResult::Unsat(_)) => "unsat",
            Ok(SatResult::Sat(_)) => "sat",
            _ => "exhausted",
        };
        (name, s.stats().conflicts)
    }

    #[test]
    fn the_probe_solves_each_open_pair_in_a_fresh_solver() {
        use crate::induct::{SweepEnd, parse_dump, probe, write_dump};
        let (mut pairs_seen, mut resolved) = (0, 0);
        for (r, g) in log_models() {
            let l = logged_sweep(&r, &g, 2, true);
            let (_, nodes, pairs) = &l.ends[0];
            let end = SweepEnd {
                loop_no: 1,
                round: 1,
                reset: false,
                complete: true,
                limit: 2,
                item_conflicts: 2,
                nodes,
                pairs,
            };
            let mut bytes = Vec::new();
            write_dump(&end, &mut bytes).unwrap();
            let dump = parse_dump(&bytes).unwrap();
            assert_eq!(&dump.pairs, pairs);
            let limits = [1, 2, 50, 100_000];
            let rows = probe(&dump, &limits);
            assert_eq!(rows.len(), pairs.len() * limits.len());
            for (k, row) in rows.iter().enumerate() {
                let (p, limit) = (&pairs[k / limits.len()], limits[k % limits.len()]);
                assert_eq!((row.pair as usize, row.limit), (k / limits.len(), limit));
                assert_eq!(row.real_conflicts, p.conflicts);
                // The rule: the answer of a new solver with that limit.
                assert_eq!((row.outcome, row.conflicts), direct(nodes, p, limit), "{k}");
                if limit == 100_000 {
                    assert_ne!(row.outcome, "exhausted", "{k}");
                    resolved += 1;
                }
            }
            pairs_seen += pairs.len();
            // The rows are the same at any thread count.
            for threads in [1, 2, 8] {
                let again = sc_kernel::run_at(threads, || probe(&dump, &limits)).unwrap();
                assert_eq!(again, rows, "{threads} threads");
            }
        }
        assert!(
            pairs_seen > 0 && resolved == pairs_seen,
            "{pairs_seen} {resolved}"
        );
    }

    #[test]
    fn the_region_of_a_call_counts_the_latches_both_cones_read_per_scope_and_side() {
        // Gold latches 0 and 1 are in `top.a`, gold 2 in `top.b`, impl 3 in `top.c`.
        let names: Vec<String> = [
            "top.a.r0_reg",
            "top.a.r1_reg[3]",
            "top.b.r2_reg",
            "top.c.r3_reg",
        ]
        .map(String::from)
        .to_vec();
        let sides = [1u8, 1, 1, 2];
        let mut g = Graph::new();
        let l: Vec<G> = (0..4).map(|i| g.leaf(Leaf::Latch(i))).collect();
        // Functions of `l0 & l1` that read one more latch each, built so that no bare
        // `l0 & l1` is a node: the first node of the class is the head of the later calls.
        let with = |g: &mut Graph, m: G| {
            let or = g.and(l[0] ^ 1, m ^ 1) ^ 1;
            let inner = g.and(l[1], or);
            node(g.and(l[0], inner))
        };
        let head = with(&mut g, l[2]);
        let across = with(&mut g, l[3]);
        assert!(head < across);
        // Two functions of `l0 & !l1`, over latches of `top.a` only.
        let or = g.and(l[0] ^ 1, l[1]) ^ 1;
        let (ia, ib) = (g.and(l[1] ^ 1, or), g.and(l[0], or));
        let _ = (g.and(l[0], ia), g.and(l[1] ^ 1, ib));
        let guard = vec![NONE; g.nodes.len()];
        let log = logged_sweep_sides(&g, &guard, 1000, true, &sides, &names);
        let region_of = |later: usize| -> String {
            log.calls
                .iter()
                .find(|c| c.node as usize == later)
                .unwrap_or_else(|| panic!("no call for node {later}: {:?}", log.calls))
                .region
                .clone()
        };
        // The cone of the node reads latches 0, 1 and 3 and the one of its head 0, 1 and 2:
        // four latches once each: two in `top.a`, one in `top.b` (gold), one in `top.c` (impl).
        assert_eq!(
            region_of(across),
            "gold:top.a=2,top.b=1;n=3|impl:top.c=1;n=1"
        );
        // The calls of the nodes that are equal to the leaf of latch 0 read `top.a` only, and
        // only gold latches.
        assert!(
            log.calls
                .iter()
                .any(|c| c.region == "gold:top.a=2;n=2|impl:-")
        );
    }

    #[test]
    fn a_region_label_has_the_forms_of_its_column() {
        let names: Vec<String> = [
            "a.b.c.r_reg",
            "a.b.d.r_reg",
            "a.x_reg",
            "y_reg",
            "a.z.r_reg",
        ]
        .map(String::from)
        .to_vec();
        let t = ScopeTable::new(&names);
        let d = |i: u32| t.at_depth(t.latch(i), REGION_DEPTH);
        // Deep scopes are cut to two segments; shallow ones stay; the top is `<top>`.
        let (ab, a, top, az) = (d(0), d(2), d(3), d(4));
        assert_eq!(d(1), ab);
        assert_ne!(ab, a);
        assert_ne!(az, ab);
        // No leaf on a side: `-`.
        assert_eq!(t.label([&[], &[]]), "gold:-|impl:-");
        // Counts in order, ties by name, at most three scopes, the total over all of them.
        assert_eq!(
            t.label([&[(ab, 5), (a, 5), (top, 2), (az, 1)], &[(top, 4)]]),
            "gold:a=5,a.b=5,<top>=2;n=13|impl:<top>=4;n=4"
        );
    }

    #[test]
    fn a_merged_latch_class_has_the_sides_of_all_its_members() {
        use crate::induct::SweepCall;
        // Latches 0 (gold) and 1 (impl) are one class, the leaf `Latch(0)`; 2 is gold, 3 impl.
        let sides = [1u8, 2, 1, 2];
        let mut classes = Classes::new(4);
        assert!(classes.union(1, 2, false));
        let leaf_sides = class_leaf_sides(&sides, |k| classes.find(k + 1).0);
        assert_eq!(leaf_sides, vec![3, 0, 1, 2]);
        // Three pairs of equal functions of different structure over the merged leaf, over a
        // gold latch and over an impl latch.
        let mut g = Graph::new();
        let (l, gl, il) = (
            g.leaf(Leaf::Latch(0)),
            g.leaf(Leaf::Latch(2)),
            g.leaf(Leaf::Latch(3)),
        );
        let (x, y) = (g.leaf(Leaf::In0(0)), g.leaf(Leaf::In0(1)));
        let pair = |g: &mut Graph, a: G| {
            let (xa, ay) = (g.and(a, x), g.and(x, y));
            let first = g.and(xa, y);
            let second = g.and(a, ay);
            (node(first), node(second))
        };
        let merged = pair(&mut g, l);
        let gold = pair(&mut g, gl);
        let imp = pair(&mut g, il);
        let guard = vec![NONE; g.nodes.len()];
        let l = logged_sweep_sides(&g, &guard, 1000, true, &leaf_sides, &[]);
        let row_of = |later: usize| -> SweepCall {
            l.calls
                .iter()
                .find(|c| c.node as usize == later)
                .unwrap_or_else(|| panic!("no call for node {later}: {:?}", l.calls))
                .clone()
        };
        assert_eq!(row_of(merged.1).sides, "gold-impl");
        assert_eq!(row_of(gold.1).sides, "gold-gold");
        assert_eq!(row_of(imp.1).sides, "impl-impl");
        // A node that is 0 without being the constant joins the class of the constant, whose
        // head is node 0: its own label, not `mixed`.
        let mut g = Graph::new();
        let (a, b) = (g.leaf(Leaf::Latch(0)), g.leaf(Leaf::Latch(2)));
        let (ab, nab) = (g.and(a, b), g.and(a ^ 1, b));
        let zero = g.and(ab, nab);
        assert_ne!(zero, G0, "the strash does not see it");
        let guard = vec![NONE; g.nodes.len()];
        let l = logged_sweep_sides(&g, &guard, 1000, true, &leaf_sides, &[]);
        let c = l
            .calls
            .iter()
            .find(|c| c.node as usize == node(zero))
            .unwrap();
        assert_eq!((c.head, c.sides, c.outcome), (0, "const", "unsat"));
    }
}
