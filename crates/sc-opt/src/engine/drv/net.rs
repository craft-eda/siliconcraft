//! The plan of one driver net: what the three sub-waves of the design-rule repair read of it and
//! the edit each makes (`RepairDesign::repairNet` \[@openroad-rsz-design-code\]).
//!
//! - [`plan_fanout`]: the fanout repair, repeaters by bisection of the load box (`region`), or
//!   the cell of the size group of the driver whose own fanout limit holds the net, when that
//!   adds no more area.
//! - [`plan_resize`]: the one decision of the net by area. For every violation of the net (the
//!   slew of the driver pin, the slew of a load pin, the capacitance) the driver may take the cell
//!   of least area of its size group that clears it; the other candidates are the repeaters of
//!   the walk behind the present driver and behind each larger cell that does not clear the net
//!   alone. The candidate of least added area wins and its resize, if it has one, is the edit.
//! - [`plan_tree`]: the repair of the Steiner tree of the net from its loads to its driver
//!   (`wire`), for a load slew, a capacitance, or a length. A repeater is the smallest buffer of
//!   the ladder ([`ladder`]) that meets the limits of its segment.
//!
//! A plan reads the timer shared (`DrcReader`, `StageCalc`) and the design, and makes plain data, so
//! the nets of a sub-wave are planned in parallel. The memory of a plan is the arrays of its own
//! net: the sinks, the Steiner tree, the repeaters.
//!
//! The forward clamp of the published repair: a load pin whose slew is over its limit is read at
//! the limit, so a driver is not resized for an input slew its own driver will repair. Our timer
//! is not changed; the clamp is in the read of the driver's arcs ([`open`]).

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, NetId, PinId, PortId};
use craft_db::library::PinDirection;
use craft_db::{Design, LibSet, PlaceStatus};
use sc_buffer::Sizes;
use sc_timing::Scenario;
use sc_timing::drc::{GenericLimits, NetKind, NetLimits};
use sc_timing::stage::{NetStage, StageCalc, StageTree};
use sc_timing::types::{El, VertexId};

use super::clamp::ClampState;
use super::region;
use super::size::{self, Cand};
use super::wire::{self, Faults, Maker, Rep, Rpt, Stall};
use crate::buffers::Buf;
use crate::engine::buftree::{Bn, BufferOut, Item, Kind, LoadIn, dist, from_tree};
use crate::engine::elmore::load_at_slew;
use crate::engine::family::Edit;
use crate::engine::moves::{swappable_data, target_cell_of};
use crate::engine::read::DrcReader;
use crate::engine::rebuf::{PortLoad, plan as plan_buffers, plan_with_port, tree_of};
use crate::plan::ResizePlan;
use crate::setup::Limits;

/// The test faults of the repair, read once on the thread that armed them (the plans run on pool
/// threads).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
pub struct DrvFaults {
    /// No clamp of a violating input slew.
    pub no_clamp: bool,
    /// A pin the timer has no slew at is within its limit.
    pub no_untimed: bool,
    /// An input the timer has no slew at is read at the default input slew.
    pub untimed_input_default: bool,
    /// A resize takes the largest cell.
    pub resize_largest: bool,
    /// A resize judges a cell by its table slew only.
    pub resize_table_only: bool,
    /// No capacitance limit from a slew a resize left.
    pub no_slew_cap: bool,
    /// The shape factor of the 10/90 thresholds, not the library's.
    pub fixed_shape: bool,
    /// The fanout repair groups the loads in their order.
    pub region_flat: bool,
    /// A tristate driver gets the tree repair.
    pub tristate_tree: bool,
    /// The strongest buffer is no floor for the drive resistance of a port.
    pub port_no_floor: bool,
    /// The nets on the input pins of a resized driver are not repaired again.
    pub no_requeue: bool,
    /// Every key of a flat net plans it, not the first only.
    pub no_dedupe: bool,
    /// An input port has no fanout limit.
    pub port_no_fanout: bool,
    /// The loads that stay on the driver do not count against the repeater groups.
    pub port_load_free: bool,
    /// A driver is resized only when the slew of its own pin is over the limit.
    pub resize_slew_only: bool,
    /// A resize that clears the net is taken whatever the repeaters would cost.
    pub resize_no_area: bool,
    /// A repeater is the buffer whose target load is nearest the load of the whole segment.
    pub buffer_nearest_load: bool,
    /// The plan of a net reads the wire of a net of one sink.
    pub plan_one_sink: bool,
    /// The plan of a net reads the wire of the tree of its pin loads, without its port loads.
    pub plan_pin_loads: bool,
    /// The load of an output port stays on the driver.
    pub port_load_stays: bool,
    /// An output port gets repeaters whatever its load is.
    pub port_load_any: bool,
    /// An output port gets repeaters next to another output port of its net.
    pub port_load_two: bool,
    /// An output port gets repeaters on a net a `-through` list names, whatever its other loads.
    pub port_load_through: bool,
    /// The buffers of every family stay in the list.
    pub any_family: bool,
    /// The walk's faults.
    pub walk: Faults,
    /// The faults of the plan across modules.
    pub cross: crate::engine::cross::Faults,
}

/// What the plans of a repair share.
pub struct Params {
    /// The margin of the slew limits the timer applies (`-slew_margin`) in percent. Every limit
    /// the plans read from the timer carries it already, so the plans apply none; the forward
    /// clamp takes it off again, as it clamps to the limit of the pin with no margin.
    pub timer_slew_margin: f64,
    /// The shape factor of a wire slew.
    pub shape: f64,
    /// The longest wire in database units, 0 for none.
    pub max_length: i64,
    /// Database units in one micron.
    pub unit: i64,
    /// The drive resistance of the strongest buffer in kOhm.
    pub r_strongest: f64,
    /// The smallest input capacitance of a buffer in fF.
    pub min_buf_cap: f64,
    /// The test faults.
    pub faults: DrvFaults,
}

/// What one sub-wave reads.
pub struct Cx<'a> {
    /// What the stages are read from.
    pub rd: &'a DrcReader<'a>,
    /// The stage model of the timer at the input slews of the timer.
    pub calc: &'a StageCalc<'a>,
    /// The forward-clamped late slews of the current wave.
    pub(super) clamp: &'a ClampState,
    /// The slews the check at the start read at the pins the timer has none at, by pin.
    pub untimed: &'a [(PinId, [f64; 2])],
    /// The design.
    pub design: &'a Design,
    /// The hierarchy index of the design.
    pub hier: &'a crate::segment::Hier<'a>,
    /// The libraries.
    pub libs: &'a LibSet,
    /// The cells of a footprint.
    pub sizes: &'a Sizes,
    /// The buffers a repeater may be, the pruned list: the lowest drive is the last.
    pub bufs: &'a [Buf],
    /// The same buffers from the smallest, each stronger than the ones before it ([`ladder`]).
    pub ladder: &'a [Rung],
    /// The target slews of the buffers.
    pub tgt: [f64; 2],
    /// The shared parameters.
    pub p: &'a Params,
}

/// A buffer of the ladder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rung {
    /// Its position in the buffer list.
    pub buf: usize,
    /// The drive resistance of its output in kOhm.
    pub r: f64,
}

/// The ladder of `bufs`: the buffers by (area, cell), without a buffer that is no stronger (no
/// lower drive resistance) than a smaller one. Such a buffer is never the smallest that meets a
/// limit. The walk from the first rung up finds the smallest buffer that meets the limits of a
/// segment.
#[must_use]
pub fn ladder(bufs: &[Buf], drive_res: impl Fn(&Buf) -> f64) -> Vec<Rung> {
    let mut order: Vec<usize> = (0..bufs.len()).collect();
    order.sort_by(|&a, &b| {
        bufs[a]
            .area
            .total_cmp(&bufs[b].area)
            .then(bufs[a].cell.cmp(&bufs[b].cell))
    });
    let mut out: Vec<Rung> = Vec::new();
    for i in order {
        let r = drive_res(&bufs[i]);
        // A buffer with no known drive resistance (0) is no rung: it would end the ladder.
        if r > 0.0 && out.last().is_none_or(|l| r < l.r) {
            out.push(Rung { buf: i, r });
        }
    }
    out
}

