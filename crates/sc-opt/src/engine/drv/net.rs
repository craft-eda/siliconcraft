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
use crate::engine::buftree::{Bn, BufferOut, Item, Kind, LoadIn, dist, from_tree};
use crate::engine::elmore::{load_at_slew, margined};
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
    /// The walk's faults.
    pub walk: Faults,
}

/// What the plans of a repair share.
pub struct Params {
    /// The margin of the slew limits in percent (`-slew_margin`).
    pub slew_margin: f64,
    /// The margin of the capacitance limits in percent (`-cap_margin`).
    pub cap_margin: f64,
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
    /// The libraries.
    pub libs: &'a LibSet,
    /// The cells of a footprint.
    pub sizes: &'a Sizes,
    /// The buffers a repeater may be, the pruned list: the lowest drive is the last.
    pub bufs: &'a [Buf],
    /// The target slews of the buffers.
    pub tgt: [f64; 2],
    /// The level of each net of the graph (0 for a net with no levelled driver).
    pub levels: &'a [u32],
    /// The shared parameters.
    pub p: &'a Params,
}

/// The slew at an input pin of the driver, as the repair reads it.
pub struct InSlew {
    /// The name of the library pin.
    pub name: String,
    /// The index of the library pin.
    pub lib_pin: u16,
    /// The late slew per edge in ps, clamped to the limit of the pin.
    pub slew: [f64; 2],
    /// Whether the slew of the timer is over the limit of the pin.
    pub over: bool,
    /// The net on the pin and its level, to repair next when a resize loads it more.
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
    /// A plan the edit could not make: a load in another module of the net.
    pub left: bool,
    /// The nets on the input pins of a resized driver, with their level.
    pub upstream: Vec<(NetId, u32)>,
    /// The nets whose repeaters were made, to repair as drivers of the level.
    pub violation: bool,
}

/// What a net violates now.
pub struct Facts {
    /// The fanout load of the net.
    pub fanout: f64,
    /// The slew at the driver pin in ps, at the clamped input slews.
    pub drvr_slew: f64,
    /// The load on the driver pin in fF.
    pub load_ff: f64,
    /// Whether a load pin has a slew over its limit.
    pub load_viol: bool,
}

fn nan_max(a: f64, b: f64) -> f64 {
    if a.is_nan() { b } else { a.max(b) }
}

