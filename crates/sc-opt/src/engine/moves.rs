//! The moves of the legacy setup repair, one generator each, in the choice rules of the
//! published resizer \[@openroad-rsz-setup-code\]: `SizeUp`, `SwapPins`, `SplitLoad`, `VtSwap` and
//! `SizeUpMatch` here, `Buffer` in `rebuf.rs`, `Unbuffer` in `unbuffer.rs` and `Clone` in `clone.rs`.
//! A generator reads one stage of a path and gives no edit or one: the first legal candidate,
//! with no estimate of the gain beyond the rule it is chosen by. The edit is made by
//! [`super::apply()`] only.
//!
//! The cell numbers (gate delay, drive resistance, intrinsic delay, target slews and loads) are
//! the Liberty queries of `sc_timing::StageCalc`. Serial per call; the caller reads the stages
//! of one pass, so the cost is a few library scans.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId};
use craft_db::library::Master;
use craft_db::{Design, LibSet};
use sc_buffer::{Sizes, StageSink};
use sc_timing::Scenario;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Rf, VertexId};

use super::family::Edit;
use super::read::{Extra, InPin, Reader, split_plan};
use super::vt::{VtMap, better_drive, outputs, same_repeater, vt_equiv};
use crate::buffers::Buf;
use crate::plan::ResizePlan;
use crate::setup::{Limits, Sink, Stage};
use crate::swap::{SwapPlan, commutative};

/// The fanout above which a load is split (`kSplitLoadMinFanout`).
pub const SPLIT_MIN_FANOUT: usize = 8;

/// The load factor of the target slew of the buffers (`tgt_slew_load_cap_factor`).
pub const TARGET_LOAD_FACTOR: f64 = 10.0;

/// A move of the legacy sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKind {
    /// The driver takes the weakest cell that is stronger and faster.
    SizeUp,
    /// Two input pins of the same function trade their nets.
    SwapPins,
    /// The half of the sinks with the most slack moves behind the lowest-drive buffer.
    SplitLoad,
    /// The driver takes the fastest cell of another Vt class that weakens no output.
    VtSwap,
    /// The driver takes the cell of the stronger buffer or inverter in front of it.
    SizeUpMatch,
    /// The net of the driver is buffered by the search of the published resizer.
    Buffer,
    /// The buffer is taken out when the driver in front absorbs its loads.
    Unbuffer,
    /// A copy of the gate drives the half of its loads with the most slack.
    Clone,
}

impl MoveKind {
    /// The name in the report.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MoveKind::SizeUp => "size_up",
            MoveKind::SwapPins => "swap_pins",
            MoveKind::SplitLoad => "split_load",
            MoveKind::VtSwap => "vt_swap",
            MoveKind::SizeUpMatch => "size_up_match",
            MoveKind::Buffer => "buffer",
            MoveKind::Unbuffer => "unbuffer",
            MoveKind::Clone => "clone",
        }
    }
}

/// The legacy sequence of the main phase in the order of the published sequence.
pub const LEGACY: &[MoveKind] = &[
    MoveKind::Unbuffer,
    MoveKind::VtSwap,
    MoveKind::SizeUp,
    MoveKind::SwapPins,
    MoveKind::Buffer,
    MoveKind::Clone,
    MoveKind::SplitLoad,
];

/// The sequence of the last-gasp phase.
pub const LAST_GASP: &[MoveKind] = &[
    MoveKind::VtSwap,
    MoveKind::SizeUpMatch,
    MoveKind::SizeUp,
    MoveKind::SwapPins,
];

/// The test faults of the moves, read once on the thread that armed them (the moves are planned
/// on pool threads).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
pub struct MoveFaults {
    /// The buffer move plans a net with a bidirectional terminal (`engine.bidir_moves`).
    pub bidir_moves: bool,
    /// The clone moves a net with a terminal of no known direction (`engine.bidir_clone`).
    pub bidir_clone: bool,
    /// The split moves a net with a terminal of no known direction (`engine.bidir_split`).
    pub bidir_split: bool,
    /// A gate with a pin in a `-through` list is cloned (`engine.through_clone`).
    pub through_clone: bool,
}

