//! Cut-based balancing of the whole body: a port of mockturtle `balancing` with the SOP
//! rebalancing function.
//!
//! Sources, all in repository `lsils/mockturtle` at commit
//! `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`:
//!
//! - `include/mockturtle/algorithms/balancing.hpp`, `detail::balancing_impl::run`: the dynamic
//!   program over the cuts of every node in topological order. A node keeps the candidate with
//!   the earliest arrival time, then the smallest size, the first of the cuts of the list on a
//!   tie; a cut of one leaf and a cut whose function is the constant 0 are skipped.
//! - `include/mockturtle/algorithms/balancing/sop_balancing.hpp`, `sop_rebalancing::operator()`,
//!   `create_function`, `balanced_tree` and `create_sop_form` (`both_phases_` off, as `balancing`
//!   leaves it): the function of a cut as a sum of products (`kitty::isop`), each product a
//!   balanced tree of AND gates over the arrival times of its literals, the products a balanced
//!   tree of OR gates. The two earliest items of the `std::priority_queue` of
//!   `balancing/utils.hpp` (`arrival_time_queue`, `arrival_time_compare`) are paired first; the
//!   queue is the heap of `libstdc++` (`push_heap`, `pop_heap`), written out in `Queue`, so a
//!   tie of two levels is broken as the source breaks it and the network is the same node for
//!   node.
//! - `include/mockturtle/algorithms/cut_enumeration.hpp` and `utils/cuts.hpp`: the cuts are
//!   [`crate::cut::CutStore`] in [`crate::cut::CutOrder::Mockturtle`] (25 cuts, no truth table
//!   minimisation, the defaults of `cut_enumeration_params`: 4 leaves, 25 cuts; `balancing_params`
//!   does not change them, and the example of `balancing` uses 6 leaves, which `MtBalanceParams`
//!   can ask for). The ISOP is
//!   [`crate::isop::isop`] (kitty `isop.hpp`, the same recursion).
//!
//! The cost of a candidate (its level and its size) is computed from the arrival times and the
//! shape of the trees alone, so the dynamic program never needs the network that mockturtle
//! builds as it goes: the candidates that lose are never made, and the network that is left
//! after `cleanup_dangling` is the one that is made here from the winners that the outputs reach.
//!
//! The body is the stored Bit IR. Departures, each stated:
//! - An XOR row is not a gate of the cuts (the AND view): it is a leaf, with the arrival
//!   `1 + max` of its operands, and it is copied over the images of its operands, as
//!   [`crate::balance`] does. The ESOP rebalancing (`esop_balancing.hpp`, `exorcism`) is not
//!   ported; the SOP form is the one the recorded rows of an AIG use.
//! - Regions: a cut never crosses a region tag (`CutStore`), the gates made take the tag and the
//!   origin of their root, a frozen gate and a node a role holds are leaves of the cuts of their
//!   readers; a frozen gate is copied over the images of its operands and is no root of a cut,
//!   and a pinned node is a root and keeps its role (moved to its image).
//! - A node whose function is the constant 0 over every non-trivial cut (no gate of a hashed
//!   network is one) becomes the constant 0 at level 0. In the source no candidate is accepted
//!   for it, so `best` stays `{ {}, UINT32_MAX }`: the signal of node 0, which is the constant 0
//!   too, at the arrival time `UINT32_MAX`, which every reader of the node would carry. A node
//!   for which the rule of roles refuses every candidate (see below) is copied over the images
//!   of its operands.
//! - The rule of roles of `dec::may_take_over` applies to a candidate that is a bare leaf: a
//!   pinned root does not take a leaf of another region tag, and no root takes a frozen leaf. The
//!   candidate is skipped and the next cut is tried.
//! - `only_on_critical_path` is not ported (its default is off); `progress` and `verbose` are
//!   not.
//!
//! Parallel by level: the nodes of one level read only the results of lower levels, so the cuts
//! and the candidates of a level are made in tasks of [`CHUNK`] nodes, and each task writes the
//! slots of its own nodes (a `OnceLock` or an atomic for each node: no result is stored by a
//! serial step, and the result does not depend on the order in which the tasks finish). The
//! cuts are made by [`crate::cut::CutStore::compute_set_by`], read only. The levels that group
//! the gates are computed here from the operands ([`crate::balance::levels`], one linear walk),
//! never read from the session. The serial parts are that walk and the replay of the winners
//! that the outputs reach through the hashed creation of the one body
//! ([`Edit::begin_rebuild`]): the rebuild makes the nodes in order (a gate takes the node of an
//! equal gate made before it), and it is linear in the result, one hashed gate for each gate.
//!
//! Memory: for each node one cut set (at most 25 cuts of 56 bytes), one plan (the gates of its
//! winner and six leaves), a level and a slot of the image, plus for each task of [`CHUNK`]
//! nodes one cache of covers by function and the heaps of one candidate, sized by a cut of at
//! most 6 leaves.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use sc_api::diag::Diagnostic;

