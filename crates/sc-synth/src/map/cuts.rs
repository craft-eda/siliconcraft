//! Priority cut enumeration and the matching of a cut to library cells.
//!
//! A cut of a node is a set of at most `k` leaves such that the node is a function of the
//! leaves alone. The leaves are cut points (`sc_bit::is_cut_point`) or inner nodes. Per node
//! the enumeration keeps the best `keep` cuts and the trivial cut (Mishchenko et al., ICCAD 2007). Cuts are
//! ranked by area flow, then leaf count, then leaf IDs ([`enumerate_priced`]), or by arrival
//! first ([`enumerate_timed`], [`CutRank`]).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use std::collections::BTreeMap;

use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_core::id::LibCellId;

use std::sync::RwLock;

use sc_kernel::{TASK_COST, WaveStats};

use super::cost::{CostModel, MinArea};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, add, node_load, sinks_of};
use super::engine::body::Body;
use super::engine::cuts::{self as engine_cuts, Limits, Ranking};
use crate::matchlib::{Match, MatchLib};
use crate::timing::WireModel;

/// The most leaves of a cut: the largest function that a `u64` truth table holds.
pub const MAX_LEAVES: usize = 6;

/// The most leaves of a cut that a cell with several outputs takes (every full and half adder
/// of sky130 and ASAP7 has three inputs or two).
pub const MULTI_K: u8 = 3;

/// A cut: leaves in ascending node ID order and the function of the node over them.
///
/// Row `r` of `tt` is the value of the node when leaf `i` has the value of bit `i` of `r`.
/// The function is the one of the node itself, not of a complemented edge to it. Only the low
/// `2^len` bits of `tt` are set.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Cut {
    pub(in crate::map) leaves: [NodeId; MAX_LEAVES],
    pub(in crate::map) len: u8,
    pub(in crate::map) tt: u64,
    pub(in crate::map) flow: f64,
    /// The arrival of the cut in fs, saturating at the `i32` bounds; 0 when not ranked by
    /// arrival.
    pub(in crate::map) arr: i32,
}

// The arrival sits in the padding: a cut stays 48 bytes.
const _: () = assert!(std::mem::size_of::<Cut>() == 48);

impl Cut {
    /// A cut from its leaves, which must be ascending and at most six, and its truth table.
    ///
    /// # Panics
    /// Panics when there are more than six leaves or they are not strictly ascending.
    #[must_use]
    pub fn new(leaves: &[NodeId], tt: u64) -> Cut {
        assert!(leaves.len() <= MAX_LEAVES, "a cut has at most six leaves");
        assert!(
            leaves.windows(2).all(|w| w[0].raw() < w[1].raw()),
            "the leaves of a cut are strictly ascending"
        );
        let mut l = [NodeId::new(0); MAX_LEAVES];
        l[..leaves.len()].copy_from_slice(leaves);
        Cut {
            leaves: l,
            len: leaves.len() as u8,
            tt: tt & row_mask(leaves.len()),
            flow: 0.0,
            arr: 0,
        }
    }

    /// The leaves, ascending.
    #[must_use]
    pub fn leaves(&self) -> &[NodeId] {
        &self.leaves[..usize::from(self.len)]
    }

    /// The number of leaves.
    #[must_use]
    pub fn size(&self) -> u8 {
        self.len
    }

    /// The truth table over the leaves.
    #[must_use]
    pub fn tt(&self) -> u64 {
        self.tt
    }

    /// The area flow of the cut. Zero for a trivial cut.
    #[must_use]
    pub fn flow(&self) -> f64 {
        self.flow
    }

    /// The arrival of the cut in fs as the arrival ranking computed it ([`enumerate_timed`]),
    /// [`FS_INF`] for a cut without a cell that has a delay; 0 for a trivial cut or cuts not
    /// ranked by arrival.
    #[must_use]
    pub fn arrival(&self) -> Fs {
        if self.arr == i32::MAX {
            FS_INF
        } else {
            Fs::from(self.arr)
        }
    }
}

