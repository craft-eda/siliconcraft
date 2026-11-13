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

use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind, is_cut_point};
use sc_core::id::LibCellId;

use super::cost::{CostModel, CutCache, MinArea};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, add, node_load, sinks_of};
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
    leaves: [NodeId; MAX_LEAVES],
    len: u8,
    tt: u64,
    flow: f64,
    /// The arrival of the cut in fs, saturating at the `i32` bounds; 0 when not ranked by
    /// arrival.
    arr: i32,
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
    /// [`Timed::sink_caps`](super::cover::Timed::sink_caps).
    pub sink_caps: Option<&'a [f64]>,
    /// The ranking ([`CutRank::Area`] gives the cuts of [`enumerate_priced_nodes`]).
    pub rank: CutRank,
}

/// The arrival `a` as a cut stores it: saturating at the `i32` bounds, [`FS_INF`] at the top.
fn stored(a: Fs) -> i32 {
    i32::try_from(a.clamp(Fs::from(i32::MIN), Fs::from(i32::MAX))).unwrap_or(i32::MAX)
}

/// The mask of the `2^k` rows of a truth table of `k` leaves.
fn row_mask(k: usize) -> u64 {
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
    ids: Vec<u32>,
    /// Slot of a node (by local index), or `NO_SLOT`.
    slot: Vec<u32>,
    /// The cut sets of the slots, one after the other: the set of slot `s` is
    /// `all[start[s]..start[s + 1]]`.
    all: Vec<Cut>,
    /// Where the set of each slot starts in `all`, and the end of the last one.
    start: Vec<usize>,
    /// The area flow of the best cut of a node; zero for a cut point.
    flow: Vec<f64>,
    /// The uses of each node that divide its area flow, at least 1.
    fanout: Vec<u32>,
}

const NO_SLOT: u32 = u32::MAX;

impl Cuts {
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

    /// The number of cuts over all nodes, trivial cuts included.
    #[must_use]
    pub fn total(&self) -> usize {
        self.all.len()
    }

    /// Adds the set of the next slot to the end of the list and gives the local node `i` that
    /// slot.
    fn push_set(&mut self, i: usize, set: &[Cut]) {
        self.slot[i] = (self.start.len() - 1) as u32;
        self.all.extend_from_slice(set);
        self.start.push(self.all.len());
    }
}

/// How a cut is priced: the cost of the cell that implements its function, and the share of a
/// leaf's flow that a cut takes.
trait Price {
    fn area(&mut self, tt: u64, k: usize) -> f64;
    fn share(&self, flow: f64, uses: f64) -> f64;
}

/// Every cut costs one unit, as for a LUT mapper.
struct Unit;

impl Price for Unit {
    fn area(&mut self, _tt: u64, _k: usize) -> f64 {
        1.0
    }

    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
}

impl Price for CutCache<'_> {
    fn area(&mut self, tt: u64, k: usize) -> f64 {
        self.cut(tt, k as u8)
    }

    fn share(&self, flow: f64, uses: f64) -> f64 {
        self.cost.share(flow, uses)
    }
}

/// The priority cuts of the logic of module `m`, each cut priced at one unit.
///
/// Per AND or XOR node, at most `keep` cuts of at most `k` leaves and the trivial cut. `k` is
/// clamped to 2 to 6 and `keep` to at least 1.
#[must_use]
pub fn enumerate(ir: &BitIr, m: BModuleId, k: u8, keep: u16) -> Cuts {
    run(ir, m, &ir.nodes_of(m), (k, keep, false), &mut Unit, None)
}

/// As [`enumerate`], with each cut priced at the smallest cell that implements its function
/// (a function with no cell at the price of `k - 1` of the larger two-input gate).
#[must_use]
pub fn enumerate_priced(ir: &BitIr, m: BModuleId, k: u8, keep: u16, lib: &MatchLib) -> Cuts {
    enumerate_priced_nodes(ir, m, &ir.nodes_of(m), k, keep, lib)
}

/// As [`enumerate_priced`], with the cuts priced by `cost` ([`CostModel::cut`]).
#[must_use]
pub(crate) fn enumerate_priced_with(
    ir: &BitIr,
    m: BModuleId,
    k: u8,
    keep: u16,
    cost: &dyn CostModel,
) -> Cuts {
    priced(ir, m, &ir.nodes_of(m), (k, keep, false), cost)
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
    priced(ir, m, nodes, (k, keep, false), &MinArea::new(lib))
}