use crate::algo::{AigOps, Edit};
use crate::cut::{Cut, CutOrder, CutParams, CutStore};
use crate::dec::may_take_over;
use crate::isop::isop;
use crate::net::{Gate, Kind};
use crate::network::{LocalLit, Network};
use crate::storage::{Obj, Prov, Storage};
use crate::tt::Tt;

/// The nodes of one task of the dynamic program. A constant, not the thread count, so the tasks
/// (and the result) are the same at any number of threads.
pub const CHUNK: usize = 32;

/// The most gates of one candidate: a cover of a function of 6 variables has at most 32 cubes of
/// 6 literals (and gates 5 each) and 31 gates of the sum.
const MAX_OPS: usize = 32 * 5 + 31;

/// The parameters of [`mt_balance_in`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MtBalanceParams {
    /// The most leaves of a cut (`cut_enumeration_ps.cut_size`), 2 to 6.
    pub cut_size: u8,
    /// The most cuts of a node (`cut_enumeration_ps.cut_limit`), at least 2.
    pub cut_limit: usize,
}

impl Default for MtBalanceParams {
    /// The defaults of `cut_enumeration_params`: 4 leaves and 25 cuts (`balancing_params` does not
    /// change them; the example of `balancing` and the `sop-balance` driver use 6 leaves).
    fn default() -> MtBalanceParams {
        MtBalanceParams {
            cut_size: 4,
            cut_limit: 25,
        }
    }
}

/// What a run did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MtBalanceStats {
    /// The nodes the program decided (rebalanced gates, XOR rows and frozen gates).
    pub nodes: u64,
    /// The cuts whose candidate was made.
    pub cuts: u64,
    /// The levels of the body (the waves of the program).
    pub levels: u32,
}

/// A signal of a candidate: the constant (id 0), a leaf of the cut (ids 1 to 6) or a gate of the
/// candidate (ids 7 up), with the complement in the low bit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Sig(u32);

impl Sig {
    const FALSE: Sig = Sig(0);
    const TRUE: Sig = Sig(1);
    const FIRST_OP: u32 = 7;

    fn leaf(i: usize) -> Sig {
        Sig((u32::try_from(i).unwrap_or(0) + 1) << 1)
    }
    fn op(j: usize) -> Sig {
        Sig((u32::try_from(j).unwrap_or(0) + Sig::FIRST_OP) << 1)
    }
    fn not(self) -> Sig {
        Sig(self.0 ^ 1)
    }
    fn not_if(self, c: bool) -> Sig {
        Sig(self.0 ^ u32::from(c))
    }
    fn id(self) -> u32 {
        self.0 >> 1
    }
    fn is_compl(self) -> bool {
        self.0 & 1 == 1
    }
}

/// `std::priority_queue<arrival_time_pair, vector, arrival_time_compare>` of `libstdc++`: a
/// binary heap whose top is the lowest level, with the sift of `std::push_heap` and
/// `std::pop_heap` (`__push_heap`, `__adjust_heap`), so that equal levels leave in the order of
/// the source.
#[derive(Default)]
struct Queue {
    v: Vec<(Sig, u32)>,
}