/// How the cuts of a node are ranked and which are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutRank {
    /// By area flow, then leaf count, then leaf IDs.
    Area,
    /// By arrival, then area flow, leaf count and leaf IDs (Mishchenko et al., ICCAD 2007).
    /// With `area_slot`, the best cut by area flow is always kept, in place of the worst kept
    /// cut.
    Arrival {
        /// Keep the best cut by area flow.
        area_slot: bool,
    },
}

/// What [`enumerate_timed`] reads to rank cuts by arrival.
#[derive(Clone, Copy)]
pub struct CutTimes<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The arrivals at the inputs of the module.
    pub times: &'a ModuleTimes,
    /// The literals the cover will be asked for: with the fanins of the logic nodes they are
    /// the sinks of the structural load, as in the cover.
    pub demands: &'a [Lit],
    /// The capacitance in fF of the sink of each demand, by position, as
    /// [`DelayInputs::sink_caps`](super::timed::DelayInputs::sink_caps).
    pub sink_caps: Option<&'a [f64]>,
    /// The ranking ([`CutRank::Area`] gives the cuts of [`enumerate_priced_nodes`]).
    pub rank: CutRank,
}

/// The arrival `a` as a cut stores it: saturating at the `i32` bounds, [`FS_INF`] at the top.
fn stored(a: Fs) -> i32 {
    i32::try_from(a.clamp(Fs::from(i32::MIN), Fs::from(i32::MAX))).unwrap_or(i32::MAX)
}

/// The mask of the `2^k` rows of a truth table of `k` leaves.
pub(in crate::map) fn row_mask(k: usize) -> u64 {
    if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1 << k)) - 1
    }
}

/// The cuts of the logic nodes of one module.
///
/// The tables are indexed by a dense local index: the position of a node in `ids`, the
/// ascending IDs of the nodes that the module and its cuts know. A module costs memory in
/// proportion to its own size, not to the size of the design. The cut sets are stored one
/// after the other in one list, so a node costs its cuts and a few table entries, and no
/// list of its own.
#[derive(Clone, Debug)]
pub struct Cuts {
    /// The IDs of the known nodes, ascending: the nodes of the module, the constant and every
    /// node that a consumer or a cut reads.
    pub(in crate::map) ids: Vec<u32>,
    /// Slot of a node (by local index), or `NO_SLOT`.
    pub(in crate::map) slot: Vec<u32>,
    /// The cut sets of the slots, one after the other: the set of slot `s` is
    /// `all[start[s]..start[s + 1]]`.
    pub(in crate::map) all: Vec<Cut>,
    /// Where the set of each slot starts in `all`, and the end of the last one.
    pub(in crate::map) start: Vec<usize>,
    /// The area flow of the best cut of a node; zero for a cut point.
    pub(in crate::map) flow: Vec<f64>,
    /// The uses of each node that divide its area flow, at least 1.
    pub(in crate::map) fanout: Vec<u32>,
}

pub(in crate::map) const NO_SLOT: u32 = u32::MAX;

impl Cuts {
    /// An empty store for the known nodes `ids` with the uses `fanout` of each.
    pub(in crate::map) fn new(ids: Vec<u32>, fanout: Vec<u32>) -> Cuts {
        let n = ids.len();
        Cuts {
            ids,
            slot: vec![NO_SLOT; n],
            all: Vec::new(),
            start: vec![0],
            flow: vec![0.0; n],
            fanout,
        }
    }

    /// The cut set of the node at local index `i`; empty when it has none.
    pub(in crate::map) fn set(&self, i: usize) -> &[Cut] {
        match self.slot[i] {
            NO_SLOT => &[],
            s => &self.all[self.start[s as usize]..self.start[s as usize + 1]],
        }
    }

    /// The size of the cut set of the node at local index `i`.
    pub(in crate::map) fn set_len(&self, i: usize) -> usize {
        self.set(i).len()
    }

    /// The local index of `n`, or `None` when the cuts do not know it.
    #[must_use]
    pub fn index(&self, n: NodeId) -> Option<usize> {
        self.ids.binary_search(&n.raw()).ok()
    }

    /// The uses of node `n` that divide its area flow (fanins of logic nodes and every other
    /// reader in the module, at least 1); 0 for a node the cuts do not know.
    #[must_use]
    pub fn uses(&self, n: NodeId) -> u32 {
        self.index(n).map_or(0, |i| self.fanout[i])
    }