/// The net of the root segment of the flat net of `id`, for a net with no driver pin (a top
/// input port drives it): every key of the flat net names the same net, so a plan of it is
/// made for the root.
fn root_net(cx: &Cx<'_>, id: NetId) -> NetId {
    cx.hier.segments(id).ok().map_or(id, |s| s.segs[0].net)
}

impl Cx<'_> {
    /// What a buffer plan reads of the hierarchy: the repair punches ports.
    fn across(&self) -> crate::engine::cross::Across<'_> {
        crate::engine::cross::Across {
            hier: self.hier,
            faults: self.p.faults.cross,
            punches: true,
        }
    }
}

/// The slew at an input pin of the driver, as the repair reads it.
pub struct InSlew {
    /// The name of the library pin.
    pub name: String,
    /// The index of the library pin.
    pub lib_pin: u16,
    /// The late slew per edge in ps as the forward pass of the published repair leaves it.
    pub slew: [f64; 2],
    /// Whether that differs from the slew of the timer: the pin is clamped, or a driver in front
    /// of it has a clamped input.
    pub over: bool,
    /// Whether the timer has no slew on an edge here (no launch reaches the pin) and the check of
    /// the design rules at the start of the repair gave it.
    pub untimed: bool,
    /// Whether this pin has an active timing delay arc to the driver's output vertex.
    pub has_arc: bool,
    /// The net on the pin and the level of its driver in the timer, to repair next when a
    /// resize loads it more.
    pub net: Option<(NetId, u32)>,
}

/// A driver net as the plans read it.
pub struct Net {
    /// The net the plans are made for: the net of the driver pin.
    pub id: NetId,
    /// The graph net.
    pub flat: u32,
    /// The driver and the sinks.
    pub ns: NetStage,
    /// The limits.
    pub nl: NetLimits,
    /// Where the driver is.
    pub at: Point,
    /// The input port that drives the net.
    pub port: Option<PortId>,
    /// The output pin of an instance of a cut block that drives the net (the top of the stage
    /// `buffer` on block units): the place and the slew are those the seeding gives it, the
    /// driver is fixed (`OPT0238`) and it has no cell, as a port has none.
    pub cut: Option<PinId>,
    /// The cell of the driver pin (a placeholder for a port) and its output pin.
    pub cell: LibCellId,
    /// The output pin.
    pub out_pin: u16,
    /// The limits of the driver pin.
    pub limits: Limits,
    /// The driver instance, none for a port.
    pub inst: Option<InstId>,
    /// Whether the driver may not be resized: fixed, or no plain core cell.
    pub fixed: bool,
    /// Whether the driver is a tristate output.
    pub tristate: bool,
    /// The input pins of the driver with their slews.
    pub inputs: Vec<InSlew>,
    /// The pin of each sink, none for a port.
    pub sink_pins: Vec<Option<PinId>>,
}

/// What a plan found besides its edit.
#[derive(Default)]
pub struct Planned {
    /// The edit.
    pub edit: Option<Edit>,
    /// The driver pin, when the edit moves it to a new net: a repeater then drives the net of the
    /// plan, which an output port is bound to.
    pub redriven: Option<PinId>,
    /// The segments the walk gave up.
    pub stalls: Vec<Stall>,
    /// The limits below what the strongest buffer meets: the limit and the best the buffers give.
    pub below: Vec<(f64, f64)>,
    /// A plan the edit could not make: loads in other modules that the plan across modules does
    /// not reach.
    pub left: bool,
    /// The net has a terminal of no known direction and gets no buffers.
    pub shape: bool,
    /// The plan stopped at this block module: a block keeps its ports.
    pub block: Option<String>,
    /// The nets on the input pins of a resized driver, with their level.
    pub upstream: Vec<(NetId, u32)>,
    /// The resize of the edit clears every violation of the net by the stage model, so the slew
    /// the clamp hid at the first read of the net is repaired.
    pub cleared: Option<NetId>,
    /// The net, when a load pin of it had a slew over its limit at this read: the clamp of the
    /// published repair hides that from the later checks, so the repair remembers it.
    pub hidden: Option<NetId>,
}

/// What a net violates now.
pub struct Facts {
    /// The fanout load of the net.
    pub fanout: f64,
    /// The slew at the driver pin in ps, at the clamped input slews.
    pub drvr_slew: f64,
    /// The load on the driver pin in fF.
    pub load_ff: f64,
    /// Whether a load pin has a slew over its limit, after the clamp of the forward pass.
    pub load_viol: bool,
    /// Whether a load pin had a slew over its limit before the clamp.
    pub clamped: bool,
}

pub(super) fn nan_max(a: f64, b: f64) -> f64 {
    if a.is_nan() { b } else { a.max(b) }
}

/// `l`, a limit the timer margined, without its margin.
fn unmargined(cx: &Cx<'_>, l: f64) -> f64 {
    l / (1.0 - cx.p.timer_slew_margin / 100.0)
}

pub(super) fn same(a: [f64; 2], b: [f64; 2]) -> bool {
    a.iter()
        .zip(&b)
        .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
}

/// Returns the active cell-input vertex IDs driving vertex `driver_v` in `g`.
pub(super) fn active_cell_inputs(g: &sc_timing::graph::Graph, driver_v: u32) -> Vec<u32> {
    if (driver_v as usize) >= g.fanin.rows() {
        return Vec::new();
    }
    g.fanin
        .row(driver_v as usize)
        .iter()
        .filter_map(|&a| {
            let ai = a.0 as usize;
            (matches!(g.arcs.kind[ai], sc_timing::graph::ArcKind::Cell(_)) && !g.arcs.disabled[ai])
                .then_some(g.arcs.from[ai])
        })
        .collect()
}

/// The slew `s` at the pin `q` (vertex `v`), with the slew of the check at the start on the edges
/// that have none, held at the limit of the pin as the clamp holds a slew of the timer. A pin
/// made since the check has none.
fn untimed_slew(cx: &Cx<'_>, q: PinId, v: u32, s: [f64; 2]) -> [f64; 2] {
    if cx.p.faults.untimed_input_default || !s.iter().any(|x| x.is_nan()) {
        return s;
    }
    let Ok(k) = cx.untimed.binary_search_by_key(&q, |p| p.0) else {
        return s;
    };
    let limit = cx.clamp.limit(v);
    let at = cx.untimed[k].1;
    [0, 1].map(|rf| {
        if s[rf].is_nan() {
            // `f64::min` would turn a NaN into the limit.
            if at[rf] > limit { limit } else { at[rf] }
        } else {
            s[rf]
        }
    })
}

/// Whether the driver is read through its inputs at their own slews: one is held at its limit,
/// or the timer has none there.
fn by_inputs(inputs: &[InSlew]) -> bool {
    inputs.iter().any(|i| (i.over || i.untimed) && i.has_arc)
}