impl Queue {
    fn len(&self) -> usize {
        self.v.len()
    }

    /// `arrival_time_compare( a, b )`: `a` is below `b` in the heap when its level is higher.
    fn below(a: (Sig, u32), b: (Sig, u32)) -> bool {
        a.1 > b.1
    }

    fn push(&mut self, value: (Sig, u32)) {
        self.v.push(value);
        let mut hole = self.v.len() - 1;
        while hole > 0 {
            let parent = (hole - 1) / 2;
            if Queue::below(self.v[parent], value) {
                self.v[hole] = self.v[parent];
                hole = parent;
            } else {
                break;
            }
        }
        self.v[hole] = value;
    }

    fn top(&self) -> (Sig, u32) {
        self.v[0]
    }

    fn pop(&mut self) -> (Sig, u32) {
        let top = self.v[0];
        let Some(value) = self.v.pop() else {
            return top;
        };
        let len = self.v.len();
        if len == 0 {
            return top;
        }
        // `__adjust_heap( first, 0, len, value )`
        let mut hole = 0usize;
        let mut second = 0usize;
        while second < (len - 1) / 2 {
            second = 2 * (second + 1);
            if Queue::below(self.v[second], self.v[second - 1]) {
                second -= 1;
            }
            self.v[hole] = self.v[second];
            hole = second;
        }
        if len.is_multiple_of(2) && second == (len - 2) / 2 {
            second = 2 * (second + 1);
            self.v[hole] = self.v[second - 1];
            hole = second - 1;
        }
        while hole > 0 {
            let parent = (hole - 1) / 2;
            if Queue::below(self.v[parent], value) {
                self.v[hole] = self.v[parent];
                hole = parent;
            } else {
                break;
            }
        }
        self.v[hole] = value;
        top
    }
}

/// The scratch of one task: the heaps and the gates of the candidate that is made, and the
/// covers it has computed (a lookup table, never walked).
#[derive(Default)]
struct Work {
    ops: Vec<[Sig; 2]>,
    products: Queue,
    terms: Queue,
    covers: BTreeMap<(u64, u8), Vec<u32>>,
}

/// A candidate of a cut: its level, its size and its output signal; its gates are in `Work::ops`.
#[derive(Copy, Clone, Debug)]
struct Cand {
    level: u32,
    size: u32,
    out: Sig,
}

impl Work {
    /// `kitty::isop( func )` of a table of `n` variables, kept by table.
    fn cover(&mut self, tt: u64, n: u8) -> &[u32] {
        self.covers.entry((tt, n)).or_insert_with(|| {
            // the cover of a table of at most 6 variables is far inside the memory limit of the
            // recursion (`KIT_ISOP_MEM_LIMIT`), which is the only way `isop` gives no cover
            #[allow(clippy::expect_used, reason = "see the comment above")]
            isop(&Tt::from_u64(n, tt), false)
                .expect("a table of 6 variables has a cover within the limit")
                .cubes
        })
    }

    /// `sop_rebalancing::operator()` without the network: the level and the size of the
    /// candidate for the function `tt` of `n` leaves that arrive at `arrival`, and its gates in
    /// `self.ops`.
    fn candidate(&mut self, tt: u64, n: u8, arrival: &[u32]) -> Cand {
        let cubes: Vec<u32> = self.cover(tt, n).to_vec();
        self.ops.clear();
        self.terms.v.clear();
        let mut size = 0u32;
        for &cube in &cubes {
            self.products.v.clear();
            for (i, &at) in arrival.iter().enumerate().take(usize::from(n)) {
                let neg = (cube >> (2 * i)) & 1 == 1;
                let pos = (cube >> (2 * i + 1)) & 1 == 1;
                if neg || pos {
                    self.products.push((Sig::leaf(i).not_if(!pos), at));
                }
            }
            if self.products.len() > 0 {
                size += u32::try_from(self.products.len()).unwrap_or(0) - 1;
            }
            let term = self.balanced(true);
            self.terms.push(term);
        }
        if self.terms.len() > 0 {
            size += u32::try_from(self.terms.len()).unwrap_or(0) - 1;
        }
        let (out, level) = self.balanced(false);
        debug_assert!(self.ops.len() <= MAX_OPS);
        Cand { level, size, out }
    }