/// What a generator reads besides the stage.
pub struct MoveEnv<'a> {
    /// What the stages are read from.
    pub rd: &'a Reader<'a>,
    /// The stage model of the timer with the input slews of the drivers.
    pub calc: &'a StageCalc<'a>,
    /// The cells of one footprint.
    pub sizes: &'a Sizes,
    /// The buffers a split may insert.
    pub bufs: &'a [Buf],
    /// The target slews (rise, fall) in ps.
    pub tgt: [f64; 2],
    /// The instances whose pins were swapped at a checkpoint (a committed journal).
    pub swapped: &'a BTreeSet<InstId>,
    /// The instances whose pins were swapped since the checkpoint (the open journal).
    pub swapped_pending: &'a [InstId],
    /// The instances a swap, clone, split, buffer or size-up move touched in this step, restored
    /// or not (`hasBlockingBufferRemovalMove`): the unbuffer move leaves them alone.
    pub blocked: &'a BTreeSet<InstId>,
    /// The design the stage was read from.
    pub design: &'a Design,
    /// The libraries.
    pub libs: &'a LibSet,
    /// The Vt classes of the cells.
    pub vt: &'a VtMap,
    /// The buffer sizes of the buffer move; none without a wire model.
    pub rebuf: Option<&'a super::rebuf::Sizes>,
    /// The hierarchy index (the pins of a net).
    pub hier: Option<&'a crate::segment::Hier<'a>>,
    /// The slack margin of the step in ps.
    pub margin_ps: f64,
    /// The test faults of the moves.
    pub faults: MoveFaults,
    /// The nets a move left whole for a terminal of no known direction, for the note `OPT0028`.
    pub whole: &'a std::sync::Mutex<BTreeSet<craft_core::id::NetId>>,
    /// The nets a buffer plan left at a block (a block keeps its ports) with the block module,
    /// for the note `OPT0156`.
    pub block_stops:
        &'a std::sync::Mutex<std::collections::BTreeMap<craft_core::id::NetId, String>>,
    /// What a buffer removal leaves alone.
    pub guard: &'a crate::remove::Guard,
}

/// One stage of the path of a pass: a driver and its net with the edges the path has there.
pub struct Target<'a> {
    /// The stage.
    pub stage: &'a Stage,
    /// What it was read with.
    pub extra: &'a Extra,
    /// The edge at the input pin of the driver on the path.
    pub in_rf: Rf,
    /// The edge at the output pin of the driver on the path.
    pub out_rf: Rf,
}

fn sink_of(s: &Sink) -> StageSink {
    StageSink {
        at: s.at,
        cap_ff: s.cap_ff,
        pin: s.pin,
    }
}

fn sinks_of(s: &Stage) -> Vec<StageSink> {
    s.sinks.iter().map(sink_of).collect()
}