/// As [`enumerate_priced_nodes`], with the cuts priced by `cost`.
#[must_use]
pub(crate) fn enumerate_priced_nodes_with(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    cost: &dyn CostModel,
) -> Cuts {
    priced(ir, m, nodes, (k, keep, false), cost)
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
    priced(ir, m, nodes, (k, keep, true), &MinArea::new(lib))
}

/// As [`enumerate_slot_nodes`], with the cuts priced by `cost`.
#[must_use]
pub(crate) fn enumerate_slot_nodes_with(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    cost: &dyn CostModel,
) -> Cuts {
    priced(ir, m, nodes, (k, keep, true), cost)
}

fn priced(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    limits: (u8, u16, bool),
    cost: &dyn CostModel,
) -> Cuts {
    run(ir, m, nodes, limits, &mut CutCache::new(cost), None)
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
    enumerate_timed_slots_with(ir, m, nodes, k, keep, lib, &MinArea::new(lib), t, slot)
}

/// As [`enumerate_timed_slots`], with the area part of the ranking priced by `cost`.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments of enumerate_timed_slots and the cost model"
)]
pub(crate) fn enumerate_timed_slots_with(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
    cost: &dyn CostModel,
    t: &CutTimes<'_>,
    slot: bool,
) -> Cuts {
    let mut price = CutCache::new(cost);
    match t.rank {
        CutRank::Area => run(ir, m, nodes, (k, keep, slot), &mut price, None),
        CutRank::Arrival { area_slot } => {
            let mut clock = Arrivals::new(lib, t, area_slot);
            run(ir, m, nodes, (k, keep, slot), &mut price, Some(&mut clock))
        }
    }
}

/// The cell that the arrival ranking prices a function by: the cell, its slowest pin and
/// whether an inverter is needed.
type CellPick = (LibCellId, u16, bool);

/// The state of the arrival ranking during one enumeration.
struct Arrivals<'a> {
    lib: &'a MatchLib,
    t: CutTimes<'a>,
    area_slot: bool,
    /// The inverter and its pin.
    inv: (LibCellId, u16),
    /// Per truth table: the cell, its slowest pin and whether an inverter is needed; `None`
    /// for a function without a cell that has a delay.
    cells: BTreeMap<(u8, u64), Option<CellPick>>,
    /// By local index: the arrival of the node, its load in fF and the delay of its wire.
    arr: Vec<Fs>,
    load: Vec<f64>,
    wire_d: Vec<Fs>,
}