    /// `balanced_tree`: the products (`and`) or the terms (`or`) paired two earliest first, the
    /// top of the queue at the end.
    fn balanced(&mut self, and: bool) -> (Sig, u32) {
        let Work {
            ops,
            products,
            terms,
            ..
        } = self;
        let q = if and { products } else { terms };
        if q.len() == 0 {
            return (Sig::TRUE, 0);
        }
        while q.len() > 1 {
            let (s1, l1) = q.pop();
            let (s2, l2) = q.pop();
            let s = if and {
                ops.push([s1, s2]);
                Sig::op(ops.len() - 1)
            } else {
                // `create_or( a, b )` is `!( !a & !b )`
                ops.push([s1.not(), s2.not()]);
                Sig::op(ops.len() - 1).not()
            };
            q.push((s, l1.max(l2) + 1));
        }
        q.top()
    }
}

/// The network the cuts are made on: the session with the nodes a role holds as barriers, so no
/// cut goes through one.
struct Barriers<'a, S: Storage> {
    s: &'a S,
    pins: &'a [u32],
}

impl<S: Storage> Network for Barriers<'_, S> {
    fn num_inputs(&self) -> u32 {
        Network::num_inputs(self.s)
    }
    fn num_ids(&self) -> u32 {
        self.s.num_ids()
    }
    fn gate_of(&self, node: u32) -> Option<Gate> {
        self.s.gate_of(node)
    }
    fn num_outputs(&self) -> u32 {
        self.s.num_outputs()
    }
    fn output(&self, k: u32) -> LocalLit {
        self.s.output(k)
    }
    fn cut_gate(&self, node: u32) -> Option<(Kind, [LocalLit; 2])> {
        self.s.cut_gate(node)
    }
    fn cut_tag(&self, node: u32) -> u32 {
        self.s.cut_tag(node)
    }
    fn cut_barrier(&self, node: u32) -> bool {
        self.s.cut_barrier(node) || self.pins.binary_search(&node).is_ok()
    }
}

/// How a node is made again.
enum NodePlan {
    /// A rebalanced AND gate: the winner of its cuts, as the gates over its leaves.
    Cut {
        leaves: [u32; 6],
        len: u8,
        ops: Box<[[Sig; 2]]>,
        out: Sig,
    },
    /// An XOR row, a frozen gate, or a gate that no cut can rebuild (every candidate refused by
    /// the rule of roles): copied over the images of its operands.
    Copy,
}

/// The results of the dynamic program, one slot for each node. A task writes the slots of its own
/// nodes only (a `OnceLock` or an atomic, so no lock is held and no result is written twice), and
/// a later level reads them after the join of the level before it.
struct State {
    sets: Vec<OnceLock<Vec<Cut>>>,
    lvl: Vec<AtomicU32>,
    plans: Vec<OnceLock<NodePlan>>,
}

impl State {
    fn new(n: usize) -> State {
        State {
            sets: (0..n).map(|_| OnceLock::new()).collect(),
            lvl: (0..n).map(|_| AtomicU32::new(0)).collect(),
            plans: (0..n).map(|_| OnceLock::new()).collect(),
        }
    }
    fn level(&self, node: u32) -> u32 {
        self.lvl[node as usize].load(Ordering::Relaxed)
    }
    fn set_of(&self, node: u32) -> Option<&[Cut]> {
        self.sets[node as usize].get().map(Vec::as_slice)
    }
}