    /// The nodes that the cuts know, ascending: the local index `i` of [`Cuts::index`] is the
    /// position in this list.
    #[must_use]
    pub fn known(&self) -> &[u32] {
        &self.ids
    }

    /// The cuts of node `n`: the ranked cuts first, the trivial cut `{n}` last. A cut point
    /// has the trivial cut only. A node that is not in the module has no cuts.
    #[must_use]
    pub fn of(&self, n: NodeId) -> &[Cut] {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => {
                let s = s as usize;
                &self.all[self.start[s]..self.start[s + 1]]
            }
            _ => &[],
        }
    }

    /// Where the cuts of node `n` start in the list of all cuts ([`Cuts::at`]), or `None` when
    /// it has none: the cut `i` of [`Cuts::of`] is `at(first + i)`.
    #[must_use]
    pub(crate) fn first(&self, n: NodeId) -> Option<usize> {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => Some(self.start[s as usize]),
            _ => None,
        }
    }

    /// The cut at position `i` of the list of all cuts (see [`Cuts::first`]).
    #[must_use]
    pub(crate) fn at(&self, i: usize) -> &Cut {
        &self.all[i]
    }

    /// The cuts of node `n` that can be mapped: all but the trivial cut. Empty for a cut point.
    #[must_use]
    pub fn mappable(&self, n: NodeId) -> &[Cut] {
        let all = self.of(n);
        &all[..all.len().saturating_sub(1)]
    }

    /// The area flow of the best cut of `n`, zero for a cut point or an unknown node.
    #[must_use]
    pub fn flow(&self, n: NodeId) -> f64 {
        self.index(n).map_or(0.0, |i| self.flow[i])
    }

    /// The uses of `n` that the area flow divides by: fanins of logic nodes and every other
    /// consumer of a literal in the module, at least 1.
    #[must_use]
    pub fn fanout(&self, n: NodeId) -> u32 {
        self.index(n).map_or(1, |i| self.fanout[i]).max(1)
    }

    /// The nodes that have cuts, ascending.
    #[must_use]
    pub fn nodes(&self) -> Vec<NodeId> {
        (0..self.ids.len())
            .filter(|&i| self.slot[i] != NO_SLOT)
            .map(|i| NodeId::new(self.ids[i]))
            .collect()
    }

    /// The bytes the store takes: the cuts and the tables by node.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.all.len() * std::mem::size_of::<Cut>()
            + self.start.len() * std::mem::size_of::<usize>()
            + self.ids.len() * (std::mem::size_of::<u32>() * 3 + std::mem::size_of::<f64>())
    }

    /// The number of cuts over all nodes, trivial cuts included.
    #[must_use]
    pub fn total(&self) -> usize {
        self.all.len()
    }

    /// Adds the set of the next slot to the end of the list and gives the local node `i` that
    /// slot.
    pub(in crate::map) fn push_set(&mut self, i: usize, set: &[Cut]) {
        self.slot[i] = (self.start.len() - 1) as u32;
        self.all.extend_from_slice(set);
        self.start.push(self.all.len());
    }
}

/// Every cut costs one unit, as for a LUT mapper.
pub(in crate::map) struct Unit;

impl Ranking for Unit {
    type Scratch = ();
    type Aux = ();
    const BY_ARRIVAL: bool = false;

    fn scratch(&self) {}
    fn source(&self, _: usize, _: u32) {}
    fn area(&self, (): &mut (), _tt: u64, _k: usize) -> f64 {
        1.0
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        (): &mut (),
        _: usize,
        _: &Cut,
        _: &[()],
        _: &A,
    ) -> i32 {
        0
    }
    fn settle(&self, (): &mut (), _: usize, _: Option<&Cut>) {}
}

/// The answers of a cost model to [`CostModel::cut`], cached by `(k, tt)`: the memo of one chunk.
type PriceMemo = BTreeMap<(u8, u64), f64>;