/// The input pins of the instance `inst` of `cell` with the slews the forward pass leaves.
fn input_slews(
    cx: &Cx<'_>,
    inst: InstId,
    cell: LibCellId,
    driver_v: u32,
) -> Result<Vec<InSlew>, Diagnostic> {
    let (rd, d) = (cx.rd, cx.design);
    let g = rd.drc.graph();
    let m = cx.libs.master(cell);
    let active = active_cell_inputs(g, driver_v);
    let tm = rd.drc.timer();
    let mut out = Vec::new();
    for q in d.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let vi = tm.vertex_info(vid);
        if vi.cell.is_none() {
            continue;
        }
        let lib_pin = vi.pin;
        let vertex = vid.0;
        let Some(pin) = m.pins.get(usize::from(lib_pin)) else {
            continue;
        };
        if pin.direction != PinDirection::Input {
            continue;
        }
        let net = *d.pins.net.get(q.raw());
        let flat_in = net.and_then(|n| rd.drc.flat_net(n));
        let (raw, clamped) = cx.clamp.slew(rd, vertex)?;
        let slew = untimed_slew(cx, q, vertex, clamped);
        out.push(InSlew {
            name: pin.name.clone(),
            lib_pin,
            slew,
            over: !same(raw, clamped),
            untimed: !same(clamped, slew),
            has_arc: active.contains(&vertex),
            net: net
                .zip(flat_in)
                .map(|(n, f)| (n, rd.drc.net_level(f).unwrap_or(0))),
        });
    }
    Ok(out)
}

/// The net `id` as a driver net, or none when it is no net the repair works on: not a data net,
/// no driver, no place, constant.
///
/// # Errors
/// What the timer reports.
pub fn open(cx: &Cx<'_>, id: NetId) -> Result<Option<Net>, Diagnostic> {
    let rd = cx.rd;
    let drc = &rd.drc;
    let Some(flat) = drc.flat_net(id) else {
        return Ok(None);
    };
    if drc.net_kind(flat) != NetKind::Data {
        return Ok(None);
    }
    let (Some(ns), Some(nl)) = (
        rd.drc.net_stage(flat, rd.at),
        rd.drc.net_limits(rd.ix, flat),
    ) else {
        return Ok(None);
    };
    let Some(at) = ns.at else {
        return Ok(None);
    };
    let (cut, (port, cell, out_pin, mut limits)) = match rd.driver_of(flat, &ns, &nl) {
        Some(x) => (None, x),
        // The fault `trial.unit_cut_driver_skipped`: the net of a block output is no net the
        // repair works on, as it was before.
        None => match rd
            .cut_driver_of(flat, &ns, &nl)
            .filter(|_| !crate::hooks::armed(crate::hooks::TrialFault::UnitCutDriverSkipped))
        {
            Some((pin, l)) => (Some(pin), (None, LibCellId::new(0), 0, l)),
            None => return Ok(None),
        },
    };
    // An input port is a driver of the fanout check as a cell is (`checkFanout` of the published
    // resizer takes the pin of a port): the limit of the net, which is `set_max_fanout`, else the
    // fallback of the run, and none without both.
    if (port.is_some() && !cx.p.faults.port_no_fanout) || cut.is_some() {
        limits.max_fanout = nl.fanout.map_or(f64::INFINITY, |l| l.0);
    }
    let d = cx.design;
    let (inst, drv_net) = match ns.driver {
        Some((pin, _, _)) => (
            Some(*d.pins.inst.get(pin.raw())),
            *d.pins.net.get(pin.raw()),
        ),
        None => (None, cut.and_then(|p| *d.pins.net.get(p.raw()))),
    };
    let (mut fixed, mut tristate) = (true, false);
    let mut inputs = Vec::new();
    if let Some(i) = inst {
        let m = cx.libs.master(cell);
        fixed = *d.insts.status.get(i.raw()) == PlaceStatus::Fixed
            || m.class != craft_db::library::MasterClass::Core;
        tristate = m
            .pins
            .get(usize::from(out_pin))
            .is_some_and(|p| p.three_state.is_some());
        inputs = input_slews(cx, i, cell, nl.driver.0)?;
    }
    let sink_pins = ns
        .sink_vertex
        .iter()
        .map(|&v| drc.vertex_pin(VertexId(v)))
        .collect();
    Ok(Some(Net {
        id: drv_net.unwrap_or_else(|| root_net(cx, id)),
        flat,
        ns,
        nl,
        at,
        port,
        cut,
        cell,
        out_pin,
        limits,
        inst,
        fixed,
        tristate,
        inputs,
        sink_pins,
    }))
}

/// The figures of the net now. The slews at the load pins are those of the driver read at the
/// slews the forward pass leaves at its inputs; at a pin the timer has no slew at (no launch
/// reaches it, as on a reset tree) the slew is that of the stage of the driver, which the check
/// of the design rules reads there too. A pin over its limit is then set to the limit
/// (`Facts::load_viol` judges that against the margined limit, `Facts::clamped` remembers it).
///
/// # Errors
/// What the stage model reports.
pub fn facts(cx: &Cx<'_>, n: &Net) -> Result<Facts, Diagnostic> {
    let rd = cx.rd;
    let (mut load_ff, mut slew) = (0.0_f64, f64::NAN);
    let mut sink_slew: Vec<[f64; 2]> = Vec::new();
    let mut take = |d: &sc_buffer::StageDetail, sinks: &mut Vec<[f64; 2]>| {
        for rf in 0..2 {
            slew = nan_max(slew, d.out_slew_ps[rf]);
            load_ff = nan_max(load_ff, d.load_ff[rf]);
            for (k, w) in d.sink[rf].iter().enumerate() {
                if sinks.len() <= k {
                    sinks.resize(k + 1, [f64::NAN; 2]);
                }
                sinks[k][rf] = nan_max(sinks[k][rf], w.slew_ps);
            }
        }
    };
    let through = by_inputs(&n.inputs);
    let clamped_inputs = n.inputs.iter().any(|i| i.over && i.has_arc);
    if n.inst.is_some() {
        let driver = n.nl.driver.0;
        if through {
            let tree = cx.calc.stage_tree(n.at, &n.ns.sinks)?;
            for i in n.inputs.iter().filter(|i| i.has_arc) {
                let d = cx.calc.driver_arc_detail_on(
                    &tree,
                    (n.cell, n.out_pin, driver),
                    n.at,
                    &n.ns.sinks,
                    (i.lib_pin, i.slew),
                )?;
                take(&d, &mut sink_slew);
            }
        } else {
            let d = cx
                .calc
                .driver_stage_detail(n.cell, n.out_pin, driver, n.at, &n.ns.sinks)?;
            take(&d, &mut sink_slew);
        }
    } else if let Some(p) = n.port
        && let Some(d) =
            rd.drc
                .port_stage_detail(Scenario(0), p, n.at, &n.ns.sinks, !rd.drc.has_wire_model())?
    {
        take(&d, &mut sink_slew);
    } else if let Some(p) = n.cut
        && let Some(d) =
            rd.drc
                .cut_stage_detail(Scenario(0), p, n.at, &n.ns.sinks, !rd.drc.has_wire_model())?
    {
        take(&d, &mut sink_slew);
    }
    let (mut load_viol, mut clamped) = (false, false);
    for (i, &v) in n.ns.sink_vertex.iter().enumerate() {
        let Some(margined_limit) =
            n.nl.sinks
                .get(i)
                .and_then(sc_timing::drc::SinkLimit::min_transition)
        else {
            continue;
        };
        let limit = unmargined(cx, margined_limit);
        let stage = sink_slew.get(i).copied().unwrap_or([f64::NAN; 2]);
        let s = if clamped_inputs {
            stage
        } else {
            let timed = rd.drc.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
            [0, 1].map(|rf| {
                if timed[rf].is_nan() && !cx.p.faults.no_untimed {
                    stage[rf]
                } else {
                    timed[rf]
                }
            })
        };
        let pre = nan_max(s[0], s[1]);
        let over = pre > limit;
        clamped |= over;
        let after = if over && !cx.p.faults.no_clamp {
            limit
        } else {
            pre
        };
        load_viol |= after > margined_limit;
    }
    Ok(Facts {
        fanout: n.ns.fanout_load,
        drvr_slew: if slew.is_nan() { 0.0 } else { slew },
        load_ff: if load_ff.is_nan() { 0.0 } else { load_ff },
        load_viol,
        clamped,
    })
}

