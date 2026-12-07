//! The plan of one driver net: what the three sub-waves of the design-rule repair read of it and
//! the edit each makes (`RepairDesign::repairNet` \[@openroad-rsz-design-code\]).
//!
//! - [`plan_fanout`]: the fanout repair, repeaters by bisection of the load box (`region`).
//! - [`plan_resize`]: the driver takes the cell of least violation (`size`).
//! - [`plan_tree`]: the repair of the Steiner tree of the net from its loads to its driver
//!   (`wire`), for a load slew, a capacitance, or a length.
//!
//! A plan reads the timer shared (`Reader`, `StageCalc`) and the design, and makes plain data, so
//! the nets of a sub-wave are planned in parallel. The memory of a plan is the arrays of its own
//! net: the sinks, the Steiner tree, the repeaters.
//!
//! The forward clamp of the published repair: a load pin whose slew is over its limit is read at
//! the limit, so a driver is not resized for an input slew its own driver will repair. Our timer
//! is not changed; the clamp is in the read of the driver's arcs ([`open`]).

use sc_api::diag::Diagnostic;
use sc_buffer::Sizes;
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId, PinId, PortId};
use sc_db::library::PinDirection;
use sc_db::{Design, LibSet, PlaceStatus};
use sc_timing::Scenario;
use sc_timing::drc::{GenericLimits, NetKind, NetLimits};
use sc_timing::stage::{NetStage, StageCalc};
use sc_timing::types::{El, VertexId};

use super::region;
use super::size::{self, Cand};
use super::wire::{self, Faults, Maker, Rep, Rpt, Stall};
use crate::buffers::Buf;
use crate::engine::buftree::{Bn, BufferOut, Kind, LoadIn, dist, from_tree};
use crate::engine::elmore::load_at_slew;
use crate::engine::family::Edit;
use crate::engine::moves::{swappable, target_cell_of};
use crate::engine::read::Reader;
use crate::engine::rebuf::{plan as plan_buffers, tree_of};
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
    /// A resize takes the largest cell.
    pub resize_largest: bool,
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
    pub rd: &'a Reader<'a>,
    /// The stage model of the timer at the input slews of the timer.
    pub calc: &'a StageCalc<'a>,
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
    /// The target slews of the buffers.
    pub tgt: [f64; 2],
    /// The shared parameters.
    pub p: &'a Params,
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
    /// The segments the walk gave up.
    pub stalls: Vec<Stall>,
    /// The limits below what the strongest buffer meets: the limit and the best the buffers give.
    pub below: Vec<(f64, f64)>,
    /// A plan the edit could not make: loads in other modules that the plan across modules does
    /// not reach.
    pub left: bool,
    /// The nets on the input pins of a resized driver, with their level.
    pub upstream: Vec<(NetId, u32)>,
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

fn nan_max(a: f64, b: f64) -> f64 {
    if a.is_nan() { b } else { a.max(b) }
}

/// How far up the cone of a clamped pin the forward pass is followed.
const FORWARD_DEPTH: u32 = 8;

/// `l`, a limit the timer margined, without its margin.
fn unmargined(cx: &Cx<'_>, l: f64) -> f64 {
    l / (1.0 - cx.p.timer_slew_margin / 100.0)
}

/// The transition limit of the load pin at vertex `v` of the graph net `flat`, with no margin
/// (`maxInputSlew`; the timer resolves the library default for a pin that has none).
fn pin_limit(cx: &Cx<'_>, flat: u32, v: u32) -> Option<f64> {
    let nl = cx.rd.drc.net_limits(cx.rd.ix, flat)?;
    nl.sinks
        .iter()
        .find(|s| s.vertex.0 == v)
        .and_then(sc_timing::drc::SinkLimit::min_transition)
        .map(|l| unmargined(cx, l))
}

fn same(a: [f64; 2], b: [f64; 2]) -> bool {
    a.iter()
        .zip(&b)
        .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
}