/// The value of `key`: from the memo of the chunk, else from the memo that all chunks share, else
/// made by `make` and put in both. The value is a pure function of the key, so what the chunks
/// find in the shared memo, and in what order, does not change a result; the canonical form of a
/// function of six inputs costs far more than a lookup.
fn memoised<V: Copy>(
    local: &mut BTreeMap<(u8, u64), V>,
    shared: &RwLock<BTreeMap<(u8, u64), V>>,
    key: (u8, u64),
    make: impl FnOnce() -> V,
) -> V {
    if let Some(&v) = local.get(&key) {
        return v;
    }
    let found = shared.read().ok().and_then(|m| m.get(&key).copied());
    let v = found.unwrap_or_else(|| {
        let v = make();
        if let Ok(mut w) = shared.write() {
            w.insert(key, v);
        }
        v
    });
    local.insert(key, v);
    v
}

/// Cuts priced by a cost model: the area flow.
struct Priced<'a, C: CostModel + ?Sized> {
    cost: &'a C,
    /// The prices found so far by any chunk.
    shared: RwLock<PriceMemo>,
}

impl<'a, C: CostModel + ?Sized> Priced<'a, C> {
    fn new(cost: &'a C) -> Priced<'a, C> {
        Priced {
            cost,
            shared: RwLock::new(PriceMemo::new()),
        }
    }

    fn price(&self, memo: &mut PriceMemo, tt: u64, k: usize) -> f64 {
        let k = k as u8;
        memoised(memo, &self.shared, (k, tt), || self.cost.cut(tt, k))
    }
}

impl<C: CostModel + ?Sized> Ranking for Priced<'_, C> {
    type Scratch = PriceMemo;
    type Aux = ();
    const BY_ARRIVAL: bool = false;

    fn scratch(&self) -> PriceMemo {
        PriceMemo::new()
    }
    fn source(&self, _: usize, _: u32) {}
    fn area(&self, memo: &mut PriceMemo, tt: u64, k: usize) -> f64 {
        self.price(memo, tt, k)
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        self.cost.share(flow, uses)
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        _: &mut PriceMemo,
        _: usize,
        _: &Cut,
        _: &[()],
        _: &A,
    ) -> i32 {
        0
    }
    fn settle(&self, _: &mut PriceMemo, _: usize, _: Option<&Cut>) {}
}

/// The limits of the public functions: `(k, keep, slot)`.
fn limits((k, keep, slot): (u8, u16, bool)) -> Limits {
    Limits { k, keep, slot }
}

/// The priority cuts of the logic of module `m`, each cut priced at one unit.
///
/// Per AND or XOR node, at most `keep` cuts of at most `k` leaves and the trivial cut. `k` is
/// clamped to 2 to 6 and `keep` to at least 1.
#[must_use]
pub fn enumerate(ir: &BitIr, m: BModuleId, k: u8, keep: u16) -> Cuts {
    let body = Body::new(ir, m, &ir.nodes_of(m), None);
    engine_cuts::enumerate(&body, &Unit, limits((k, keep, false)), TASK_COST).0
}

/// As [`enumerate`], with each cut priced at the smallest cell that implements its function
/// (a function with no cell at the price of `k - 1` of the larger two-input gate).
#[must_use]
pub fn enumerate_priced(ir: &BitIr, m: BModuleId, k: u8, keep: u16, lib: &MatchLib) -> Cuts {
    enumerate_priced_nodes(ir, m, &ir.nodes_of(m), k, keep, lib)
}

/// As [`enumerate_priced`], with the cuts priced by `cost` ([`CostModel::cut`]).
#[must_use]
pub(crate) fn enumerate_priced_with<C: CostModel + ?Sized>(
    ir: &BitIr,
    m: BModuleId,
    k: u8,
    keep: u16,
    cost: &C,
) -> Cuts {
    priced(ir, m, &ir.nodes_of(m), (k, keep, false), cost, TASK_COST).0
}

/// As [`enumerate_priced`], with the nodes of `m` given (`ir.nodes_of(m)`, ascending).
#[must_use]
pub fn enumerate_priced_nodes(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
) -> Cuts {
    priced(
        ir,
        m,
        nodes,
        (k, keep, false),
        &MinArea::new(lib),
        TASK_COST,
    )
    .0
}