/// The pin loads of the net: the sinks that are pins of a cell, with their index among the
/// sinks. A load that is a port stays on the net of the driver.
fn pin_loads(n: &Net) -> Vec<usize> {
    (0..n.ns.sinks.len())
        .filter(|&i| n.sink_pins.get(i).copied().flatten().is_some())
        .collect()
}

/// The output port the walk may put repeaters in front of. A port stays bound to its net, so the
/// last repeater drives that net and the driver moves to a new one
/// ([`crate::engine::rebuf::plan_with_port`]). That needs a driver pin that can move, and one net
/// on which everything is in reach: the driver and every load are pins of the top module on the
/// net of the port, and the port is the one port there. Every other port load stays on the driver
/// (an input port that feeds it, two ports of one net, a net through a module boundary). So does
/// the load of a port above the capacitance limit of every buffer: the net of the port would
/// break its limit behind a buffer too, and only the driver can be large enough. A port also stays
/// when an exception names its net and the net has another load
/// ([`sc_timing::Timer::is_shared_through`]): a load that moves to the new net of the driver is
/// no longer reached through the net of the port, and the exception would stop covering its
/// paths.
fn port_in_reach(cx: &Cx<'_>, n: &Net) -> Option<PortLoad> {
    if cx.p.faults.port_load_stays {
        return None;
    }
    let d = cx.design;
    let (driver, _, _) = n.ns.driver?;
    let mut ports = (0..n.ns.sinks.len()).filter(|&i| n.sink_pins[i].is_none());
    let sink = ports.next()?;
    let two = cx.p.faults.port_load_two;
    if ports.next().is_some() && !two {
        return None;
    }
    let port = n.ns.sink_ports.get(sink).copied().flatten()?;
    let here = |p: PinId| *d.pins.net.get(p.raw()) == Some(n.id);
    let one_net = d.top == Some(*d.nets.parent.get(n.id.raw()))
        && (two || cx.hier.ports_of(n.id) == [port])
        && here(driver)
        && n.sink_pins.iter().flatten().all(|&p| here(p));
    let held = cx.p.faults.port_load_any || n.ns.sinks[sink].cap_ff <= repeater_cap_limits(cx, n).1;
    let covered = !cx.p.faults.port_load_through && cx.rd.drc.timer().is_shared_through(n.flat);
    (one_net && held && !covered).then_some(PortLoad { sink, driver })
}

/// The loads of the walk: the sinks that are pins, and the output port in reach, with its place
/// among them.
fn walk_loads(cx: &Cx<'_>, n: &Net) -> (Vec<usize>, Option<PortLoad>) {
    let mut idx = pin_loads(n);
    let port = port_in_reach(cx, n).map(|p| {
        let k = idx.partition_point(|&i| i < p.sink);
        idx.insert(k, p.sink);
        PortLoad { sink: k, ..p }
    });
    (idx, port)
}

fn lowest<'a>(cx: &Cx<'a>) -> Option<&'a Buf> {
    cx.bufs.last()
}

/// The fanout repair: repeaters of the lowest drive behind groups of at most the limit loads.
///
/// # Errors
/// What the stage model reports.
pub fn plan_fanout(cx: &Cx<'_>, n: &Net, f: &Facts) -> Result<Planned, Diagnostic> {
    let mut out = Planned {
        hidden: f.clamped.then_some(n.id),
        ..Planned::default()
    };
    let limit = n.limits.max_fanout;
    if !(limit.is_finite() && limit > 0.0 && f.fanout > limit) {
        return Ok(out);
    }
    let Some(low) = lowest(cx) else {
        return Ok(out);
    };
    let idx = pin_loads(n);
    let pins: Vec<Option<PinId>> = idx.iter().map(|&i| n.sink_pins[i]).collect();
    let pts: Vec<Point> = idx.iter().map(|&i| n.ns.sinks[i].at).collect();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a limit in fanout loads, cut as the published code does"
    )]
    let max = limit as usize;
    // The loads that stay on the driver (ports) count against the limit with the repeaters.
    let kept = if cx.p.faults.port_load_free {
        0
    } else {
        n.ns.sinks.len() - idx.len()
    };
    let max = max.saturating_sub(kept).max(1);
    let mut cells: Vec<LibCellId> = Vec::new();
    let fan = region::plan_with(n.at, &pts, max, cx.p.unit, cx.p.faults.region_flat, |_| {
        cells.push(low.cell);
        true
    });
    if fan.repeaters.is_empty() {
        return Ok(out);
    }
    #[allow(clippy::cast_precision_loss, reason = "a count of repeaters")]
    let cost = fan.repeaters.len() as f64 * low.area;
    if let Some(to) = fanout_resize(cx, n, f, cost)
        && let Some(inst) = n.inst
    {
        out.edit = Some(Edit::Resize(ResizePlan {
            inst,
            from: n.cell,
            to,
        }));
        out.upstream = n.inputs.iter().filter_map(|i| i.net).collect();
        return Ok(out);
    }
    let bufs: Vec<BufferOut> = fan
        .repeaters
        .iter()
        .enumerate()
        .map(|(j, r)| BufferOut {
            size: j,
            at: r.at,
            items: r.members.clone(),
        })
        .collect();
    let r = plan_buffers(Some(&cx.across()), cx.design, n.id, &pins, &bufs, &cells);
    note_plan(&mut out, cx.design, r);
    Ok(out)
}