/// One node of the dynamic program: reads the levels and the cut sets of the lower levels and
/// writes the slots `at` (the node itself, in order; the fault `mt_balance_results_unordered`
/// names another). Returns the number of candidates made.
fn decide<S: Storage>(
    net: &Barriers<'_, S>,
    cuts: &CutStore,
    st: &State,
    work: &mut Work,
    node: u32,
    at: u32,
) -> u32 {
    let s = net.s;
    let faults = s.aux().faults;
    let Some(g) = s.gate_of(node) else {
        return 0;
    };
    let slot = at as usize;
    let copied = 1 + g
        .fanins
        .iter()
        .map(|l| st.level(l.node()))
        .max()
        .unwrap_or(0);
    if g.kind != Kind::And {
        st.lvl[slot].store(copied, Ordering::Relaxed);
        let _ = st.plans[slot].set(NodePlan::Copy);
        return 0;
    }
    let set = cuts.compute_set_by(net, node, |n| st.set_of(n));
    if s.frozen(node) {
        // copied, never a root; its cuts are made so that its readers see it as the cuts of a
        // gate (they stop at it, as `cut_barrier` says)
        st.lvl[slot].store(copied, Ordering::Relaxed);
        let _ = st.plans[slot].set(NodePlan::Copy);
        if let Some((list, _)) = set {
            let _ = st.sets[slot].set(list);
        }
        return 0;
    }
    let mut best: Option<(Cand, Vec<[Sig; 2]>, Cut)> = None;
    let (mut tried, mut non_trivial, mut zero) = (0u32, 0u32, 0u32);
    if let Some((list, _)) = &set {
        for cut in list {
            let n = u8::try_from(cut.num_leaves()).unwrap_or(0);
            if cut.num_leaves() == 1 {
                continue;
            }
            non_trivial += 1;
            let mask = if n >= 6 {
                u64::MAX
            } else {
                (1u64 << (1u32 << n)) - 1
            };
            if cut.truth() & mask == 0 {
                zero += 1;
                continue;
            }
            let arrival: Vec<u32> = cut.leaves().iter().map(|&l| st.level(l)).collect();
            let cand = work.candidate(cut.truth() & mask, n, &arrival);
            // a root does not take a leaf that the rule of roles keeps from it (a pinned node
            // takes no leaf of another region, nothing takes a frozen leaf): `dec::may_take_over`
            if (1..=6).contains(&cand.out.id())
                && !may_take_over(s, node, cut.leaves()[(cand.out.id() - 1) as usize])
            {
                continue;
            }
            tried += 1;
            let wins = match &best {
                None => true,
                Some((b, _, _)) if faults.mt_balance_keeps_worse => {
                    cand.level > b.level || (cand.level == b.level && cand.size > b.size)
                }
                Some((b, _, _)) => {
                    cand.level < b.level || (cand.level == b.level && cand.size < b.size)
                }
            };
            if wins {
                best = Some((cand, work.ops.clone(), *cut));
            }
        }
    }
    let (level, plan) = match best {
        Some((cand, ops, cut)) => {
            let mut leaves = [0u32; 6];
            leaves[..cut.num_leaves()].copy_from_slice(cut.leaves());
            (
                cand.level,
                NodePlan::Cut {
                    leaves,
                    len: u8::try_from(cut.num_leaves()).unwrap_or(0),
                    ops: ops.into_boxed_slice(),
                    out: cand.out,
                },
            )
        }
        // every non-trivial cut is the constant 0, so the node is
        None if non_trivial > 0 && zero == non_trivial => (
            0,
            NodePlan::Cut {
                leaves: [0; 6],
                len: 0,
                ops: Box::default(),
                out: Sig::FALSE,
            },
        ),
        // no candidate is allowed (the rule of roles), or the gate has no cut: copy it
        None => (copied, NodePlan::Copy),
    };
    st.lvl[slot].store(level, Ordering::Relaxed);
    let _ = st.plans[slot].set(plan);
    if let Some((list, _)) = set {
        let _ = st.sets[slot].set(list);
    }
    tried
}