/// The load on the net of the driver of the stage in fF, the larger edge, as the timer has it
/// (the pins and the wire), as `loadCap` reads it.
fn load_of(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<f64, Diagnostic> {
    let s = t.stage;
    Ok(env
        .calc
        .driver_stage_detail(s.cell, s.out_pin, s.driver, s.at, &sinks_of(s))?
        .est()
        .load_ff)
}

/// The load of a net in front of an input pin and the capacitance limit of its driver.
fn net_in_front(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    pin: &InPin,
) -> Result<Option<(f64, f64)>, Diagnostic> {
    let s = t.stage;
    let on_path = pin.lib_pin == s.in_pin
        || s.fanin
            .as_ref()
            .is_some_and(|f| f.ties.iter().any(|&(_, p)| p == pin.lib_pin));
    let (port, cell, out_pin, driver, at, sinks, limits): (
        _,
        _,
        _,
        _,
        Point,
        &[StageSink],
        Limits,
    ) = if on_path {
        let Some(f) = s.fanin.as_ref() else {
            return Ok(None);
        };
        (
            f.port, f.cell, f.out_pin, f.driver, f.at, &f.sinks, f.limits,
        )
    } else {
        let Some(f) = s
            .sides
            .iter()
            .find(|x| x.pins.iter().any(|&(_, p)| p == pin.lib_pin))
        else {
            return Ok(None);
        };
        (
            f.port, f.cell, f.out_pin, f.driver, f.at, &f.sinks, f.limits,
        )
    };
    let detail = match port {
        Some(p) => {
            env.rd
                .tr
                .port_stage_detail(Scenario(0), p, at, sinks, !env.rd.tr.has_wire_model())?
        }
        None => Some(
            env.calc
                .driver_stage_detail(cell, out_pin, driver, at, sinks)?,
        ),
    };
    Ok(detail.map(|d| (d.est().load_ff, limits.max_cap_ff)))
}

/// Whether a pin capacitance that grows by `delta` fF fits on a net with `load` fF whose driver
/// has the limit `limit` fF: a driver already over its limit takes no more.
#[must_use]
pub fn room_ok(delta: f64, load: f64, limit: f64) -> bool {
    delta <= 0.0 || delta <= (limit - load).max(0.0)
}

/// Whether `new` in place of the cell of the driver keeps every net in front of its inputs
/// within the capacitance limit of its driver (`replacementPreservesMaxCap`): a pin whose
/// capacitance grows must fit in what the limit of the driver leaves, and a driver already over
/// its limit takes no more.
fn preserves_max_cap(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    new: LibCellId,
) -> Result<bool, Diagnostic> {
    let sc = Scenario(0);
    for p in &t.extra.in_pins {
        let old = env.rd.tr.pin_cap_ff(sc, t.stage.cell, p.lib_pin);
        let now = env.rd.tr.pin_cap_ff(sc, new, p.lib_pin);
        let (Some(old), Some(now)) = (old, now) else {
            continue;
        };
        let delta = now - old;
        if delta <= 0.0 {
            continue;
        }
        if let Some((load, limit)) = net_in_front(env, t, p)?
            && !room_ok(delta, load, limit)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The largest area of a replacement against the cell it replaces (`limit_sizing_area`, set by
/// default in the published search).
pub const SIZING_AREA_LIMIT: f64 = 4.0;

/// The largest leakage of a replacement against the cell it replaces (`limit_sizing_leakage`,
/// set by default in the published search).
pub const SIZING_LEAKAGE_LIMIT: f64 = 4.0;

/// The leakage of a cell in nW (`cellLeakage`): its own figure when it is above zero, else the
/// mean of its state-dependent entries, else the figure it has (the library default, possibly
/// zero), else none. A library that gives no `cell_leakage_power` and only states, as the one
/// of the ASAP7 platform, has the default 0 in the figure, and its cells are read by the states.
pub(super) fn cell_leakage(m: &Master) -> Option<f64> {
    let states: Vec<f64> = m.leakage_states.iter().map(|e| e.value_nw).collect();
    leakage_of(m.leakage_nw, &states)
}

/// [`cell_leakage`] on the figure of the cell and the values of its states.
fn leakage_of(figure: Option<f64>, states: &[f64]) -> Option<f64> {
    if let Some(l) = figure.filter(|l| *l > 0.0) {
        return Some(l);
    }
    if states.is_empty() {
        return figure;
    }
    #[allow(clippy::cast_precision_loss, reason = "a few entries")]
    let n = states.len() as f64;
    Some(states.iter().sum::<f64>() / n)
}

/// The cells that may stand for `cell` in a size-up (`getSwappableCells`): its group without the
/// cells above [`SIZING_AREA_LIMIT`] times its area or [`SIZING_LEAKAGE_LIMIT`] times its leakage.
#[must_use]
pub fn swappable(libs: &LibSet, sizes: &Sizes, cell: LibCellId) -> Vec<LibCellId> {
    let src = libs.master(cell);
    let group: Vec<(f64, Option<f64>, LibCellId)> = sizes
        .group(cell)
        .iter()
        .map(|&(a, c)| (a, cell_leakage(libs.master(c)), c))
        .collect();
    limit_group(src.area_um2.unwrap_or(0.0), cell_leakage(src), &group)
}

/// [`swappable`] for a driver that may be a buffer. The size group of a buffer holds every cell
/// of the buffer function, the clock buffers and delay cells with it, so a buffer takes only
/// the cells of the family of the buffer list `bufs` (the Liberty `cell_footprint` of the pruned
/// list of `bufsel`, which is one family, or no footprint at all), and itself.
/// The design-rule repair resizes a buffer with it; the size-up move of the setup repair still
/// reads [`swappable`].
#[must_use]
pub fn swappable_data(
    libs: &LibSet,
    sizes: &Sizes,
    bufs: &[Buf],
    cell: LibCellId,
) -> Vec<LibCellId> {
    let list = swappable(libs, sizes, cell);
    if bufs.is_empty() || crate::edit::buffer_pins(libs.master(cell)).is_none() {
        return list;
    }
    let family = |c: LibCellId| libs.master(c).liberty_footprint.as_deref().unwrap_or("");
    list.into_iter()
        .filter(|&c| c == cell || bufs.iter().any(|b| family(b.cell) == family(c)))
        .collect()
}

/// The cells of `group` (area, leakage, cell) within the limits of a source cell of area `area`
/// and leakage `leak`. When no larger cell is left and the leakage alone removed some, the
/// smallest of those stays, so a cell always has one step up.
#[must_use]
pub fn limit_group(
    area: f64,
    leak: Option<f64>,
    group: &[(f64, Option<f64>, LibCellId)],
) -> Vec<LibCellId> {
    let mut out: Vec<LibCellId> = Vec::new();
    let mut has_larger = false;
    // The smallest larger cell that only the leakage limit removed, and its position.
    let mut next: Option<(f64, usize, LibCellId)> = None;
    for &(a, l, c) in group {
        if area != 0.0 && a / area > SIZING_AREA_LIMIT {
            continue;
        }
        let over = match (leak, l) {
            (Some(l0), Some(l)) => l / l0 > SIZING_LEAKAGE_LIMIT,
            _ => false,
        };
        if over {
            if a > area && next.is_none_or(|(na, _, _)| a < na) {
                next = Some((a, out.len(), c));
            }
            continue;
        }
        has_larger |= a > area;
        out.push(c);
    }
    if !has_larger && let Some((_, pos, c)) = next {
        out.insert(pos, c);
    }
    out
}

/// The weakest cell of the footprint that has both drive resistances no larger than the cell's
/// and a lower delay (the gate delay at the load and the target slews plus the drive resistance
/// of the driver in front times the new input capacitance), kept when it preserves the
/// capacitance limits. No gain estimate ranks the candidates: the first in the order of the
/// weaker first wins.
///
/// # Errors
/// What the stage model reports.
pub fn size_up(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    let calc = env.calc;
    let load = load_of(env, t)?;
    let prev_drive = s.fanin.as_ref().map_or(0.0, |f| {
        if f.port.is_some() {
            0.0
        } else {
            calc.drive_resistance_pin(f.cell, f.out_pin, Some(t.in_rf))
        }
    });
    let rf = Some(t.out_rf);
    let key = |c: LibCellId| {
        (
            calc.drive_resistance_pin(c, s.out_pin, rf),
            calc.drive_resistance_pin(c, s.out_pin, None),
            calc.intrinsic_pin_ps(c, s.out_pin, rf),
        )
    };
    let delay = |c: LibCellId| -> Option<f64> {
        let g = calc.gate_delay_ps(c, s.out_pin, rf, env.tgt, load)?;
        Some(g + prev_drive * calc.in_cap_ff(c, s.in_pin, t.in_rf))
    };
    let rise = |c: LibCellId| calc.drive_resistance_pin(c, s.out_pin, Some(Rf::Rise));
    let fall = |c: LibCellId| calc.drive_resistance_pin(c, s.out_pin, Some(Rf::Fall));
    let cand = |c: LibCellId| UpCand {
        cell: c,
        drive_rf: key(c).0,
        drive_max: key(c).1,
        intrinsic: key(c).2,
        rise: rise(c),
        fall: fall(c),
        delay: delay(c),
    };
    let cells: Vec<UpCand> = swappable(env.libs, env.sizes, s.cell)
        .into_iter()
        .map(cand)
        .collect();
    let now = cand(s.cell);
    let Some(c) = choose_up(cells, &now) else {
        return Ok(None);
    };
    if !preserves_max_cap(env, t, c)? {
        return Ok(None);
    }
    Ok(Some(Edit::Resize(ResizePlan {
        inst: s.inst,
        from: s.cell,
        to: c,
    })))
}

/// A cell the size-up considers, with the figures it is ordered and judged by.
#[derive(Clone, Debug)]
pub struct UpCand {
    pub cell: LibCellId,
    /// The drive resistance at the edge of the stage output, and the largest of both edges.
    pub drive_rf: f64,
    pub drive_max: f64,
    /// The intrinsic delay of the output at the edge in ps.
    pub intrinsic: f64,
    /// The drive resistance at the rising and the falling output edge.
    pub rise: f64,
    pub fall: f64,
    /// The estimated stage delay in ps: the gate delay at the load plus the drive resistance of
    /// the driver in front times the input capacitance. `None` when the cell has no arc.
    pub delay: Option<f64>,
}

/// The cell of the size-up: the cells weaker first (the larger drive resistance, ties by the
/// larger of both edges, the intrinsic delay and the cell), the first that has both drive
/// resistances no larger than the cell's and a lower delay.
#[must_use]
pub fn choose_up(mut cells: Vec<UpCand>, now: &UpCand) -> Option<LibCellId> {
    cells.sort_by(|a, b| {
        b.drive_rf
            .total_cmp(&a.drive_rf)
            .then(b.drive_max.total_cmp(&a.drive_max))
            .then(b.intrinsic.total_cmp(&a.intrinsic))
            .then(a.cell.cmp(&b.cell))
    });
    let now_delay = now.delay?;
    cells
        .into_iter()
        .filter(|c| c.cell != now.cell)
        .find(|c| {
            c.delay
                .is_some_and(|d| c.rise <= now.rise && c.fall <= now.fall && d < now_delay)
        })
        .map(|c| c.cell)
}

/// The delay of the cell through input pin `pin` in ps, the larger edge.
fn pin_delay(delays: &[(u16, [f64; 2])], pin: u16) -> Option<f64> {
    let d = delays.iter().find(|d| d.0 == pin)?.1;
    let m = d[0].max(d[1]);
    m.is_finite().then_some(m)
}

/// Whether the instance was swapped in a committed journal or in the open one.
#[must_use]
pub fn swapped_before(committed: &BTreeSet<InstId>, pending: &[InstId], inst: InstId) -> bool {
    committed.contains(&inst) || pending.contains(&inst)
}

/// The swap of the path pin with the pin of the same function whose arc is the fastest, when
/// that is faster than the path pin's: each arc read at the slew of its own input pin and the
/// load of the net. Not for a buffer or inverter (one input), and at most once for an instance
/// in the state of the open journal.
///
/// # Errors
/// What the stage model reports.
pub fn swap_pins(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    if swapped_before(env.swapped, env.swapped_pending, s.inst) {
        return Ok(None);
    }
    let Some(pa) = t.extra.in_pins.iter().find(|p| p.lib_pin == s.in_pin) else {
        return Ok(None);
    };
    let mut equiv: Vec<&InPin> = t
        .extra
        .in_pins
        .iter()
        .filter(|p| p.lib_pin != s.in_pin && commutative(env.libs, s.cell, s.in_pin, p.lib_pin))
        .collect();
    if equiv.is_empty() {
        return Ok(None);
    }
    equiv.sort_by_key(|p| p.lib_pin);
    let delays =
        env.calc
            .driver_pin_delays(s.cell, s.out_pin, s.driver, s.at, &sinks_of(s), None)?;
    let Some(base) = pin_delay(&delays, s.in_pin) else {
        return Ok(None);
    };
    let mut best = base;
    let mut pick: Option<&InPin> = None;
    for p in equiv {
        if let Some(d) = pin_delay(&delays, p.lib_pin)
            && d < best
        {
            best = d;
            pick = Some(p);
        }
    }
    let Some(pb) = pick else {
        return Ok(None);
    };
    if base - best <= 0.0 {
        return Ok(None);
    }
    Ok(Some(Edit::Swap(SwapPlan {
        inst: s.inst,
        pin_a: pa.pin,
        pin_b: pb.pin,
        net_a: pa.net,
        net_b: pb.net,
    })))
}

/// The cell the inserted buffer is resized to for the load it drives (`findTargetCell`): the
/// buffer of the list whose target load is nearest the load; a buffer is also judged by its
/// delay, a slower cell being taken only when the match gains clearly.
fn target_cell(env: &MoveEnv<'_>, buf: LibCellId, load: f64) -> LibCellId {
    target_cell_of(env.calc, env.bufs, env.tgt, buf, load)
}

/// `target_cell` on what it reads: the stage model, the buffer list and the target slews. The
/// candidates are the buffers of the list only (the pruned list of `bufsel`), in list order:
/// the size group of a buffer holds every cell of its function, the clock buffers and delay
/// cells with it, which the list keeps out.
#[must_use]
pub fn target_cell_of(
    calc: &StageCalc<'_>,
    bufs: &[Buf],
    tgt: [f64; 2],
    buf: LibCellId,
    load: f64,
) -> LibCellId {
    let out_pin = bufs
        .iter()
        .find(|b| b.cell == buf)
        .map_or(0, |b| b.timing.out_pin);
    let dist = |c: LibCellId| (load - calc.target_load_ff(c, tgt)).abs();
    let delay = |c: LibCellId, op: u16| {
        calc.gate_delay_ps(c, op, None, tgt, load)
            .unwrap_or(f64::INFINITY)
    };
    let (mut best, mut best_dist, mut best_delay) = (buf, dist(buf), delay(buf, out_pin));
    let mut list: Vec<&Buf> = bufs.iter().collect();
    list.sort_by(|a, b| a.area.total_cmp(&b.area).then(a.cell.cmp(&b.cell)));
    for b in list {
        let (d, dl) = (dist(b.cell), delay(b.cell, b.timing.out_pin));
        if (dl < best_delay && d < best_dist * 1.1) || (d < best_dist && dl < best_delay * 1.1) {
            best = b.cell;
            best_dist = d;
            best_delay = dl;
        }
    }
    best
}

impl MoveEnv<'_> {
    /// Whether the net of the stage stays whole (`Hier::keeps_whole`); the net is noted for
    /// `OPT0028`. Without a hierarchy index there is no answer and the move goes on.
    pub(super) fn keeps_whole(&self, net: craft_core::id::NetId, fault: bool) -> bool {
        if fault || !self.hier.is_some_and(|h| h.keeps_whole(net)) {
            return false;
        }
        self.note_whole(net);
        true
    }

    /// Notes that the plan of `net` stopped at the block module `module`.
    pub(super) fn note_block(&self, net: craft_core::id::NetId, module: String) {
        if let Ok(mut b) = self.block_stops.lock() {
            b.insert(net, module);
        }
    }

    /// Notes that `net` was left whole.
    pub(super) fn note_whole(&self, net: craft_core::id::NetId) {
        if let Ok(mut w) = self.whole.lock() {
            w.insert(net);
        }
    }
}

/// The loads of the driver of the stage by their slack on the edge of the path less the slack
/// of the driver, the most slack first, ties by the name of the instance and the pin number
/// (the order of the split and of the clone).
pub(super) fn ranked_sinks(env: &MoveEnv<'_>, t: &Target<'_>) -> Vec<(usize, f64)> {
    let s = t.stage;
    let tr = &env.rd.tr;
    let slack = |v: u32, rf: Option<Rf>| {
        tr.slack(VertexId(v), El::Late)
            .map_or(f64::INFINITY, |x| match rf {
                Some(r) => x[r.idx()],
                None => x[0].min(x[1]),
            })
    };
    let drvr = slack(s.driver, None);
    let name = |i: usize| -> (String, u32) {
        let pin = t.extra.sink_pins.get(i).copied().flatten();
        let inst = pin.map(|p| *env.design.pins.inst.get(p.raw()));
        let n = inst.map_or_else(String::new, |i| env.design.inst_name(i).to_string());
        (n, pin.map_or(u32::MAX, craft_core::id::PinId::raw))
    };
    let mut ranked: Vec<(usize, f64)> = (0..s.sinks.len())
        .map(|i| (i, slack(t.extra.sink_vertex[i], Some(t.out_rf)) - drvr))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| name(a.0).cmp(&name(b.0))));
    ranked
}

/// The split of a load with a fanout above 8: the sinks sorted by their slack less the slack of
/// the driver, the half with the most slack (a port stays) moves behind the lowest-drive buffer
/// put at the place of the driver pin, and that buffer is resized to the target slew for the
/// load it then drives.
///
/// # Errors
/// What the stage model reports.
pub fn split_load(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    if s.sinks.len() <= SPLIT_MIN_FANOUT || env.keeps_whole(s.net, env.faults.bidir_split) {
        return Ok(None);
    }
    let ranked = ranked_sinks(env, t);
    let half = ranked.len() / 2;
    let moved: Vec<u32> = ranked[..half]
        .iter()
        .filter(|(i, _)| t.extra.sink_pins.get(*i).is_some_and(Option::is_some))
        .map(|&(i, _)| u32::try_from(i).unwrap_or(u32::MAX))
        .collect();
    if moved.is_empty() {
        return Ok(None);
    }
    // The lowest drive: the last buffer of the pruned list (`lowestDriveBufferCell`).
    let Some(low) = env.bufs.last() else {
        return Ok(None);
    };
    let sinks: Vec<StageSink> = moved
        .iter()
        .map(|&i| sink_of(&s.sinks[i as usize]))
        .collect();
    let at = Point {
        x: s.at.x.saturating_add(low.out_off.x),
        y: s.at.y.saturating_add(low.out_off.y),
    };
    let load = env
        .calc
        .stage_detail(low.cell, at, &sinks, env.tgt[0].max(env.tgt[1]))?
        .est()
        .load_ff;
    let cell = if load > 0.0 {
        target_cell(env, low.cell, load)
    } else {
        low.cell
    };
    Ok(split_plan(env.design, s, t.extra, &moved, cell, s.at).map(Edit::Insert))
}

/// The drive resistances of a cell per output pin, `[rise, fall]`.
pub(super) fn drives(calc: &StageCalc<'_>, libs: &LibSet, c: LibCellId) -> Vec<[f64; 2]> {
    outputs(libs.master(c))
        .into_iter()
        .map(|p| {
            [
                calc.drive_resistance_pin(c, p, Some(Rf::Rise)),
                calc.drive_resistance_pin(c, p, Some(Rf::Fall)),
            ]
        })
        .collect()
}

/// The Vt swap (`VtSwapGenerator`): with at least two Vt classes among the buffers, the driver
/// takes the fastest Vt-equivalent cell that weakens no output (`selectBetterRfDriveVtCell`),
/// kept when it preserves the capacitance limits.
///
/// # Errors
/// What the stage model reports.
pub fn vt_swap(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    if env.vt.classes() < 2 {
        return Ok(None);
    }
    let s = t.stage;
    let list = vt_equiv(
        env.libs,
        env.sizes.group(s.cell),
        env.vt,
        cell_leakage,
        s.cell,
    );
    let Some(c) = better_drive(&list, s.cell, |c| drives(env.calc, env.libs, c)) else {
        return Ok(None);
    };
    if !preserves_max_cap(env, t, c)? {
        return Ok(None);
    }
    Ok(Some(Edit::Resize(ResizePlan {
        inst: s.inst,
        from: s.cell,
        to: c,
    })))
}

/// What the size-up-match reads of the driver in front and of the driver.
#[derive(Clone, Copy, Debug)]
pub struct MatchIn {
    /// The driver in front is a cell, not an input port.
    pub cell_in_front: bool,
    /// The number of sinks of the net in front.
    pub fanout: usize,
    /// Both drivers have the same cell.
    pub same_cell: bool,
    /// Both are buffers or both are inverters and the pins agree.
    pub same_family: bool,
    /// The drive resistance of the driver in front and of the driver.
    pub drive: (f64, f64),
}

/// Whether the cell in front stands for the cell of the driver (`isSameFamilyStrongerDriver`
/// with the fanout of one of `hasSingleStageFanout`): the net in front has one sink, the cells
/// differ, both are buffers or both inverters, and the one in front drives stronger.
#[must_use]
pub fn match_applies(m: &MatchIn) -> bool {
    m.cell_in_front && m.fanout == 1 && !m.same_cell && m.same_family && m.drive.0 < m.drive.1
}

/// The size-up-match (`SizeUpMatchGenerator`): the cell of the driver in front takes the place
/// of the cell of this driver, see [`match_applies`]; kept when it preserves the capacitance
/// limits.
///
/// # Errors
/// What the stage model reports.
pub fn size_up_match(env: &MoveEnv<'_>, t: &Target<'_>) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    let Some(f) = s.fanin.as_ref() else {
        return Ok(None);
    };
    let (prev, now) = (env.libs.master(f.cell), env.libs.master(s.cell));
    let calc = env.calc;
    let m = MatchIn {
        cell_in_front: f.port.is_none(),
        fanout: f.sinks.len(),
        same_cell: f.cell == s.cell,
        same_family: same_repeater(prev, now) && sc_buffer::sizes::compatible(now, prev),
        drive: (
            calc.drive_resistance_pin(f.cell, f.out_pin, None),
            calc.drive_resistance_pin(s.cell, s.out_pin, None),
        ),
    };
    if !match_applies(&m) || !preserves_max_cap(env, t, f.cell)? {
        return Ok(None);
    }
    Ok(Some(Edit::Resize(ResizePlan {
        inst: s.inst,
        from: s.cell,
        to: f.cell,
    })))
}