/// The resize of the driver for its fanout: the cell of least area of its size group whose own
/// fanout limit (the library's or the constraints', never the fallback of the run, which is the
/// same for every cell) is at or above the fanout of the net, when it adds no more area than
/// `repeaters`, the area of the repeaters of the fanout repair.
fn fanout_resize(cx: &Cx<'_>, n: &Net, f: &Facts, repeaters: f64) -> Option<LibCellId> {
    if n.inst.is_none() || n.fixed || cx.p.faults.resize_slew_only {
        return None;
    }
    // A cell with one output only: a second output would plan its own cell for the same
    // instance, and the fanout of a net that loses that choice is not read again.
    let outputs = cx
        .libs
        .master(n.cell)
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count();
    if outputs != 1 {
        return None;
    }
    let out_name = &cx.libs.master(n.cell).pins[usize::from(n.out_pin)].name;
    let cur_area = cx.libs.master(n.cell).area_um2.unwrap_or(0.0);
    resize_list(cx, n)
        .into_iter()
        .filter(|&c| c != n.cell)
        .filter_map(|c| {
            let m = cx.libs.master(c);
            let pin = m.pins.iter().position(|p| &p.name == out_name)?;
            let limit = cx
                .rd
                .drc
                .pin_limits(&n.nl.driver_sdc, c, u16::try_from(pin).ok()?)
                .max_fanout?;
            let area = m.area_um2.unwrap_or(0.0);
            (limit >= f.fanout).then_some((area, c))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|&(a, _)| a - cur_area <= repeaters)
        .map(|(_, c)| c)
}

/// Takes the plan of the buffers into `out`: the edit, or why there is none. A net with a
/// bidirectional terminal is left whole and counted apart from a plan the hierarchy does not
/// reach.
fn note_plan(
    out: &mut Planned,
    d: &craft_db::Design,
    r: Result<crate::plan::BufferPlan, crate::engine::cross::Left>,
) {
    match r {
        Err(crate::engine::cross::Left::Block(m)) => {
            out.block = Some(crate::engine::cross::module_name(d, m));
            out.left = true;
        }
        Ok(p) => out.edit = Some(Edit::Insert(p)),
        Err(crate::engine::cross::Left::Bidirectional) => out.shape = true,
        Err(_) => out.left = true,
    }
}

/// The in slew the cell `c` is read at on the pin `name`: that of the pin of the driver of the
/// same name, NaN for a pin the driver has not.
fn in_slew_of(n: &Net, name: &str) -> [f64; 2] {
    n.inputs
        .iter()
        .find(|i| i.name == name)
        .map_or([f64::NAN; 2], |i| i.slew)
}

/// The slews at the output pin `out_pin` of `cell` standing for the driver of `n`, per edge, as
/// [`facts`] reads the present cell without a clamped input: the stage of the net with its wire
/// and the driver waveform, at the input slews of the timer.
fn stage_slews(
    cx: &Cx<'_>,
    n: &Net,
    tree: &StageTree,
    cell: LibCellId,
    out_pin: u16,
) -> Result<Vec<f64>, Diagnostic> {
    let d =
        cx.calc
            .driver_stage_detail_on(tree, cell, out_pin, n.nl.driver.0, n.at, &n.ns.sinks)?;
    Ok(d.out_slew_ps.into_iter().filter(|s| !s.is_nan()).collect())
}

/// A cell standing for the driver of a net: what the walk and the checks read of it.
#[derive(Clone, Copy)]
struct Drvr {
    cell: LibCellId,
    out_pin: u16,
    limits: Limits,
}

impl Drvr {
    fn of(n: &Net) -> Drvr {
        Drvr {
            cell: n.cell,
            out_pin: n.out_pin,
            limits: n.limits,
        }
    }
}

/// What the stage of the net gives with a cell standing for its driver, as [`facts`] reads the
/// present cell: at the slews the forward pass leaves at the inputs.
pub(crate) struct Trial {
    /// The slew at the driver pin in ps, 0 for none.
    pub(crate) out_slew: f64,
    /// The load on the driver pin in fF, the larger edge, 0 for none.
    pub(crate) load_ff: f64,
    /// Whether a load pin is over its margined slew limit.
    pub(crate) load_viol: bool,
}

fn trial(
    cx: &Cx<'_>,
    n: &Net,
    tree: &StageTree,
    cell: LibCellId,
    out_pin: u16,
) -> Result<Trial, Diagnostic> {
    let net = TrialNet {
        ns: &n.ns,
        nl: &n.nl,
        at: n.at,
        inputs: &n.inputs,
    };
    stage_trial(cx.calc, &net, tree, cell, out_pin)
}

/// The net of a trial of a resized driver: its sinks, its limits, the place of the driver and
/// the input pins of the driver with their slews.
pub(crate) struct TrialNet<'a> {
    /// The sinks of the net.
    pub(crate) ns: &'a NetStage,
    /// The limits of the net.
    pub(crate) nl: &'a NetLimits,
    /// The place of the driver.
    pub(crate) at: Point,
    /// The input pins of the driver with their slews; none reads the stage at the slews of the
    /// timer.
    pub(crate) inputs: &'a [InSlew],
}

/// The stage of the net `net` with the tree `tree` and `cell` standing for its driver: the one
/// trial of a resized driver, which the design-rule repair and the area recovery share. An
/// input held at its limit, or one the timer has no slew at, reads the stage through each input
/// at its slew, otherwise the stage is read at the slews of the timer.
///
/// # Errors
/// What the stage model reports.
pub(crate) fn stage_trial(
    calc: &StageCalc<'_>,
    net: &TrialNet<'_>,
    tree: &StageTree,
    cell: LibCellId,
    out_pin: u16,
) -> Result<Trial, Diagnostic> {
    let TrialNet { ns, nl, at, inputs } = *net;
    let driver = nl.driver.0;
    let (mut slew, mut load) = (f64::NAN, f64::NAN);
    let mut sinks: Vec<f64> = vec![f64::NAN; ns.sinks.len()];
    let mut take = |d: &sc_buffer::StageDetail| {
        for rf in 0..2 {
            slew = nan_max(slew, d.out_slew_ps[rf]);
            load = nan_max(load, d.load_ff[rf]);
            for (k, w) in d.sink[rf].iter().enumerate() {
                if let Some(s) = sinks.get_mut(k) {
                    *s = nan_max(*s, w.slew_ps);
                }
            }
        }
    };
    if by_inputs(inputs) {
        for i in inputs.iter().filter(|i| i.has_arc) {
            take(&calc.driver_arc_detail_on(
                tree,
                (cell, out_pin, driver),
                at,
                &ns.sinks,
                (i.lib_pin, i.slew),
            )?);
        }
    } else {
        take(&calc.driver_stage_detail_on(tree, cell, out_pin, driver, at, &ns.sinks)?);
    }
    let load_viol = sinks.iter().enumerate().any(|(i, &s)| {
        nl.sinks
            .get(i)
            .and_then(sc_timing::drc::SinkLimit::min_transition)
            .is_some_and(|l| s > l)
    });
    Ok(Trial {
        out_slew: if slew.is_nan() { 0.0 } else { slew },
        load_ff: if load.is_nan() { 0.0 } else { load },
        load_viol,
    })
}

/// A cell the driver may become, with what the decision reads of it.
struct Choice {
    cell: LibCellId,
    drvr: Option<Drvr>,
    area: f64,
    cand: Cand,
    /// The stage of the net with this cell.
    trial: Option<Trial>,
    /// Whether the cell leaves the net without a violation.
    clears: bool,
}

/// The cells the driver of `n` may become: a driver that is a buffer stays in the family of the
/// buffer list (`swappable_data`).
fn resize_list(cx: &Cx<'_>, n: &Net) -> Vec<LibCellId> {
    swappable_data(cx.libs, cx.sizes, cx.bufs, n.cell)
}

/// What the decision reads of the cell `c` standing for the driver of `n` (`Choice`): `tree` is
/// the stage tree of the net, `by_stage` whether the stage slews join the table slews.
#[allow(
    clippy::many_single_char_names,
    reason = "the names of the plans of this module"
)]
fn choice(
    cx: &Cx<'_>,
    n: &Net,
    f: &Facts,
    tree: &StageTree,
    by_stage: bool,
    c: LibCellId,
) -> Result<Choice, Diagnostic> {
    let out_name = &cx.libs.master(n.cell).pins[usize::from(n.out_pin)].name;
    let fanout_ok = f.fanout <= n.limits.max_fanout;
    let m = cx.libs.master(c);
    let out_pin = m
        .pins
        .iter()
        .position(|p| &p.name == out_name)
        .and_then(|p| u16::try_from(p).ok());
    let lim = out_pin.map(|p| cx.rd.drc.pin_limits(&n.nl.driver_sdc, c, p));
    // The arcs at the lumped load, and the driven pin as the timer reads it (the stage
    // with its wire and the waveform of the driver), the figure that decided the net
    // violates: a cell that either one puts over the limit is not taken. With a clamped
    // input the stage is that of a slew no timer has, and the arcs stay the only reading.
    let mut arc_slews = cx.calc.arc_slews_ps(
        c,
        |from| {
            m.pins
                .get(usize::from(from))
                .map_or([f64::NAN; 2], |p| in_slew_of(n, &p.name))
        },
        f.load_ff,
    );
    if let (Some(p), true) = (out_pin, by_stage) {
        arc_slews.extend(stage_slews(cx, n, tree, c, p)?);
    }
    let cand = Cand {
        area: m.area_um2.unwrap_or(0.0),
        limit: lim.and_then(|l| l.max_transition),
        arc_slews,
    };
    // The stage of the net with the cell, which decides whether it clears the net (under
    // the test fault the table slews above decide alone).
    let trial = match out_pin {
        Some(p) if !cx.p.faults.resize_slew_only && !cx.p.faults.resize_table_only => {
            Some(trial(cx, n, tree, c, p)?)
        }
        _ => None,
    };
    let drvr = out_pin.zip(lim).map(|(p, l)| Drvr {
        cell: c,
        out_pin: p,
        limits: Limits {
            max_cap_ff: l.max_cap.unwrap_or(f64::INFINITY),
            max_trans_ps: l.max_transition.unwrap_or(f64::INFINITY),
            max_fanout: l.max_fanout.unwrap_or(n.limits.max_fanout),
        },
    });
    let clears = size::violation(&cand, 0.0) == 0.0
        && trial.as_ref().map_or(cx.p.faults.resize_table_only, |t| {
            !t.load_viol && cand.limit.is_none_or(|l| t.out_slew <= l)
        })
        && drvr.is_some_and(|d| {
            f.load_ff <= d.limits.max_cap_ff && (!fanout_ok || f.fanout <= d.limits.max_fanout)
        });
    Ok(Choice {
        cell: c,
        drvr,
        area: cand.area,
        cand,
        trial,
        clears,
    })
}