/// The nodes of the body by level: the gates (AND and XOR) that are live, grouped by the level
/// that [`crate::balance::levels`] computes from the fanins (one linear walk; the levels of the
/// session are not read, so the pass has no precondition on them).
fn by_level<S: Storage>(s: &S) -> Vec<Vec<u32>> {
    let gl = crate::balance::levels(s);
    let mut levels: Vec<Vec<u32>> = Vec::new();
    for id in 1..s.num_ids() {
        if s.gate_of(id).is_some() {
            let l = gl[id as usize] as usize;
            if levels.len() <= l {
                levels.resize_with(l + 1, Vec::new);
            }
            levels[l].push(id);
        }
    }
    levels
}

/// The balancing of mockturtle on the whole body of a session: the dynamic program over the cuts
/// of every gate, by level in parallel, then the network is made again from the outputs and the
/// nodes a role holds ([`Edit::begin_rebuild`]).
///
/// # Errors
/// The error of the parallel map (none is raised by the program itself).
///
/// # Panics
/// When `params` has a cut size outside 2 to 6 or fewer than 2 cuts.
pub fn mt_balance_in<S: Storage + Sync>(
    s: &mut S,
    params: MtBalanceParams,
) -> Result<MtBalanceStats, Diagnostic> {
    assert!((2..=6).contains(&params.cut_size) && params.cut_limit >= 2);
    // `Abc_AigCleanup`: the gates nothing reads go, so every gate is in a cone that is made
    s.cleanup();
    let faults = s.aux().faults;
    let pins: Vec<u32> = s
        .pinned_nodes()
        .into_iter()
        .filter(|&p| s.is_live(p))
        .collect();
    let mut barrier_pins = if faults.balance_pins_not_boundary {
        Vec::new()
    } else {
        pins.clone()
    };
    barrier_pins.sort_unstable();
    let mut stats = MtBalanceStats::default();
    let st = State::new(s.num_ids() as usize);
    {
        let groups = by_level(&*s);
        stats.levels = u32::try_from(groups.len()).unwrap_or(u32::MAX);
        // holds the parameters of the cut computation; the sets are in `st`
        let cuts = CutStore::new(CutParams {
            k: params.cut_size,
            limit: params.cut_limit,
            order: CutOrder::Mockturtle,
        });
        for id in 0..s.num_ids() {
            match s.obj(id) {
                // the constant has the empty cut; an input, and an XOR row, which is an input of
                // the AND view, the cut of itself
                Obj::Const => {
                    let _ = st.sets[id as usize].set(vec![Cut::zero()]);
                }
                Obj::Input => {
                    let _ = st.sets[id as usize].set(vec![Cut::unit(id)]);
                }
                _ => {}
            }
        }
        let net = Barriers {
            s: &*s,
            pins: &barrier_pins,
        };
        for ids in &groups {
            let chunks: Vec<&[u32]> = ids.chunks(CHUNK).collect();
            let done = sc_kernel::try_map(&chunks, |_, chunk| {
                let mut work = Work::default();
                let mut tried = 0u64;
                for (k, &node) in chunk.iter().enumerate() {
                    // the fault stores the results of the chunk in the reverse order
                    let at = if faults.mt_balance_results_unordered {
                        chunk[chunk.len() - 1 - k]
                    } else {
                        node
                    };
                    tried += u64::from(decide(&net, &cuts, &st, &mut work, node, at));
                }
                Ok((chunk.len() as u64, tried))
            })?;
            for (nodes, tried) in done {
                stats.nodes += nodes;
                stats.cuts += tried;
            }
        }
    }
    replay(s, &pins, &st);
    Ok(stats)
}