/// The edit of move `kind` at the stage, or none.
///
/// # Errors
/// What the stage model reports.
pub fn generate(
    kind: MoveKind,
    env: &MoveEnv<'_>,
    t: &Target<'_>,
) -> Result<Option<Edit>, Diagnostic> {
    match kind {
        MoveKind::SizeUp => size_up(env, t),
        MoveKind::SwapPins => swap_pins(env, t),
        MoveKind::SplitLoad => split_load(env, t),
        MoveKind::VtSwap => vt_swap(env, t),
        MoveKind::SizeUpMatch => size_up_match(env, t),
        MoveKind::Unbuffer => super::unbuffer::generate(env, t),
        MoveKind::Clone => super::clone::generate(env, t),
        MoveKind::Buffer => match env.rebuf {
            Some(sz) => super::rebuf::generate(env, t, sz),
            None => Ok(None),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_swapped_in_the_open_or_a_committed_journal_is_not_swapped_again() {
        let (a, b, c) = (InstId::new(1), InstId::new(2), InstId::new(3));
        let committed: BTreeSet<InstId> = [a].into();
        let pending = [b];
        assert!(swapped_before(&committed, &pending, a));
        assert!(swapped_before(&committed, &pending, b));
        assert!(!swapped_before(&committed, &pending, c));
    }

    fn up(cell: u32, rise: f64, fall: f64, delay: f64) -> UpCand {
        UpCand {
            cell: LibCellId::new(cell),
            drive_rf: rise,
            drive_max: rise,
            intrinsic: 2.0,
            rise,
            fall,
            delay: Some(delay),
        }
    }

    /// The inverters of the aes driver at its second pass: `INVx3_R` (cell 0) with the cells
    /// of its family. The numbers are drive resistances and delays read from a library.
    fn family() -> Vec<UpCand> {
        vec![
            up(1, 2.5263, 1.9830, 70.3), // INVx3_L
            up(2, 2.2654, 1.8210, 61.5), // INVx3_SL
            up(3, 2.2345, 1.7244, 67.0), // INVx4_R
            up(4, 1.8021, 1.3945, 57.1), // INVx5_R
            up(5, 3.3520, 2.6877, 86.4), // INVx2_SL
        ]
    }

    #[test]
    fn the_leakage_is_the_figure_above_zero_else_the_mean_of_the_states() {
        // sky130: a figure and states. ASAP7: the library default 0 and states.
        assert_eq!(leakage_of(Some(2.0), &[10.0, 20.0]), Some(2.0));
        assert_eq!(leakage_of(Some(0.0), &[10.0, 20.0]), Some(15.0));
        assert_eq!(leakage_of(None, &[4.0]), Some(4.0));
        assert_eq!(leakage_of(Some(0.0), &[]), Some(0.0));
        assert_eq!(leakage_of(None, &[]), None);
    }

    #[test]
    fn the_limits_of_area_and_leakage_cut_the_group_of_the_source() {
        let id = LibCellId::new;
        // INVx3_R (area 0.073, leakage 77 pW) and its group in (area, ID) order.
        let g = [
            (0.073, Some(0.0767), id(0)),
            (0.073, Some(0.755), id(1)), // _L: 9.8 times the leakage
            (0.073, Some(7.66), id(2)),  // _SL: 100 times
            (0.087, Some(0.102), id(3)), // INVx4_R
            (0.300, Some(0.20), id(4)),  // over 4 times the area
        ];
        assert_eq!(limit_group(0.073, Some(0.0767), &g), vec![id(0), id(3)]);
        // A source with no leakage figure takes every cell within the area.
        assert_eq!(
            limit_group(0.073, None, &g),
            vec![id(0), id(1), id(2), id(3)]
        );
    }

    #[test]
    fn a_cell_keeps_one_step_up_when_the_leakage_removed_all_larger_cells() {
        let id = LibCellId::new;
        let g = [
            (1.0, Some(1.0), id(0)),
            (1.5, Some(9.0), id(1)),
            (2.0, Some(8.0), id(2)),
        ];
        // The smaller of the two larger cells stays, at its place.
        assert_eq!(limit_group(1.0, Some(1.0), &g), vec![id(0), id(1)]);
    }

    fn base() -> MatchIn {
        MatchIn {
            cell_in_front: true,
            fanout: 1,
            same_cell: false,
            same_family: true,
            drive: (1.0, 2.0),
        }
    }

    #[test]
    fn the_cell_in_front_stands_in_when_it_is_the_stronger_buffer_with_one_sink() {
        assert!(match_applies(&base()));
        assert!(!match_applies(&MatchIn {
            fanout: 2,
            ..base()
        }));
        assert!(!match_applies(&MatchIn {
            cell_in_front: false,
            ..base()
        }));
        assert!(!match_applies(&MatchIn {
            same_cell: true,
            ..base()
        }));
        assert!(!match_applies(&MatchIn {
            same_family: false,
            ..base()
        }));
        // Equal and weaker drive: no.
        assert!(!match_applies(&MatchIn {
            drive: (2.0, 2.0),
            ..base()
        }));
        assert!(!match_applies(&MatchIn {
            drive: (3.0, 2.0),
            ..base()
        }));
    }

    #[test]
    fn a_larger_pin_needs_the_room_the_limit_leaves_and_an_over_full_net_takes_no_more() {
        assert!(room_ok(0.5, 10.0, 11.0));
        assert!(!room_ok(0.5, 10.6, 11.0));
        assert!(!room_ok(0.1, 12.0, 11.0));
        assert!(room_ok(-0.1, 12.0, 11.0));
        assert!(room_ok(0.0, 12.0, 11.0));
    }

    #[test]
    fn the_sequences_are_those_of_the_published_phases() {
        use MoveKind::*;
        assert_eq!(
            LEGACY,
            &[Unbuffer, VtSwap, SizeUp, SwapPins, Buffer, Clone, SplitLoad]
        );
        assert_eq!(LAST_GASP, &[VtSwap, SizeUpMatch, SizeUp, SwapPins]);
    }

    #[test]
    fn the_weakest_stronger_and_faster_cell_wins() {
        let now = up(0, 2.9540, 2.2729, 83.9);
        // INVx2_SL is weaker (it has the larger resistance): not a candidate. INVx3_L is the
        // weakest that is stronger and faster.
        assert_eq!(choose_up(family(), &now), Some(LibCellId::new(1)));
    }

    #[test]
    fn without_the_cells_the_leakage_limit_removes_the_next_size_is_chosen() {
        let now = up(0, 2.9540, 2.2729, 83.9);
        let kept: Vec<UpCand> = family()
            .into_iter()
            .filter(|c| c.cell != LibCellId::new(1) && c.cell != LibCellId::new(2))
            .collect();
        assert_eq!(choose_up(kept, &now), Some(LibCellId::new(3)));
    }

    #[test]
    fn a_cell_that_is_stronger_on_one_edge_only_or_slower_is_refused() {
        let now = up(0, 2.9540, 2.2729, 83.9);
        let mut slower = up(1, 2.5, 2.0, 90.0);
        slower.delay = Some(90.0);
        let weaker_fall = up(2, 2.5, 2.4, 60.0);
        assert_eq!(choose_up(vec![slower, weaker_fall], &now), None);
    }
}