/// The slew at the load pin `v` of the net `flat` in the timer, and the slew the forward pass of
/// the published repair leaves there: each load pin is visited in level order, and when either
/// edge is over the limit of the pin, both are set to the limit, and the pins behind it are timed
/// from that. Our timer is not changed: the pin is read from the driver in front, whose own inputs
/// are read the same way ([`recompute`]).
fn forward_slew(
    cx: &Cx<'_>,
    v: u32,
    flat: Option<u32>,
    depth: u32,
) -> Result<([f64; 2], [f64; 2]), Diagnostic> {
    let raw = cx.rd.tr.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
    let Some(flat) = flat else {
        return Ok((raw, raw));
    };
    if cx.p.faults.no_clamp {
        return Ok((raw, raw));
    }
    let s = if depth < FORWARD_DEPTH {
        recompute(cx, v, flat, depth)?.unwrap_or(raw)
    } else {
        raw
    };
    let clamped = match pin_limit(cx, flat, v) {
        Some(l) if s.iter().any(|&x| x > l) => [l, l],
        _ => s,
    };
    Ok((raw, clamped))
}

/// Whether an input pin of the instance `inst` has a slew over its limit in the timer.
fn raw_over(cx: &Cx<'_>, inst: InstId, cell: LibCellId) -> Result<bool, Diagnostic> {
    let (rd, d) = (cx.rd, cx.design);
    let m = cx.libs.master(cell);
    for q in d.pins_of(inst) {
        let Some(lp) = rd.tr.leaf_pin(Scenario(0), q, rd.at) else {
            continue;
        };
        if m.pins.get(usize::from(lp.lib_pin)).map(|p| p.direction) != Some(PinDirection::Input) {
            continue;
        }
        let Some(flat) = (*d.pins.net.get(q.raw())).and_then(|n| rd.tr.flat_net(n)) else {
            continue;
        };
        let raw = rd.tr.timer().slew_ready(VertexId(lp.vertex), Scenario(0))?[El::Late.idx()];
        if pin_limit(cx, flat, lp.vertex).is_some_and(|l| raw.iter().any(|&x| x > l)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The slew at the load pin `v` of the net `flat` when the driver in front has an input over its
/// limit: the driver is read again with its inputs as the forward pass leaves them, and the pin
/// takes the slew of its wire. `None` when no input of that driver is over its limit (the slew
/// of the timer stands), so the walk up the cone follows the violating pins only.
fn recompute(cx: &Cx<'_>, v: u32, flat: u32, depth: u32) -> Result<Option<[f64; 2]>, Diagnostic> {
    let rd = cx.rd;
    let (Some(ns), Some(nl)) = (
        rd.drc.net_stage(flat, rd.at),
        rd.drc.net_limits(rd.ix, flat),
    ) else {
        return Ok(None);
    };
    let (Some((pin, cell, out_pin)), Some(at)) = (ns.driver, ns.at) else {
        return Ok(None);
    };
    let Some(idx) = ns.sink_vertex.iter().position(|&x| x == v) else {
        return Ok(None);
    };
    let inst = *cx.design.pins.inst.get(pin.raw());
    if !raw_over(cx, inst, cell)? {
        return Ok(None);
    }
    let mut s = [f64::NAN; 2];
    for i in input_slews(cx, inst, cell, depth + 1)? {
        let d = cx.calc.driver_arc_detail(
            cell,
            out_pin,
            nl.driver.0,
            at,
            &ns.sinks,
            i.lib_pin,
            i.slew,
        )?;
        for (sr, sink) in s.iter_mut().zip(&d.sink) {
            if let Some(w) = sink.get(idx) {
                *sr = nan_max(*sr, w.slew_ps);
            }
        }
    }
    Ok((!s.iter().all(|x| x.is_nan())).then_some(s))
}

/// The input pins of the instance `inst` of `cell` with the slews the forward pass leaves.
fn input_slews(
    cx: &Cx<'_>,
    inst: InstId,
    cell: LibCellId,
    depth: u32,
) -> Result<Vec<InSlew>, Diagnostic> {
    let (rd, d) = (cx.rd, cx.design);
    let m = cx.libs.master(cell);
    let mut out = Vec::new();
    for q in d.pins_of(inst) {
        let Some(lp) = rd.tr.leaf_pin(Scenario(0), q, rd.at) else {
            continue;
        };
        let Some(pin) = m.pins.get(usize::from(lp.lib_pin)) else {
            continue;
        };
        if pin.direction != PinDirection::Input {
            continue;
        }
        let net = *d.pins.net.get(q.raw());
        let flat_in = net.and_then(|n| rd.tr.flat_net(n));
        let (raw, slew) = forward_slew(cx, lp.vertex, flat_in, depth)?;
        out.push(InSlew {
            name: pin.name.clone(),
            lib_pin: lp.lib_pin,
            slew,
            over: !same(raw, slew),
            net: net
                .zip(flat_in)
                .map(|(n, f)| (n, rd.tr.net_level(f).unwrap_or(0))),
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
    let tr = &rd.tr;
    let Some(flat) = tr.flat_net(id) else {
        return Ok(None);
    };
    if tr.net_kind(flat) != NetKind::Data {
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
    let Some((port, cell, out_pin, mut limits)) = rd.driver_of(flat, &ns, &nl) else {
        return Ok(None);
    };
    // An input port is a driver of the fanout check as a cell is (`checkFanout` of the published
    // resizer takes the pin of a port): the limit of the net, which is `set_max_fanout`, else the
    // fallback of the run, and none without both.
    if port.is_some() && !cx.p.faults.port_no_fanout {
        limits.max_fanout = nl.fanout.map_or(f64::INFINITY, |l| l.0);
    }
    let d = cx.design;
    let (inst, drv_net) = match ns.driver {
        Some((pin, _, _)) => (
            Some(*d.pins.inst.get(pin.raw())),
            *d.pins.net.get(pin.raw()),
        ),
        None => (None, None),
    };
    let (mut fixed, mut tristate) = (true, false);
    let mut inputs = Vec::new();
    if let Some(i) = inst {
        let m = cx.libs.master(cell);
        fixed = *d.insts.status.get(i.raw()) == PlaceStatus::Fixed
            || m.class != sc_db::library::MasterClass::Core;
        tristate = m
            .pins
            .get(usize::from(out_pin))
            .is_some_and(|p| p.three_state.is_some());
        inputs = input_slews(cx, i, cell, 0)?;
    }
    let sink_pins = ns
        .sink_vertex
        .iter()
        .map(|&v| tr.vertex_pin(VertexId(v)))
        .collect();
    Ok(Some(Net {
        id: drv_net.unwrap_or_else(|| root_net(cx, id)),
        flat,
        ns,
        nl,
        at,
        port,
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
/// slews the forward pass leaves at its inputs; a pin over its limit is then set to the limit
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
    let clamped_inputs = n.inputs.iter().any(|i| i.over);
    if n.inst.is_some() {
        let driver = n.nl.driver.0;
        if clamped_inputs {
            for i in &n.inputs {
                let d = cx.calc.driver_arc_detail(
                    n.cell,
                    n.out_pin,
                    driver,
                    n.at,
                    &n.ns.sinks,
                    i.lib_pin,
                    i.slew,
                )?;
                take(&d, &mut sink_slew);
            }
        } else {
            let d = cx
                .calc
                .driver_stage_detail(n.cell, n.out_pin, driver, n.at, &n.ns.sinks)?;
            take(&d, &mut Vec::new());
        }
    } else if let Some(p) = n.port
        && let Some(d) =
            rd.tr
                .port_stage_detail(Scenario(0), p, n.at, &n.ns.sinks, !rd.tr.has_wire_model())?
    {
        take(&d, &mut Vec::new());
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
        let s = match sink_slew.get(i) {
            Some(s) if clamped_inputs => *s,
            _ => rd.tr.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()],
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
    let mut cells: Vec<LibCellId> = Vec::new();
    let fan = region::plan_with(n.at, &pts, max, cx.p.unit, cx.p.faults.region_flat, |_| {
        cells.push(low.cell);
        true
    });
    if fan.repeaters.is_empty() {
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
    out.edit = plan_buffers(Some(&cx.across()), cx.design, n.id, &pins, &bufs, &cells)
        .ok()
        .map(Edit::Insert);
    out.left = out.edit.is_none();
    Ok(out)
}

/// The in slew the cell `c` is read at on the pin `name`: that of the pin of the driver of the
/// same name, NaN for a pin the driver has not.
fn in_slew_of(n: &Net, name: &str) -> [f64; 2] {
    n.inputs
        .iter()
        .find(|i| i.name == name)
        .map_or([f64::NAN; 2], |i| i.slew)
}

/// The resize of the driver for its output slew: of every swappable cell, the one with the least
/// violation at the present load, ties by area (`repairDriverSlew`); every arc to every output
/// of the cell counts.
///
/// # Errors
/// What the stage model reports.
pub fn plan_resize(cx: &Cx<'_>, n: &Net, f: &Facts) -> Result<Planned, Diagnostic> {
    let mut out = Planned::default();
    let (Some(inst), false) = (n.inst, n.fixed) else {
        return Ok(out);
    };
    let limit = n.limits.max_trans_ps;
    if !(limit.is_finite() && f.drvr_slew > limit) {
        return Ok(out);
    }
    let list = swappable(cx.libs, cx.sizes, n.cell);
    if list.len() < 2 {
        return Ok(out);
    }
    let out_name = &cx.libs.master(n.cell).pins[usize::from(n.out_pin)].name;
    let cands: Vec<Cand> = list
        .iter()
        .map(|&c| {
            let m = cx.libs.master(c);
            let pin = m.pins.iter().position(|p| &p.name == out_name);
            let lim = pin
                .and_then(|p| u16::try_from(p).ok())
                .and_then(|p| cx.rd.drc.pin_limits(&n.nl.driver_sdc, c, p).max_transition);
            Cand {
                area: m.area_um2.unwrap_or(0.0),
                limit: lim,
                arc_slews: cx.calc.arc_slews_ps(
                    c,
                    |from| {
                        m.pins
                            .get(usize::from(from))
                            .map_or([f64::NAN; 2], |p| in_slew_of(n, &p.name))
                    },
                    f.load_ff,
                ),
            }
        })
        .collect();
    let best = if cx.p.faults.resize_largest {
        cands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.area.total_cmp(&b.1.area))
            .map(|(i, _)| i)
    } else {
        size::least_violation(&cands, 0.0)
    };
    let Some(best) = best else {
        return Ok(out);
    };
    if list[best] != n.cell {
        out.edit = Some(Edit::Resize(ResizePlan {
            inst,
            from: n.cell,
            to: list[best],
        }));
        out.upstream = n.inputs.iter().filter_map(|i| i.net).collect();
    }
    Ok(out)
}

/// The capacitance at which the output slew of the driver reaches `limit` (`findSlewLoadCap`),
/// the gates read at the target slews of the buffers as the published code reads them.
fn slew_cap(cx: &Cx<'_>, n: &Net, limit: f64) -> f64 {
    let res = cx.calc.drive_resistance_pin(n.cell, n.out_pin, None);
    load_at_slew(
        |load| cx.calc.gate_slew_edges_ps(n.cell, n.out_pin, cx.tgt, load),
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

/// The repeaters of the walk made as cells: the cell of the lowest drive, then the cell of its
/// footprint nearest the load it drives (`findTargetCell`, then `resizeToTargetSlew`).
struct Repeaters<'a> {
    cx: &'a Cx<'a>,
    cells: Vec<LibCellId>,
}

impl Maker for Repeaters<'_> {
    fn make(&mut self, rep: &Rep) -> Option<Rpt> {
        let cx = self.cx;
        let low = lowest(cx)?;
        let target = |buf: LibCellId, load: f64| {
            if load > 0.0 {
                target_cell_of(cx.calc, cx.bufs, cx.sizes, cx.tgt, buf, load)
            } else {
                buf
            }
        };
        let first = target(low.cell, rep.target_load);
        let cell = target(first, rep.hint);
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
fn limits_below(cx: &Cx<'_>, n: &Net, loads: &[LoadIn]) -> Vec<(f64, f64)> {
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
    if n.limits.max_cap_ff.is_finite() && n.limits.max_cap_ff < p.min_buf_cap {
        below.push((n.limits.max_cap_ff, p.min_buf_cap));
    }
    below
}

/// The inputs of the walk of the net `n`: the drive resistance of the driver (an input port has
/// its driving cell's, none without one, and the walk floors it at the strongest buffer's) and
/// the capacitance limit less the capacitance of the loads that are ports, which stay on the
/// driver and are not in the tree. A limit the ports use up is 0, which the walk reads as no
/// capacitance rule on a wire; the published tree counts the port as a load, which is the
/// deviation.
fn walk_env(cx: &Cx<'_>, n: &Net, wire: (f64, f64), max_cap: f64, idx: &[usize]) -> wire::Env {
    let p = cx.p;
    let port_cap: f64 = (0..n.ns.sinks.len())
        .filter(|i| !idx.contains(i))
        .map(|i| n.ns.sinks[i].cap_ff)
        .sum();
    let r_drvr = match n.port {
        Some(port) => cx
            .rd
            .tr
            .port_driving_cell(port)
            .map_or(0.0, |(c, pin)| cx.calc.drive_resistance_pin(c, pin, None)),
        None => cx.calc.drive_resistance_pin(n.cell, n.out_pin, None),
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
        max_length: p.max_length,
        slew_margin_pct: 0.0,
        faults: p.faults.walk,
    }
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
    let p = cx.p;
    let mut max_cap = f64::INFINITY;
    let mut repair_cap = false;
    let slew_limit = n.limits.max_trans_ps;
    if n.inst.is_some()
        && slew_limit.is_finite()
        && f.drvr_slew > slew_limit
        && !p.faults.no_slew_cap
    {
        max_cap = slew_cap(cx, n, slew_limit);
        repair_cap = true;
    }
    let repair_load = f.load_viol || hidden;
    if n.limits.max_cap_ff.is_finite() {
        let lim = n.limits.max_cap_ff;
        if f.load_ff > lim {
            max_cap = lim;
            repair_cap = true;
        }
    }
    let idx = pin_loads(n);
    if idx.is_empty() {
        return Ok(out);
    }
    let Some(wire) = cx.calc.wire_rc_per_dbu() else {
        return Ok(out);
    };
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
    let Some(root) = from_tree(&tree, &loads, wire, p.shape) else {
        return Ok(out);
    };
    let repair_wire = p.max_length > 0 && max_load_len(&root) > p.max_length;
    if !(repair_cap || repair_load || repair_wire) {
        return Ok(out);
    }
    out.below = limits_below(cx, n, &loads);
    let env = walk_env(cx, n, wire, max_cap, &idx);
    let mut maker = Repeaters {
        cx,
        cells: Vec::new(),
    };
    let Ok(walked) = wire::repair(&env, &root, &mut maker) else {
        return Ok(out);
    };
    out.stalls = walked.stalls;
    if walked.reps.is_empty() {
        return Ok(out);
    }
    let bufs: Vec<BufferOut> = walked
        .reps
        .iter()
        .enumerate()
        .map(|(j, r)| BufferOut {
            size: j,
            at: r.at,
            items: r.items.clone(),
        })
        .collect();
    out.edit = plan_buffers(
        Some(&cx.across()),
        cx.design,
        n.id,
        &pins,
        &bufs,
        &maker.cells,
    )
    .ok()
    .map(Edit::Insert);
    out.left = out.edit.is_none();
    Ok(out)
}

/// Whether a pin load of the graph net `flat` is farther from the driver than `max_length` along
/// the Steiner tree (`needRepairWire`). A load whose distance in the plane is over it is, whatever
/// the tree; the tree is made for the others.
#[must_use]
pub fn too_long(rd: &Reader<'_>, wire: (f64, f64), flat: u32, max_length: i64) -> bool {
    if rd.tr.net_kind(flat) != NetKind::Data {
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
        .zip(&ns.sink_vertex)
        .filter(|(_, v)| rd.tr.vertex_pin(VertexId(**v)).is_some())
        .map(|(s, _)| LoadIn {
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
    from_tree(&tree, &loads, wire, 1.0).is_some_and(|r| max_load_len(&r) > max_length)
}