/// The network made again from the outputs and then the pinned nodes in pin order: each node
/// reached is made from the images of its leaves, in the order of a depth-first walk. Serial,
/// because the rebuild makes the nodes of the one body in order (a gate takes the node of an
/// equal gate made before it); it makes one hashed gate for each gate of the result and reads
/// each plan once, so it is linear in the result.
fn replay<S: Storage>(s: &mut S, pins: &[u32], st: &State) {
    let faults = s.aux().faults;
    let outs: Vec<LocalLit> = (0..s.num_outputs()).map(|k| s.output(k)).collect();
    let n = s.num_ids() as usize;
    let first = s.begin_rebuild();
    let mut image: Vec<Option<LocalLit>> = vec![None; n];
    image[0] = Some(LocalLit::FALSE);
    for i in 0..Network::num_inputs(&*s) {
        image[s.input_node(i) as usize] = Some(s.input(i));
    }
    let mut roots: Vec<u32> = outs.iter().map(|o| o.node()).collect();
    if !faults.rebuild_pins_not_roots {
        roots.extend_from_slice(pins);
    }
    let mut made: Vec<LocalLit> = Vec::new();
    for root in roots {
        let mut stack = vec![root];
        while let Some(&node) = stack.last() {
            if image[node as usize].is_some() {
                stack.pop();
                continue;
            }
            let plan = st.plans[node as usize].get();
            let fanins = match plan {
                Some(NodePlan::Cut { leaves, len, .. }) => leaves[..usize::from(*len)].to_vec(),
                _ => s
                    .gate_of(node)
                    .map(|g| g.fanins.iter().map(|l| l.node()).collect())
                    .unwrap_or_default(),
            };
            let todo: Vec<u32> = fanins
                .iter()
                .copied()
                .filter(|&c| image[c as usize].is_none())
                .collect();
            if !todo.is_empty() {
                // the first leaf is made first, as the walk of `balance` does
                stack.extend(todo.into_iter().rev());
                continue;
            }
            stack.pop();
            let prov = if faults.rebuild_tag_lost {
                Prov::default()
            } else {
                s.prov(node)
            };
            let lit = match plan {
                Some(NodePlan::Cut {
                    leaves,
                    len,
                    ops,
                    out,
                }) => {
                    let leaf: Vec<LocalLit> = leaves[..usize::from(*len)]
                        .iter()
                        .map(|&l| image[l as usize].unwrap_or(LocalLit::FALSE))
                        .collect();
                    made.clear();
                    let resolve = |sig: Sig, made: &[LocalLit]| -> LocalLit {
                        let id = sig.id();
                        let base = match id {
                            0 => LocalLit::FALSE,
                            1..=6 => leaf[(id - 1) as usize],
                            _ => made[(id - Sig::FIRST_OP) as usize],
                        };
                        base.not_if(sig.is_compl())
                    };
                    for &[a, b] in ops {
                        let (a, b) = (resolve(a, &made), resolve(b, &made));
                        made.push(s.and_prov(a, b, prov));
                    }
                    resolve(*out, &made)
                }
                _ => match s.gate_of(node) {
                    Some(g) => {
                        let [a, b] = g.fanins.map(|l| {
                            image[l.node() as usize]
                                .unwrap_or(LocalLit::FALSE)
                                .not_if(l.is_compl())
                        });
                        match g.kind {
                            Kind::And => s.and_prov(a, b, prov),
                            Kind::Xor => s.xor_prov(a, b, prov),
                        }
                    }
                    None => LocalLit::new(node, false),
                },
            };
            image[node as usize] = Some(lit);
        }
    }
    s.finish_rebuild(first, &image, pins);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The order in which `std::priority_queue` of `libstdc++` leaves equal levels.
    #[test]
    fn the_queue_pops_the_lowest_level_and_breaks_ties_as_libstdcxx_does() {
        let mut q = Queue::default();
        for (i, l) in [3u32, 1, 1, 2, 1, 3, 2].into_iter().enumerate() {
            q.push((Sig::leaf(i), l));
        }
        let mut order = Vec::new();
        while q.len() > 0 {
            let (s, l) = q.pop();
            order.push((s.id() - 1, l));
        }
        // computed with `std::priority_queue<pair, vector, level >` on the same pushes
        assert_eq!(
            order,
            vec![(1, 1), (2, 1), (4, 1), (6, 2), (3, 2), (0, 3), (5, 3)]
        );
    }
}