/// The candidate of a net: the added area in um2, the new cells and the cell the driver takes.
type Offer = (f64, usize, Option<usize>);

/// The candidate of least added area among the cell `alone` that clears the net, the repeaters
/// behind the present driver and each larger cell of `opts` with its repeaters; the first wins a
/// tie on area and new cells. None when no candidate clears the net.
fn by_area(
    cx: &Cx<'_>,
    n: &Net,
    f: &Facts,
    opts: &[Choice],
    alone: Option<usize>,
    load_over: bool,
) -> Result<Option<Offer>, Diagnostic> {
    let cur_area = cx.libs.master(n.cell).area_um2.unwrap_or(0.0);
    // (added area, new cells, the cell of the driver): the least wins, the first on a tie.
    let offer = |best: &mut Option<Offer>, c: Offer| {
        if best.is_none_or(|b| c.0.total_cmp(&b.0).then(c.1.cmp(&b.1)).is_lt()) {
            *best = Some(c);
        }
    };
    let mut best: Option<Offer> = None;
    if let Some(k) = alone {
        offer(&mut best, (opts[k].area - cur_area, 0, Some(k)));
    }
    let present = Drvr::of(n);
    if let Some((area, cells)) = repeaters_cost(cx, n, &present, f, load_over)? {
        offer(&mut best, (area, cells, None));
    }
    for (k, o) in opts.iter().enumerate() {
        let added = o.area - cur_area;
        if o.clears || added <= 0.0 || best.is_some_and(|b| added >= b.0) {
            continue;
        }
        let (Some(d), Some(t)) = (o.drvr.as_ref(), o.trial.as_ref()) else {
            continue;
        };
        let with = Facts {
            fanout: f.fanout,
            drvr_slew: t.out_slew,
            load_ff: f.load_ff,
            load_viol: t.load_viol,
            clamped: f.clamped,
        };
        if let Some((area, cells)) = repeaters_cost(cx, n, d, &with, t.load_viol)? {
            offer(&mut best, (added + area, cells, Some(k)));
        }
    }
    Ok(best)
}

/// The one decision of the net by area (module doc): the resize of the driver, if the candidate
/// of least added area has one. `hidden`: a load slew was over its limit when the repair first
/// read the net.
///
/// The candidates: the cell of least area of the size group of the driver that clears every
/// violation of the net at its present load (the slew of the driver pin on every arc, the slew
/// of each load pin through the wire, the capacitance limit of the cell, and its fanout limit
/// when the present cell meets its own); the repeaters of the walk behind the present driver;
/// and each larger cell that does not clear the net with the repeaters the walk then asks for.
/// Ties go to the fewer new cells, then to the smaller cell. When nothing clears the net the
/// driver takes the cell of least violation of its own slew (`repairDriverSlew`).
///
/// # Errors
/// What the stage model reports.
pub fn plan_resize(cx: &Cx<'_>, n: &Net, f: &Facts, hidden: bool) -> Result<Planned, Diagnostic> {
    let mut out = Planned::default();
    let (Some(inst), false) = (n.inst, n.fixed) else {
        return Ok(out);
    };
    let faults = &cx.p.faults;
    let limit = n.limits.max_trans_ps;
    let drv_over = limit.is_finite() && f.drvr_slew > limit;
    let cap_over = n.limits.max_cap_ff.is_finite() && f.load_ff > n.limits.max_cap_ff;
    let load_over = f.load_viol || hidden;
    let any = if faults.resize_slew_only {
        drv_over
    } else {
        drv_over || cap_over || load_over
    };
    if !any {
        return Ok(out);
    }
    let list = resize_list(cx, n);
    if list.len() < 2 {
        return Ok(out);
    }
    // The stage of the net is the same for every candidate: its tree is built once.
    let clamped = by_inputs(&n.inputs);
    let by_stage = !clamped && !faults.resize_table_only;
    let tree = cx.calc.stage_tree(n.at, &n.ns.sinks)?;
    let opts: Vec<Choice> = list
        .iter()
        .map(|&c| choice(cx, n, f, &tree, by_stage, c))
        .collect::<Result<_, _>>()?;
    let resize_to = |out: &mut Planned, k: usize, cleared: bool| {
        if opts[k].cell != n.cell {
            out.edit = Some(Edit::Resize(ResizePlan {
                inst,
                from: n.cell,
                to: opts[k].cell,
            }));
            out.upstream = n.inputs.iter().filter_map(|i| i.net).collect();
            out.cleared = cleared.then_some(n.id);
        }
    };
    // The published resize: the least violation of the slew of the driver pin.
    let least = |out: &mut Planned| {
        let cands: Vec<Cand> = opts.iter().map(|o| o.cand.clone()).collect();
        let best = if faults.resize_largest {
            cands
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.area.total_cmp(&b.1.area))
                .map(|(i, _)| i)
        } else {
            size::least_violation(&cands, 0.0)
        };
        if let Some(b) = best {
            resize_to(out, b, false);
        }
    };
    if faults.resize_slew_only || faults.resize_largest {
        least(&mut out);
        return Ok(out);
    }
    // The cell of least area that clears the net, the first in (area, cell) order. It may be
    // smaller than the present cell when the limits of the smaller cell hold the net.
    let alone = (0..opts.len())
        .filter(|&k| opts[k].clears)
        .min_by(|&a, &b| opts[a].area.total_cmp(&opts[b].area));
    if faults.resize_no_area {
        match alone {
            Some(k) => resize_to(&mut out, k, true),
            None => least(&mut out),
        }
        return Ok(out);
    }
    let best = by_area(cx, n, f, &opts, alone, load_over)?;
    match best {
        Some((_, cells, Some(k))) => resize_to(&mut out, k, cells == 0),
        Some((_, _, None)) => {}
        None => least(&mut out),
    }
    Ok(out)
}

/// The area in um2 and the count of the repeaters the walk asks for behind the driver `d` of the
/// net `n`; none when the walk makes none, gives a segment up, or a limit is below what a buffer
/// meets: the repeaters then do not clear the net.
fn repeaters_cost(
    cx: &Cx<'_>,
    n: &Net,
    d: &Drvr,
    f: &Facts,
    repair_load: bool,
) -> Result<Option<(f64, usize)>, Diagnostic> {
    if n.tristate && !cx.p.faults.tristate_tree {
        return Ok(None);
    }
    let Some(w) = walk_net(cx, n, d, f, repair_load)? else {
        return Ok(None);
    };
    if w.cells.is_empty() || !w.stalls.is_empty() || !w.below.is_empty() {
        return Ok(None);
    }
    let area = w
        .cells
        .iter()
        .map(|&c| cx.libs.master(c).area_um2.unwrap_or(0.0))
        .sum();
    Ok(Some((area, w.cells.len())))
}