/// As [`enumerate_priced_nodes`] with the small-cut slot of multi-output matching: every cut
/// of at most [`MULTI_K`] leaves that the ranking drops is kept as well, the best ranked first
/// and at most `keep` of them, after the ranked cuts and before the trivial cut. A cell with
/// several outputs matches the cuts of its roots over one leaf set, and a cut of a root is
/// merged from kept cuts of its fanins, so the slot must protect the small cuts of every node
/// and not those of the roots alone. A node has up to `2 * keep + 1` cuts, so a merge has at
/// most `(2 * keep + 1)^2` candidates whatever the circuit.
#[must_use]
pub fn enumerate_slot_nodes(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
) -> Cuts {
    priced(ir, m, nodes, (k, keep, true), &MinArea::new(lib), TASK_COST).0
}

/// The cuts priced by `cost` over the waves of the body, with chunks of about `chunk_cost`
/// merges, and what the wave runner did. A test sets `chunk_cost` small to split a small body.
pub(in crate::map) fn priced<C: CostModel + ?Sized>(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    lim: (u8, u16, bool),
    cost: &C,
    chunk_cost: u64,
) -> (Cuts, WaveStats) {
    let body = Body::new(ir, m, nodes, None);
    priced_in(&body, lim, cost, chunk_cost)
}

/// As [`priced`] over a body made by the caller, who also reads its waves.
pub(in crate::map) fn priced_in<C: CostModel + ?Sized>(
    body: &Body<'_>,
    lim: (u8, u16, bool),
    cost: &C,
    chunk_cost: u64,
) -> (Cuts, WaveStats) {
    engine_cuts::enumerate(body, &Priced::new(cost), limits(lim), chunk_cost)
}

/// As [`enumerate_priced_nodes`], with the cuts of each node ranked as `t.rank` says.
///
/// The arrival of a cut is the latest arrival of its leaves plus the delay of the slowest pin
/// of the smallest cell of its function (the cell of the first match, the cell the cover
/// prefers) at the load of the node, plus one inverter when no match of that cell takes the
/// leaves and gives the node without a negation. Cell, pin and inverter are found once per
/// truth table, the pin at zero load. The arrival of a logic node is the arrival of its
/// best-ranked cut plus the fanout delay of that cut's cell at the load of the node and the
/// delay of its wire; the load is the structural one of the cover (the fanins of the logic
/// nodes and the demands, at least one, times `C_ref`, plus the wire). A source takes its
/// arrival from `t.times` (the later of its two phases, 0 without an entry). A cut whose
/// function has no cell with a delay arrives at [`FS_INF`]. The arrival of a cut is a
/// pin-blind estimate: the inverter is priced at the node load without its own fanout term.
///
/// The cut of the fanins is always kept; with [`CutRank::Arrival`] and `area_slot`, the cut
/// of the least area flow too. A kept cut that the ranking would drop takes the place of the
/// worst kept cut; when both are missing they take the last two places, and with `keep` 1
/// the cut of the fanins wins.
#[must_use]
pub fn enumerate_timed(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
    t: &CutTimes<'_>,
) -> Cuts {
    enumerate_timed_slots(ir, m, nodes, k, keep, lib, t, false)
}

/// As [`enumerate_timed`], and with `slot` the small-cut slot of multi-output matching, as
/// [`enumerate_slot_nodes`] keeps it: every cut of at most [`MULTI_K`] leaves that the ranking
/// drops is kept as well, at most `keep` of them, after the ranked cuts.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments of enumerate_timed and the slot"
)]
pub fn enumerate_timed_slots(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
    t: &CutTimes<'_>,
    slot: bool,
) -> Cuts {
    enumerate_timed_slots_with(
        ir,
        m,
        nodes,
        k,
        keep,
        lib,
        &MinArea::new(lib),
        t,
        slot,
        TASK_COST,
    )
}