fn finite(x: f64) -> bool {
    x.is_finite()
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
    let Some((port, cell, out_pin, limits)) = rd.driver_of(flat, &ns, &nl) else {
        return Ok(None);
    };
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
        for q in d.pins_of(i) {
            let Some(lp) = tr.leaf_pin(Scenario(0), q, rd.at) else {
                continue;
            };
            let Some(pin) = m.pins.get(usize::from(lp.lib_pin)) else {
                continue;
            };
            if pin.direction != PinDirection::Input {
                continue;
            }
            let net = *d.pins.net.get(q.raw());
            let flat_in = net.and_then(|n| tr.flat_net(n));
            let raw = tr.timer().slew_ready(VertexId(lp.vertex), Scenario(0))?[El::Late.idx()];
            let limit = flat_in
                .and_then(|f| rd.drc.net_limits(rd.ix, f))
                .and_then(|l| {
                    l.sinks
                        .iter()
                        .find(|s| s.vertex.0 == lp.vertex)
                        .and_then(sc_timing::drc::SinkLimit::min_transition)
                });
            let over = limit.is_some_and(|l| raw.iter().any(|&s| s > l));
            let slew = match limit {
                Some(l) if !cx.p.faults.no_clamp => raw.map(|s| if s > l { l } else { s }),
                _ => raw,
            };
            inputs.push(InSlew {
                name: pin.name.clone(),
                lib_pin: lp.lib_pin,
                slew,
                over,
                net: net
                    .zip(flat_in)
                    .map(|(n, f)| (n, cx.levels.get(f as usize).copied().unwrap_or(0))),
            });
        }
    }
    let sink_pins = ns
        .sink_vertex
        .iter()
        .map(|&v| tr.vertex_pin(VertexId(v)))
        .collect();
    Ok(Some(Net {
        id: drv_net.unwrap_or(id),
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

/// The figures of the net now.
///
/// # Errors
/// What the stage model reports.
pub fn facts(cx: &Cx<'_>, n: &Net) -> Result<Facts, Diagnostic> {
    let rd = cx.rd;
    let (mut load_ff, mut slew) = (0.0_f64, f64::NAN);
    if n.inst.is_some() {
        let driver = n.nl.driver.0;
        if n.inputs.iter().any(|i| i.over) {
            // The clamped read: each arc at the slew of its pin, clamped to the pin's limit.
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
                for rf in 0..2 {
                    slew = nan_max(slew, d.out_slew_ps[rf]);
                    load_ff = nan_max(load_ff, d.load_ff[rf]);
                }
            }
        } else {
            let d = cx
                .calc
                .driver_stage_detail(n.cell, n.out_pin, driver, n.at, &n.ns.sinks)?;
            for rf in 0..2 {
                slew = nan_max(slew, d.out_slew_ps[rf]);
                load_ff = nan_max(load_ff, d.load_ff[rf]);
            }
        }
    } else if let Some(p) = n.port
        && let Some(d) =
            rd.tr
                .port_stage_detail(Scenario(0), p, n.at, &n.ns.sinks, !rd.tr.has_wire_model())?
    {
        for rf in 0..2 {
            slew = nan_max(slew, d.out_slew_ps[rf]);
            load_ff = nan_max(load_ff, d.load_ff[rf]);
        }
    }
    let margin = cx.p.slew_margin;
    let mut load_viol = false;
    for (i, &v) in n.ns.sink_vertex.iter().enumerate() {
        let Some(limit) =
            n.nl.sinks
                .get(i)
                .and_then(sc_timing::drc::SinkLimit::min_transition)
        else {
            continue;
        };
        let s = rd.tr.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
        let s = nan_max(s[0], s[1]);
        if s > margined(limit, margin) {
            load_viol = true;
        }
    }
    Ok(Facts {
        fanout: n.ns.fanout_load,
        drvr_slew: if slew.is_nan() { 0.0 } else { slew },
        load_ff: if load_ff.is_nan() { 0.0 } else { load_ff },
        load_viol,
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
    let mut out = Planned::default();
    let limit = n.limits.max_fanout;
    if !(finite(limit) && limit > 0.0 && f.fanout > limit) {
        return Ok(out);
    }
    out.violation = true;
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
    out.edit = plan_buffers(cx.design, n.id, &pins, &bufs, &cells).map(Edit::Insert);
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

/// The worst input slew of the driver, for the cells that are read at one slew.
fn worst_in_slew(n: &Net) -> f64 {
    n.inputs
        .iter()
        .flat_map(|i| i.slew)
        .filter(|s| !s.is_nan())
        .fold(0.0, f64::max)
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
    if !(finite(limit) && f.drvr_slew > margined(limit, cx.p.slew_margin)) {
        return Ok(out);
    }
    out.violation = true;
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
        size::least_violation(&cands, cx.p.slew_margin)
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

/// The capacitance at which the output slew of the driver reaches `limit` (`findSlewLoadCap`).
fn slew_cap(cx: &Cx<'_>, n: &Net, limit: f64) -> f64 {
    let in_slew = worst_in_slew(n);
    let res = cx.calc.drive_resistance_pin(n.cell, n.out_pin, None);
    load_at_slew(
        |load| cx.calc.gate_slew_ps(n.cell, n.out_pin, in_slew, load),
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
        if finite(best) && margined(l.max_slew, p.slew_margin) < best {
            below.push((l.max_slew, best));
        }
    }
    if finite(n.limits.max_cap_ff) && n.limits.max_cap_ff < p.min_buf_cap {
        below.push((n.limits.max_cap_ff, p.min_buf_cap));
    }
    below
}

/// The repair of the Steiner tree of the net: repeaters where the wire so far breaks the slew,
/// the capacitance or the length (`repairNet` on the buffered net). `hidden`: a load slew was over
/// its limit when the repair began, which the clamp of the published repair hides.
///
/// # Errors
/// What the stage model reports.
pub fn plan_tree(cx: &Cx<'_>, n: &Net, f: &Facts, hidden: bool) -> Result<Planned, Diagnostic> {
    let mut out = Planned::default();
    if n.tristate {
        return Ok(out);
    }
    let p = cx.p;
    let mut max_cap = f64::INFINITY;
    let mut repair_cap = false;
    let slew_limit = margined(n.limits.max_trans_ps, p.slew_margin);
    if n.inst.is_some() && finite(slew_limit) && f.drvr_slew > slew_limit && !p.faults.no_slew_cap {
        max_cap = slew_cap(cx, n, slew_limit);
        repair_cap = true;
    }
    let repair_load = f.load_viol || hidden;
    if finite(n.limits.max_cap_ff) {
        let lim = margined(n.limits.max_cap_ff, p.cap_margin);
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
    out.violation = true;
    out.below = limits_below(cx, n, &loads);
    // A load that is a port stays on the driver: its capacitance is not in the tree.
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
    let env = wire::Env {
        r_drvr,
        r_strongest: p.r_strongest,
        shape: p.shape,
        wire,
        max_cap: max_cap - port_cap,
        max_length: p.max_length,
        slew_margin_pct: p.slew_margin,
        faults: p.faults.walk,
    };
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
    out.edit = plan_buffers(cx.design, n.id, &pins, &bufs, &maker.cells).map(Edit::Insert);
    out.left = out.edit.is_none();
    Ok(out)
}

/// The tree items of a plan that are loads, for the tests of the plans.
#[must_use]
pub fn loads_of(items: &[Item]) -> usize {
    items.iter().filter(|i| matches!(i, Item::Load(_))).count()
}