/// The capacitance at which the output slew of the driver reaches `limit` (`findSlewLoadCap`),
/// the gates read at the target slews of the buffers as the published code reads them.
fn slew_cap(cx: &Cx<'_>, d: &Drvr, limit: f64) -> f64 {
    let res = cx.calc.drive_resistance_pin(d.cell, d.out_pin, None);
    load_at_slew(
        |load| cx.calc.gate_slew_edges_ps(d.cell, d.out_pin, cx.tgt, load),
        limit,
        res,
    )
}

/// The longest wire from the root to a load in database units (`maxLoadWireLength`).
fn max_load_len(b: &Bn) -> i64 {
    match &b.kind {
        Kind::Load(_) => 0,
        Kind::Wire(below) => dist(b.at, below.at) + max_load_len(below),
        Kind::Junction(a, c) => max_load_len(a).max(max_load_len(c)),
        Kind::Buffer(_, below) => max_load_len(below),
    }
}

/// The repeaters of the walk made as cells: the smallest buffer of the ladder that meets the
/// limits of its segment. A rung meets them when the load of the segment is within the
/// capacitance limit of its output pin, and its output slew at that load is within the room of
/// the segment (`Rep::slew_room`) and the limit of its own pin, by both measures: its drive
/// resistance, as the walk judges a driver, and its table, read at the slew limit of its input
/// pin, the slowest input the walk lets the wire in front of it give (the target slews of the
/// buffers when the pin has no limit). When no rung meets them the last one, the strongest, is
/// taken.
struct Repeaters<'a> {
    cx: &'a Cx<'a>,
    /// The generic limits of the net, under which the pins of the buffers are read.
    generic: &'a GenericLimits,
    cells: Vec<LibCellId>,
}

impl Repeaters<'_> {
    /// Whether the buffer `b` of drive resistance `r` meets the limits of the segment of `rep`.
    fn meets(&self, b: &Buf, r: f64, rep: &Rep) -> bool {
        let cx = self.cx;
        let lim = cx.rd.drc.pin_limits(self.generic, b.cell, b.timing.out_pin);
        let load = rep.hint;
        let room = lim
            .max_transition
            .map_or(rep.slew_room, |l| l.min(rep.slew_room));
        if lim.max_cap.is_some_and(|c| load > c) || r * load * cx.p.shape > room {
            return false;
        }
        let in_slew = cx
            .rd
            .drc
            .pin_limits(self.generic, b.cell, b.timing.in_pin)
            .max_transition
            .map_or(cx.tgt, |l| [l, l]);
        cx.calc
            .gate_slew_edges_ps(b.cell, b.timing.out_pin, in_slew, load)
            .is_none_or(|s| s <= room)
    }

    fn smallest(&self, rep: &Rep) -> Option<LibCellId> {
        let cx = self.cx;
        cx.ladder
            .iter()
            .find(|g| self.meets(&cx.bufs[g.buf], g.r, rep))
            .or(cx.ladder.last())
            .map(|g| cx.bufs[g.buf].cell)
    }

    /// The published choice: the cell of the lowest drive, then the buffer whose target load is
    /// nearest the load (`findTargetCell`, then `resizeToTargetSlew`).
    fn nearest(&self, rep: &Rep) -> Option<LibCellId> {
        let cx = self.cx;
        let low = lowest(cx)?;
        let target = |buf: LibCellId, load: f64| {
            if load > 0.0 {
                target_cell_of(cx.calc, cx.bufs, cx.tgt, buf, load)
            } else {
                buf
            }
        };
        let first = target(low.cell, rep.target_load);
        Some(target(first, rep.hint))
    }
}

impl Maker for Repeaters<'_> {
    fn make(&mut self, rep: &Rep) -> Option<Rpt> {
        let cx = self.cx;
        let cell = if cx.p.faults.buffer_nearest_load {
            self.nearest(rep)?
        } else {
            self.smallest(rep)?
        };
        let bt = cx.calc.buffer_timing(cell)?;
        let none = GenericLimits {
            cap: None,
            fanout: None,
            transition: None,
        };
        let max_slew = cx
            .rd
            .drc
            .pin_limits(&none, cell, bt.in_pin)
            .max_transition
            .unwrap_or(f64::INFINITY);
        self.cells.push(cell);
        Some(Rpt {
            cap: bt.in_cap_ff,
            fanout: bt.in_fanout_load.unwrap_or(1.0),
            max_slew,
        })
    }
}

/// The limits no buffer can meet (`PreChecks`): a load whose slew limit is below the best slew a
/// buffer gives at its capacitance, a driver whose capacitance limit is below the smallest input
/// capacitance of a buffer; each as the limit and what a buffer gives.
fn limits_below(cx: &Cx<'_>, d: &Drvr, loads: &[LoadIn]) -> Vec<(f64, f64)> {
    let p = cx.p;
    let mut below = Vec::new();
    let tgt_in = cx.tgt[0].max(cx.tgt[1]);
    for l in loads {
        let best = cx
            .bufs
            .iter()
            .filter_map(|b| {
                cx.calc
                    .gate_slew_ps(b.cell, b.timing.out_pin, tgt_in, l.cap)
            })
            .fold(f64::INFINITY, f64::min);
        if best.is_finite() && l.max_slew < best {
            below.push((l.max_slew, best));
        }
    }
    if d.limits.max_cap_ff.is_finite() && d.limits.max_cap_ff < p.min_buf_cap {
        below.push((d.limits.max_cap_ff, p.min_buf_cap));
    }
    below
}

/// The least and the largest capacitance limit of the output pins of the buffers a repeater may
/// be, in fF, under the generic limits of the net `n`: infinite for a buffer without one, and
/// `(inf, 0)` with no buffers. The walk makes a repeater of a buffer of `cx.bufs` only, so they
/// are taken over them: any of them drives its segment within the least.
fn repeater_cap_limits(cx: &Cx<'_>, n: &Net) -> (f64, f64) {
    cx.bufs
        .iter()
        .map(|b| {
            cx.rd
                .drc
                .pin_limits(&n.nl.generic, b.cell, b.timing.out_pin)
                .max_cap
                .unwrap_or(f64::INFINITY)
        })
        .fold((f64::INFINITY, 0.0), |(lo, hi), l| (lo.min(l), hi.max(l)))
}

/// The inputs of the walk of the net `n`: the drive resistance of the driver (an input port has
/// its driving cell's, none without one, and the walk floors it at the strongest buffer's) and
/// the capacitance limit less the capacitance of the port loads that stay on the driver and are
/// not in the tree ([`port_in_reach`]). A limit those use up is 0, which the walk reads as no
/// capacitance rule on a wire; the published tree counts every port as a load, which is the
/// deviation.
fn walk_env(
    cx: &Cx<'_>,
    n: &Net,
    d: &Drvr,
    wire: (f64, f64),
    max_cap: f64,
    idx: &[usize],
) -> wire::Env {
    let p = cx.p;
    let port_cap: f64 = (0..n.ns.sinks.len())
        .filter(|i| !idx.contains(i))
        .map(|i| n.ns.sinks[i].cap_ff)
        .sum();
    let r_drvr = match (n.port, n.cut) {
        (Some(port), _) => cx
            .rd
            .drc
            .port_driving_cell(port)
            .map_or(0.0, |(c, pin)| cx.calc.drive_resistance_pin(c, pin, None)),
        // The seeded pin is an ideal ramp, as the timer times it.
        (None, Some(_)) => 0.0,
        (None, None) => cx.calc.drive_resistance_pin(d.cell, d.out_pin, None),
    };
    wire::Env {
        r_drvr,
        r_strongest: if n.port.is_some() && p.faults.port_no_floor {
            0.0
        } else {
            p.r_strongest
        },
        shape: p.shape,
        wire,
        max_cap: (max_cap - port_cap).max(0.0),
        rep_max_cap: Some(repeater_cap_limits(cx, n).0)
            .filter(|l| l.is_finite())
            .unwrap_or(0.0),
        max_length: p.max_length,
        slew_margin_pct: 0.0,
        faults: p.faults.walk,
    }
}

