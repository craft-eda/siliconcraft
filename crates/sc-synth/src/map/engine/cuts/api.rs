//! The entry points of the cut enumeration: a module of a Bit IR to its [`Cuts`].

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use sc_bit::{BModuleId, BitIr, NodeId};
use sc_kernel::{TASK_COST, WaveStats};

use super::rank::{Arrivals, CutRank, CutTimes, Priced, Timed, Unit};
use super::store::Cuts;
use super::{Limits, enumerate_ranked as run};
use crate::map::cost::{CostModel, MinArea};
use crate::map::engine::body::Body;
use crate::matchlib::MatchLib;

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
    run(&body, &Unit, limits((k, keep, false)), TASK_COST).0
}

/// As [`enumerate`] over the nodes `nodes` of `m` only (ascending): the cuts of one window of a
/// rewrite. A fanin of a listed node that is not listed is a leaf. The cost is the nodes given
/// plus one pass over the ports, cells and instances of the module for the uses of the leaves,
/// so a caller asks once per wave of windows, never once per window.
#[must_use]
pub fn enumerate_nodes(ir: &BitIr, m: BModuleId, nodes: &[NodeId], k: u8, keep: u16) -> Cuts {
    let body = Body::new(ir, m, nodes, None);
    run(&body, &Unit, limits((k, keep, false)), TASK_COST).0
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
/// of at most [`MULTI_K`](crate::map::MULTI_K) leaves that the ranking drops is kept as well, the best ranked first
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
    run(body, &Priced::new(cost), limits(lim), chunk_cost)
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
/// function has no cell with a delay arrives at [`FS_INF`](crate::map::FS_INF). The arrival of a cut is a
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
/// [`enumerate_slot_nodes`] keeps it: every cut of at most [`MULTI_K`](crate::map::MULTI_K) leaves that the ranking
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
        CutRank::Area => run(&body, &Priced::new(cost), lim, chunk_cost).0,
        CutRank::Arrival { area_slot } => {
            let rank = Timed {
                price: Priced::new(cost),
                clock: Arrivals::new(lib, t, area_slot, &body),
            };
            run(&body, &rank, lim, chunk_cost).0
        }
    }
}