impl<'a> Arrivals<'a> {
    fn new(lib: &'a MatchLib, t: &CutTimes<'a>, area_slot: bool) -> Arrivals<'a> {
        let (inv, _) = lib.inverter();
        let pin = lib
            .var_pins(inv)
            .and_then(|p| p.iter().copied().min())
            .unwrap_or(0);
        Arrivals {
            lib,
            t: *t,
            area_slot,
            inv: (inv, pin),
            cells: BTreeMap::new(),
            arr: Vec::new(),
            load: Vec::new(),
            wire_d: Vec::new(),
        }
    }

    /// Sizes the tables for the known nodes `ids` with the logic fanins `logic` of each and
    /// the demands, and gives every node its source arrival.
    fn start(&mut self, ids: &[u32], logic: &[u32]) {
        let c_ref = self.t.model.c_ref_ff();
        self.load.clear();
        self.wire_d.clear();
        let sinks = sinks_of(logic, self.t.demands, self.t.sink_caps, c_ref, |raw| {
            ids.binary_search(&raw).ok()
        });
        for s in sinks {
            let (l, d) = node_load(s, c_ref, self.t.wire);
            self.load.push(l);
            self.wire_d.push(d);
        }
        let times = self.t.times;
        self.arr = ids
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
    }

    /// The cell of the function `tt` of `k` leaves, its slowest pin and whether an inverter
    /// is needed.
    fn cell(&mut self, tt: u64, k: u8) -> Option<CellPick> {
        let (lib, model) = (self.lib, self.t.model);
        *self.cells.entry((k, tt)).or_insert_with(|| {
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
    /// leaf.
    fn of_cut(&mut self, c: &Cut, ni: usize, at: &dyn Fn(NodeId) -> usize) -> Fs {
        let Some((cell, pin, inv)) = self.cell(c.tt, c.len) else {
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
        let leaves = c
            .leaves()
            .iter()
            .map(|l| self.arr[at(*l)])
            .max()
            .unwrap_or(0);
        add(leaves, d)
    }

    /// Sets the arrival of the node at local index `ni` from its best cut.
    fn settle(&mut self, ni: usize, best: Option<&Cut>) {
        self.arr[ni] = match best {
            Some(c) if c.arr != i32::MAX => {
                let fo = self.cell(c.tt, c.len).map_or(0, |(cell, _, _)| {
                    self.t.model.fanout_delay(self.load[ni], cell)
                });
                add(add(Fs::from(c.arr), fo), self.wire_d[ni])
            }
            _ => FS_INF,
        };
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

fn run(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    (k, keep, slot): (u8, u16, bool),
    price: &mut dyn Price,
    mut clock: Option<&mut Arrivals<'_>>,
) -> Cuts {
    let k = usize::from(k.clamp(2, MAX_LEAVES as u8));
    let keep = usize::from(keep.max(1));
    let (ids, fanout) = fanouts(ir, m, nodes);
    let n_ids = ids.len();
    let at = |n: NodeId| ids.binary_search(&n.raw()).expect("a known node");
    if let Some(c) = clock.as_deref_mut() {
        let logic = logic_fanins(ir, m, nodes, &ids);
        c.start(&ids, &logic);
    }
    let mut cuts = Cuts {
        ids: ids.clone(),
        slot: vec![NO_SLOT; n_ids],
        all: Vec::new(),
        start: vec![0],
        flow: vec![0.0; n_ids],
        fanout,
    };
    // 0 = new, 1 = on the stack, 2 = done; by local index.
    let mut state = vec![0u8; n_ids];
    // The candidates of one node, reused from node to node.
    let mut cand: Vec<Cut> = Vec::new();
    for &root in nodes {
        if is_cut_point(ir, root) {
            give_trivial(&mut cuts, at(root), root);
            state[at(root)] = 2;
        }
    }
    for &root in nodes {
        if state[at(root)] != 0 {
            continue;
        }
        let mut stack = vec![root];
        state[at(root)] = 1;
        while let Some(&n) = stack.last() {
            let mut pending = false;
            for f in ir.fanins(n) {
                let c = f.node();
                let ci = at(c);
                if state[ci] != 0 {
                    continue;
                }
                if c.raw() == 0 || ir.node_module(c) != Some(m) || is_cut_point(ir, c) {
                    // A constant or a node outside the module is a leaf.
                    give_trivial(&mut cuts, ci, c);
                    state[ci] = 2;
                    continue;
                }
                state[ci] = 1;
                stack.push(c);
                pending = true;
            }
            if pending {
                continue;
            }
            stack.pop();
            node_cuts(
                ir,
                n,
                (at(n), &at),
                (k, keep, slot),
                price,
                clock.as_deref_mut(),
                &mut cuts,
                &mut cand,
            );
            state[at(n)] = 2;
        }
    }
    // The list grew by doubling; give back what it does not use.
    cuts.all.shrink_to_fit();
    cuts
}

fn give_trivial(cuts: &mut Cuts, i: usize, n: NodeId) {
    if cuts.slot[i] != NO_SLOT {
        return;
    }
    // Node 0 is the constant 0: its only cut has no leaf.
    let trivial = if n.raw() == 0 {
        Cut::new(&[], 0)
    } else {
        Cut::new(&[n], 0b10)
    };
    cuts.push_set(i, &[trivial]);
}

/// The known nodes of a module, ascending (its own nodes, the constant and every node that a
/// consumer reads), and the number of uses of each: fanins of logic nodes and every other
/// consumer of a literal in the module. At least one, for the area-flow division.
fn fanouts(ir: &BitIr, m: BModuleId, nodes: &[NodeId]) -> (Vec<u32>, Vec<u32>) {
    let mut used: Vec<u32> = Vec::new();
    let mut use_lit = |l: Lit| used.push(l.node().raw());
    for &x in nodes {
        if matches!(ir.node_kind(x), NodeKind::And | NodeKind::Xor) {
            ir.fanins(x).into_iter().for_each(&mut use_lit);
        }
        if let Some(s) = ir.seq_of(x) {
            let i = ir.seq_info(s);
            for l in i.clk.into_iter().chain(i.en).chain([i.data]) {
                use_lit(l);
            }
            for (l, _) in i.async_ctrl.into_iter().chain(i.sync_ctrl) {
                use_lit(l);
            }
        }
    }
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            use_lit(Lit::from_raw(info.driver));
        }
    }
    for c in ir.cells_of(m) {
        ir.cell_inputs(c).into_iter().for_each(&mut use_lit);
    }
    for i in ir.insts_of(m) {
        ir.inst_inputs(i).into_iter().for_each(&mut use_lit);
    }
    for t in ir.tris_of(m) {
        use_lit(ir.tri_en(t));
        use_lit(ir.tri_data(t));
    }
    let mut ids: Vec<u32> = nodes.iter().map(|n| n.raw()).collect();
    ids.push(0);
    ids.extend_from_slice(&used);
    ids.sort_unstable();
    ids.dedup();
    let mut fo = vec![0u32; ids.len()];
    for u in used {
        if let Ok(i) = ids.binary_search(&u) {
            fo[i] += 1;
        }
    }
    for c in &mut fo {
        *c = (*c).max(1);
    }
    (ids, fo)
}

/// The number of fanins of the logic nodes of `m` that read each known node of `ids`, as the
/// cover counts them.
fn logic_fanins(ir: &BitIr, m: BModuleId, nodes: &[NodeId], ids: &[u32]) -> Vec<u32> {
    let mut uses = vec![0u32; ids.len()];
    let mut add_use = |l: Lit| {
        if let Ok(i) = ids.binary_search(&l.node().raw()) {
            uses[i] += 1;
        }
    };
    for &x in nodes {
        if x.raw() != 0
            && ir.node_module(x) == Some(m)
            && matches!(ir.node_kind(x), NodeKind::And | NodeKind::Xor)
            && !is_cut_point(ir, x)
        {
            ir.fanins(x).into_iter().for_each(&mut add_use);
        }
    }
    uses
}

/// The arrival ranking: arrival, then the area ranking.
fn rank_arrival(a: &Cut, b: &Cut) -> std::cmp::Ordering {
    a.arr.cmp(&b.arr).then_with(|| rank(a, b))
}

/// The ranking: area flow, then leaf count, then leaf IDs.
fn rank(a: &Cut, b: &Cut) -> std::cmp::Ordering {
    a.flow
        .total_cmp(&b.flow)
        .then(a.len.cmp(&b.len))
        .then_with(|| {
            a.leaves()
                .iter()
                .map(|l| l.raw())
                .cmp(b.leaves().iter().map(|l| l.raw()))
        })
}

#[allow(
    clippy::too_many_arguments,
    reason = "the node with its index, the limits, the price, the arrivals, the cuts and the scratch list"
)]
fn node_cuts(
    ir: &BitIr,
    n: NodeId,
    (ni, at): (usize, &dyn Fn(NodeId) -> usize),
    (k, keep, slot): (usize, usize, bool),
    price: &mut dyn Price,
    mut clock: Option<&mut Arrivals<'_>>,
    cuts: &mut Cuts,
    cand: &mut Vec<Cut>,
) {
    let [fa, fb] = ir.fanins(n);
    let is_and = ir.node_kind(n) == NodeKind::And;
    // The cuts of a fanin, or its trivial cut when it has none.
    let (ta, tb) = (
        [Cut::new(&[fa.node()], 0b10)],
        [Cut::new(&[fb.node()], 0b10)],
    );
    let sa = match cuts.of(fa.node()) {
        [] => &ta[..],
        s => s,
    };
    let sb = match cuts.of(fb.node()) {
        [] => &tb[..],
        s => s,
    };
    cand.clear();
    for ca in sa {
        for cb in sb {
            if let Some(c) = merge(ca, fa, cb, fb, is_and, k) {
                cand.push(c);
            }
        }
    }
    // One cut per leaf set: the function over a leaf set is fixed.
    cand.sort_by(|a, b| {
        a.leaves()
            .iter()
            .map(|l| l.raw())
            .cmp(b.leaves().iter().map(|l| l.raw()))
    });
    cand.dedup_by(|a, b| a.leaves() == b.leaves());
    // Drop a cut whose leaves contain the leaves of another cut.
    let alive: Vec<bool> = (0..cand.len())
        .map(|i| {
            !(0..cand.len()).any(|j| {
                cand[j].len < cand[i].len
                    && cand[j]
                        .leaves()
                        .iter()
                        .all(|l| cand[i].leaves().contains(l))
            })
        })
        .collect();
    let mut i = 0;
    cand.retain(|_| {
        i += 1;
        alive[i - 1]
    });
    for c in cand.iter_mut() {
        let spread: f64 = c
            .leaves()
            .iter()
            .map(|l| price.share(cuts.flow(*l), f64::from(cuts.fanout(*l))))
            .sum();
        c.flow = price.area(c.tt, usize::from(c.len)) + spread;
        if let Some(t) = clock.as_deref_mut() {
            c.arr = stored(t.of_cut(c, ni, at));
        }
    }
    if clock.is_some() {
        cand.sort_by(rank_arrival);
    } else {
        cand.sort_by(rank);
    }
    if cand.len() > keep {
        // The cut of the fanins (or a cut inside it) is always kept, so that every node can be
        // covered from its fanins whatever the ranking says; with the area slot, the cut of
        // the least area flow too. They take the places of the worst kept cuts; the kept cuts
        // stay in ranked order.
        let inside = |c: &Cut| {
            c.leaves()
                .iter()
                .all(|l| *l == fa.node() || *l == fb.node())
        };
        let fanin = cand.iter().position(inside);
        let area = if clock.as_deref().is_some_and(|t| t.area_slot) {
            (0..cand.len()).min_by(|&i, &j| rank(&cand[i], &cand[j]))
        } else {
            None
        };
        // The small cuts the ranking drops, in ranked order, for the multi-output slot.
        let small: Vec<Cut> = if slot {
            cand.iter().filter(|c| c.len <= MULTI_K).copied().collect()
        } else {
            Vec::new()
        };
        keep_with(cand, keep, [fanin, area]);
        // At most `keep` of them, best ranked first, so a node has at most `2 * keep + 1`
        // cuts and a merge at most `(2 * keep + 1)^2` candidates.
        let mut extra = 0;
        for c in small {
            if extra < keep && !cand.contains(&c) {
                cand.push(c);
                extra += 1;
            }
        }
    }
    cuts.flow[ni] = cand
        .iter()
        .map(|c| c.flow)
        .min_by(f64::total_cmp)
        .unwrap_or(0.0);
    if let Some(t) = clock {
        t.settle(ni, cand.first());
    }
    cand.push(Cut::new(&[n], 0b10));
    cuts.push_set(ni, cand);
}

/// Keeps `keep` of the ranked cuts `cand`: the cuts of `must` (in that order, as many as fit)
/// and the best-ranked others, in ranked order.
fn keep_with(cand: &mut Vec<Cut>, keep: usize, must: [Option<usize>; 2]) {
    let mut kept_must = [usize::MAX; 2];
    let mut n_must = 0;
    for x in must.into_iter().flatten() {
        if n_must < keep && !kept_must[..n_must].contains(&x) {
            kept_must[n_must] = x;
            n_must += 1;
        }
    }
    let mut room = keep - n_must;
    let mut out = 0;
    for i in 0..cand.len() {
        let kept = kept_must[..n_must].contains(&i);
        if kept || room > 0 {
            if !kept {
                room -= 1;
            }
            cand.swap(out, i);
            out += 1;
        }
    }
    cand.truncate(out);
}

/// The cut of `AND` or `XOR` of two fanin edges from a cut of each, or `None` when the union
/// of the leaves is above `k`.
fn merge(a: &Cut, fa: Lit, b: &Cut, fb: Lit, is_and: bool, k: usize) -> Option<Cut> {
    let mut leaves = [NodeId::new(0); MAX_LEAVES];
    let mut len = 0usize;
    let (mut i, mut j) = (0, 0);
    let (la, lb) = (a.leaves(), b.leaves());
    while i < la.len() || j < lb.len() {
        let next = match (la.get(i), lb.get(j)) {
            (Some(x), Some(y)) if x.raw() == y.raw() => {
                i += 1;
                j += 1;
                *x
            }
            (Some(x), Some(y)) if x.raw() < y.raw() => {
                i += 1;
                *x
            }
            (Some(_) | None, Some(y)) => {
                j += 1;
                *y
            }
            (Some(x), None) => {
                i += 1;
                *x
            }
            (None, None) => break,
        };
        if len == k {
            return None;
        }
        leaves[len] = next;
        len += 1;
    }
    let ta = stretch(a, &leaves[..len]) ^ if fa.is_compl() { u64::MAX } else { 0 };
    let tb = stretch(b, &leaves[..len]) ^ if fb.is_compl() { u64::MAX } else { 0 };
    let t = if is_and { ta & tb } else { ta ^ tb };
    Some(Cut {
        leaves,
        len: len as u8,
        tt: t & row_mask(len),
        flow: 0.0,
        arr: 0,
    })
}

/// The truth table of `c` as a function of the larger leaf set `all`, which contains the
/// leaves of `c`.
fn stretch(c: &Cut, all: &[NodeId]) -> u64 {
    let mut pos = [0usize; MAX_LEAVES];
    for (i, l) in c.leaves().iter().enumerate() {
        pos[i] = all.iter().position(|x| x == l).unwrap_or(0);
    }
    let mut t = 0u64;
    for r in 0..(1usize << all.len()) {
        let mut row = 0usize;
        for (i, p) in pos.iter().enumerate().take(c.leaves().len()) {
            row |= ((r >> p) & 1) << i;
        }
        t |= ((c.tt >> row) & 1) << r;
    }
    t
}