/// The repeaters the walk asks for on a net, as cells.
struct NetWalk {
    /// The repeaters in creation order.
    reps: Vec<Rep>,
    /// The cell of each.
    cells: Vec<LibCellId>,
    /// The segments given up.
    stalls: Vec<Stall>,
    /// The limits below what a buffer meets.
    below: Vec<(f64, f64)>,
    /// The pin of each load of the walk, none for the output port.
    pins: Vec<Option<PinId>>,
    /// The output port among the loads of the walk, by its place in `pins`.
    port: Option<PortLoad>,
}

/// The walk over the Steiner tree of the net `n` with `d` standing for its driver and `f` the
/// figures of the net with it; none when the net has nothing to repair or cannot be walked.
/// `repair_load`: a load slew is over its limit.
fn walk_net(
    cx: &Cx<'_>,
    n: &Net,
    d: &Drvr,
    f: &Facts,
    repair_load: bool,
) -> Result<Option<NetWalk>, Diagnostic> {
    let p = cx.p;
    let mut max_cap = f64::INFINITY;
    let mut repair_cap = false;
    let slew_limit = d.limits.max_trans_ps;
    if n.inst.is_some()
        && slew_limit.is_finite()
        && f.drvr_slew > slew_limit
        && !p.faults.no_slew_cap
    {
        max_cap = slew_cap(cx, d, slew_limit);
        repair_cap = true;
    }
    if d.limits.max_cap_ff.is_finite() {
        let lim = d.limits.max_cap_ff;
        if f.load_ff > lim {
            max_cap = lim;
            repair_cap = true;
        }
    }
    let (idx, port) = walk_loads(cx, n);
    if idx.is_empty() {
        return Ok(None);
    }
    let loads: Vec<LoadIn> = idx
        .iter()
        .map(|&i| LoadIn {
            at: n.ns.sinks[i].at,
            cap: n.ns.sinks[i].cap_ff,
            fanout: 1.0,
            max_slew: n
                .nl
                .sinks
                .get(i)
                .and_then(sc_timing::drc::SinkLimit::min_transition)
                .unwrap_or(f64::INFINITY),
            slack: None,
        })
        .collect();
    let pins: Vec<Option<PinId>> = idx.iter().map(|&i| n.sink_pins[i]).collect();
    let tree = tree_of(n.at, &loads)?;
    // The planning rate of the net: the detour factor of the sinks the timer counts, pins and
    // ports, and the table at the detoured length of the tree of the plan (`tree_of`) over all
    // of them. The tree the plan walks leaves out a port load that stays on the driver, so a net
    // with one asks for the tree of the whole net too.
    let (length, sinks) = if p.faults.plan_one_sink {
        (tree.length(), 1)
    } else if loads.len() == n.ns.sinks.len() || p.faults.plan_pin_loads {
        (tree.length(), loads.len())
    } else {
        let all: Vec<LoadIn> =
            n.ns.sinks
                .iter()
                .map(|s| LoadIn {
                    at: s.at,
                    cap: s.cap_ff,
                    fanout: 1.0,
                    max_slew: f64::INFINITY,
                    slack: None,
                })
                .collect();
        (tree_of(n.at, &all)?.length(), all.len())
    };
    let Some(wire) = cx.calc.wire_rc_per_dbu_at(length, sinks) else {
        return Ok(None);
    };
    let Some(root) = from_tree(&tree, &loads, wire, p.shape) else {
        return Ok(None);
    };
    let repair_wire = p.max_length > 0 && max_load_len(&root) > p.max_length;
    if !(repair_cap || repair_load || repair_wire) {
        return Ok(None);
    }
    let below = limits_below(cx, d, &loads);
    let env = walk_env(cx, n, d, wire, max_cap, &idx);
    let mut maker = Repeaters {
        cx,
        generic: &n.nl.generic,
        cells: Vec::new(),
    };
    let Ok(walked) = wire::repair(&env, &root, &mut maker) else {
        return Ok(Some(NetWalk {
            reps: Vec::new(),
            cells: Vec::new(),
            stalls: Vec::new(),
            below,
            pins,
            port,
        }));
    };
    Ok(Some(NetWalk {
        reps: walked.reps,
        cells: maker.cells,
        stalls: walked.stalls,
        below,
        pins,
        port,
    }))
}

/// The repair of the Steiner tree of the net: repeaters where the wire so far breaks the slew,
/// the capacitance or the length (`repairNet` on the buffered net). `hidden`: a load slew was over
/// its limit when the repair began, which the clamp of the published repair hides.
///
/// # Errors
/// What the stage model reports.
pub fn plan_tree(cx: &Cx<'_>, n: &Net, f: &Facts, hidden: bool) -> Result<Planned, Diagnostic> {
    let mut out = Planned::default();
    if n.tristate && !cx.p.faults.tristate_tree {
        return Ok(out);
    }
    let Some(w) = walk_net(cx, n, &Drvr::of(n), f, f.load_viol || hidden)? else {
        return Ok(out);
    };
    out.below = w.below;
    out.stalls = w.stalls;
    if w.reps.is_empty() {
        return Ok(out);
    }
    let bufs: Vec<BufferOut> = w
        .reps
        .iter()
        .enumerate()
        .map(|(j, r)| BufferOut {
            size: j,
            at: r.at,
            items: r.items.clone(),
        })
        .collect();
    // A repeater in front of the output port drives the net of the port.
    let front = w
        .port
        .filter(|p| bufs.iter().any(|b| b.items.contains(&Item::Load(p.sink))));
    let across = cx.across();
    let r = match front {
        Some(p) => plan_with_port(&across, cx.design, n.id, &w.pins, &bufs, &w.cells, p),
        None => plan_buffers(Some(&across), cx.design, n.id, &w.pins, &bufs, &w.cells),
    };
    note_plan(&mut out, cx.design, r);
    out.redriven = front.filter(|_| out.edit.is_some()).map(|p| p.driver);
    Ok(out)
}

/// Whether a load of the graph net `flat`, a pin or an output port, is farther from the driver than `max_length` along
/// the Steiner tree (`needRepairWire`). A load whose distance in the plane is over it is, whatever
/// the tree; the tree is made for the others.
#[must_use]
pub fn too_long(rd: &DrcReader<'_>, calc: &StageCalc<'_>, flat: u32, max_length: i64) -> bool {
    if rd.drc.net_kind(flat) != NetKind::Data {
        return false;
    }
    let Some(ns) = rd.drc.net_stage(flat, rd.at) else {
        return false;
    };
    let Some(at) = ns.at else {
        return false;
    };
    let loads: Vec<LoadIn> = ns
        .sinks
        .iter()
        .map(|s| LoadIn {
            at: s.at,
            cap: s.cap_ff,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            slack: None,
        })
        .collect();
    if loads.is_empty() {
        return false;
    }
    if loads.iter().any(|l| dist(at, l.at) > max_length) {
        return true;
    }
    let Ok(tree) = tree_of(at, &loads) else {
        return false;
    };
    // A length reads no rate: the wire only gives the tree its capacitance, which is not read
    // here. A calculation with no wire has no net to walk, as in `walk_net`.
    if calc.wire_rc_per_dbu().is_none() {
        return false;
    }
    from_tree(&tree, &loads, (0.0, 0.0), 1.0).is_some_and(|r| max_load_len(&r) > max_length)
}