/// As [`enumerate_timed_slots`], with the area part of the ranking priced by `cost`.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments of enumerate_timed_slots and the cost model"
)]
pub(crate) fn enumerate_timed_slots_with<C: CostModel + ?Sized>(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
    cost: &C,
    t: &CutTimes<'_>,
    slot: bool,
    chunk_cost: u64,
) -> Cuts {
    let body = Body::new(ir, m, nodes, None);
    let lim = limits((k, keep, slot));
    match t.rank {
        CutRank::Area => engine_cuts::enumerate(&body, &Priced::new(cost), lim, chunk_cost).0,
        CutRank::Arrival { area_slot } => {
            let rank = Timed {
                price: Priced::new(cost),
                clock: Arrivals::new(lib, t, area_slot, &body),
            };
            engine_cuts::enumerate(&body, &rank, lim, chunk_cost).0
        }
    }
}

/// The cell that the arrival ranking prices a function by: the cell, its slowest pin and
/// whether an inverter is needed.
type CellPick = (LibCellId, u16, bool);

/// Per truth table: the cell, its slowest pin and whether an inverter is needed; `None` for a
/// function without a cell that has a delay. Memo of one chunk.
type CellMemo = BTreeMap<(u8, u64), Option<CellPick>>;

/// The tables of the arrival ranking, read-only during one enumeration.
struct Arrivals<'a> {
    lib: &'a MatchLib,
    t: CutTimes<'a>,
    area_slot: bool,
    /// The inverter and its pin.
    inv: (LibCellId, u16),
    /// By local index: the load of the node in fF and the delay of its wire.
    load: Vec<f64>,
    wire_d: Vec<Fs>,
    /// By local index: the arrival of a source.
    source: Vec<Fs>,
    /// The cells found so far by any chunk.
    shared: RwLock<CellMemo>,
}

impl<'a> Arrivals<'a> {
    /// The tables for the nodes of `body`: the loads from the logic fanins and the demands, and
    /// the source arrival of every node.
    fn new(lib: &'a MatchLib, t: &CutTimes<'a>, area_slot: bool, body: &Body<'_>) -> Arrivals<'a> {
        let (inv, _) = lib.inverter();
        let pin = lib
            .var_pins(inv)
            .and_then(|p| p.iter().copied().min())
            .unwrap_or(0);
        let ids = &body.ids;
        let logic: Vec<u32> = sc_kernel::map_range(ids.len(), |i| body.logic_uses(i));
        let c_ref = t.model.c_ref_ff();
        let sinks = sinks_of(&logic, t.demands, t.sink_caps, c_ref, |raw| {
            ids.binary_search(&raw).ok()
        });
        let (mut load, mut wire_d) = (Vec::new(), Vec::new());
        for s in sinks {
            let (l, d) = node_load(s, c_ref, t.wire);
            load.push(l);
            wire_d.push(d);
        }
        let times = t.times;
        let source = ids
            .iter()
            .map(|&raw| {
                if raw == 0 {
                    return 0;
                }
                let n = NodeId::new(raw);
                [false, true]
                    .into_iter()
                    .filter_map(|c| times.arrival(Lit::new(n, c)))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        Arrivals {
            lib,
            t: *t,
            area_slot,
            inv: (inv, pin),
            load,
            wire_d,
            source,
            shared: RwLock::new(CellMemo::new()),
        }
    }

    /// The cell of the function `tt` of `k` leaves, its slowest pin and whether an inverter
    /// is needed.
    fn cell(&self, memo: &mut CellMemo, tt: u64, k: u8) -> Option<CellPick> {
        let (lib, model) = (self.lib, self.t.model);
        memoised(memo, &self.shared, (k, tt), || {
            let ms = lib.matches(tt, k);
            let cell = ms.first()?.cell;
            let plain = ms
                .iter()
                .any(|x| x.cell == cell && x.in_neg == 0 && !x.out_neg);
            let mut slow: Option<(Fs, u16)> = None;
            for &p in lib.var_pins(cell)? {
                let d = model.pin_delay(cell, p, 0.0)?;
                if slow.is_none_or(|(s, _)| d > s) {
                    slow = Some((d, p));
                }
            }
            slow.map(|(_, p)| (cell, p, !plain))
        })
    }

    /// The arrival of cut `c` of the node at local index `ni`; `at` gives the local index of a
    /// leaf and `arr` the arrivals made so far.
    fn of_cut<A: Fn(NodeId) -> usize>(
        &self,
        memo: &mut CellMemo,
        c: &Cut,
        ni: usize,
        arr: &[Fs],
        at: &A,
    ) -> Fs {
        let Some((cell, pin, inv)) = self.cell(memo, c.tt, c.len) else {
            return FS_INF;
        };
        let load = self.load[ni];
        let Some(mut d) = self.t.model.pin_delay(cell, pin, load) else {
            return FS_INF;
        };
        if inv {
            match self.t.model.pin_delay(self.inv.0, self.inv.1, load) {
                Some(x) => d = add(d, x),
                None => return FS_INF,
            }
        }
        let leaves = c.leaves().iter().map(|l| arr[at(*l)]).max().unwrap_or(0);
        add(leaves, d)
    }

    /// The arrival of the node at local index `ni` from its best cut.
    fn settle(&self, memo: &mut CellMemo, ni: usize, best: Option<&Cut>) -> Fs {
        match best {
            Some(c) if c.arr != i32::MAX => {
                let fo = self.cell(memo, c.tt, c.len).map_or(0, |(cell, _, _)| {
                    self.t.model.fanout_delay(self.load[ni], cell)
                });
                add(add(Fs::from(c.arr), fo), self.wire_d[ni])
            }
            _ => FS_INF,
        }
    }
}

/// Cuts ranked by arrival first, then by the area flow of a cost model.
struct Timed<'a, C: CostModel + ?Sized> {
    price: Priced<'a, C>,
    clock: Arrivals<'a>,
}

impl<C: CostModel + ?Sized> Ranking for Timed<'_, C> {
    type Scratch = (PriceMemo, CellMemo);
    type Aux = Fs;
    const BY_ARRIVAL: bool = true;

    fn scratch(&self) -> Self::Scratch {
        (PriceMemo::new(), CellMemo::new())
    }
    fn source(&self, local: usize, _: u32) -> Fs {
        self.clock.source[local]
    }
    fn area(&self, s: &mut Self::Scratch, tt: u64, k: usize) -> f64 {
        self.price.price(&mut s.0, tt, k)
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        self.price.cost.share(flow, uses)
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        s: &mut Self::Scratch,
        ni: usize,
        c: &Cut,
        aux: &[Fs],
        at: &A,
    ) -> i32 {
        stored(self.clock.of_cut(&mut s.1, c, ni, aux, at))
    }
    fn settle(&self, s: &mut Self::Scratch, ni: usize, best: Option<&Cut>) -> Fs {
        self.clock.settle(&mut s.1, ni, best)
    }
    fn area_slot(&self) -> bool {
        self.clock.area_slot
    }
}

/// The cells that implement the function of a cut, for both output phases: a match with
/// `out_neg` unset implements the node, one with `out_neg` set implements its complement. The
/// list is in the order of [`MatchLib::matches`]. A cut with no leaves has none.
#[must_use]
pub fn cut_matches(c: &Cut, lib: &MatchLib) -> Vec<Match> {
    lib.matches(c.tt, c.len)
}

/// [`cut_matches`] with the result kept per truth table: the canonical form of six inputs is
/// expensive, and a design has few distinct functions.
#[derive(Debug, Default)]
pub struct CutMatcher {
    cache: BTreeMap<(u8, u64), Vec<Match>>,
    /// The same per function with every leaf wiring ([`MatchLib::matches_all`]), which the
    /// candidates of the cover read.
    all: BTreeMap<(u8, u64), Vec<Match>>,
}

impl CutMatcher {
    /// An empty cache.
    #[must_use]
    pub fn new() -> CutMatcher {
        CutMatcher::default()
    }

    /// The matches of a cut, as [`cut_matches`] gives them.
    pub fn matches(&mut self, c: &Cut, lib: &MatchLib) -> &[Match] {
        self.cache
            .entry((c.len, c.tt))
            .or_insert_with(|| cut_matches(c, lib))
    }

    /// Every match of the function `tt` of `k` leaves, one per distinct wiring
    /// ([`MatchLib::matches_all`]).
    pub fn all(&mut self, tt: u64, k: u8, lib: &MatchLib) -> &[Match] {
        self.all
            .entry((k, tt))
            .or_insert_with(|| lib.matches_all(tt, k))
    }

    /// The number of distinct functions seen.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Whether no function was seen.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}
