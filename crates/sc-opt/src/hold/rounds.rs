//! The phase `hold` of `optimize`: hold repair by minimum padding, on the engine of the
//! setup mode (rounds, keep rule, transaction and undo, placement of the changed cells with the
//! bisection over the kept rounds).
//!
//! A round reads the endpoints with a hold slack below zero, worst first, walks the worst early
//! path of each in parallel on the read view of the timer, and gives each endpoint one move in a
//! parallel unit: a delay buffer on its sink pin, of the smallest delay that covers the deficit
//! by the stage estimate (minimum padding, Shenoy, Brayton and Sangiovanni-Vincentelli
//! `shenoy93` in `docs/references.toml`: the least delay that satisfies the short path constraint, so the
//! least area and the least harm to the long paths); when the sink pin is already driven by a
//! buffer this command inserted, that buffer is sized to a slower cell when one fits (else a
//! second buffer is chained); when no buffer meets the slew and capacitance limits (the limits of the stage `buffer`: the
//! output of the buffer and its sink within `opt.buffer.limit_share` of them, and the load on the
//! driver above it) the launch register is sized down. The moves are one transaction (`sc_opt`
//! edit and `verify` with `run.self_check` on, new buffers marked `InstOrigin::Hold`, placed at the midpoint of the driver
//! and the sink), the timer syncs once, and the round is kept only when the hold figures are
//! strictly better (total, then worst), no hold endpoint is below zero and below its slack at the
//! start, and no setup endpoint is below zero and below its slack at the start (the guard of the
//! setup mode, mirrored); otherwise the transaction is undone and the rounds end.
//!
//! After the rounds the changed cells are placed (`legalize_changed`). When the placement harms an
//! endpoint, the moves on the harmed endpoints alone are taken back, from the latest round that
//! they can keep on; when that does not end the harm, whole rounds are, newest first, by the
//! same bisection as the setup mode. Last, the buffers marked `Hold` whose hold slack is at or
//! above their delay by the stage estimate are taken out in one transaction (the removal of
//! surplus buffers of this command or an earlier run), kept under the same do-no-harm rule.
//!
//! Serial parts: reading the endpoint list (follows the violators), the choice of one move per
//! sink pin and per register (follows the moves of the round), the edit and the timer sync
//! (follow the moves). Per-endpoint planning, the walks of the paths and the scan for surplus
//! buffers are parallel, one unit per endpoint or per block of instances. Peak memory beyond the
//! timer: the paths of the round and, per thread, the plan of one endpoint. Output is identical
//! at any thread count: units are made into slots in input order and everything after is keyed.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::{DesignPlacement, InstOrigin, MasterRef, PlaceStatus, Snapshot};
use craft_kernel::{Cx, fail_in};
use sc_buffer::Sizes;
use sc_synth::DontUse;
use sc_timing::stage::StageWire;
use sc_timing::types::El;
use sc_timing::{HfnKnobs, TimingKnobs, TimingReady, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use crate::area::design_area;
use crate::codes::TIMING_UNDO;
use crate::{
    HierDelta, HierState, Names, OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, ResizePlan,
};

use super::guard::{
    HoldHarm, bins_of, check_ripple, count, hold_base, hold_harm, read_figures, violators,
};
use super::place::{Placed, bisect_prefix, place_changed};
use super::report::{Figures, Fp, HoldRoundOut, LeftOut, RepairTimingOut, RoundOut, Stop};
use super::rows::{Round, Rows};
use crate::codes::{
    HOLD_BAD_ROUNDS, HOLD_NO_MOVE, HOLD_PLACEMENT_LOST, HOLD_PLACEMENT_PART, HOLD_PLACEMENT_PREFIX,
    HOLD_ROUND_HOLD, HOLD_ROUND_LIMIT, HOLD_ROUND_NO_GAIN, HOLD_ROUND_SETUP,
};
use crate::{BufferPlan, NetRef, NewBuffer, PinMove, buffer_pins, remove};

use sc_timing::{Path, Rules, Timing, TimingKey};

use crate::engine::read::pins;
use craft_kernel::try_map;

/// One buffer inserted by the command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct InsertedBuffer {
    /// The instance name.
    pub name: String,
    /// The library cell.
    pub cell: String,
    /// The pin that drives the net the buffer was put on.
    pub driver_pin: String,
    /// The sink pin the buffer was put in front of.
    pub sink_pin: String,
}

/// What the hold mode did, besides the figures and rounds of the output.
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct HoldOut {
    /// The buffers inserted that stay.
    pub buffers_inserted: u64,
    /// The buffers of this command or an earlier run that were taken out as surplus.
    pub buffers_removed: u64,
    /// The cells sized: buffers of this command sized to a slower cell, registers sized down.
    pub cells_resized: u64,
    /// The cell area added by the moves that stay, less the removed buffers, in um^2.
    pub area_added_um2: f64,
    /// The buffers inserted that stay, in creation order.
    pub inserted: Vec<InsertedBuffer>,
    /// The names of the surplus buffers taken out, in instance order.
    pub removed: Vec<String>,
    /// The setup endpoints that made the placement take back commits (below zero and below
    /// their slack at the start).
    pub placement_setup_endpoints: u64,
    /// The lowest setup slack of those endpoints in ps.
    pub placement_setup_worst_ps: Option<f64>,
    /// The moves on the endpoints harmed by the placement that were taken back while all other
    /// moves stayed (`OPT0306`).
    pub placement_moves_left_out: u64,
    /// The endpoints with no move because every buffer would take their setup slack below
    /// zero and below its slack at the start, over the rounds.
    pub setup_blocked: u64,
    /// The endpoints left alone because their buffer made an endpoint worse than its floor.
    pub harm_blocked: u64,
    /// The hold endpoints left below zero at the end.
    pub hold_endpoints_left: u64,
}

/// What a run of the hold repair is asked for.
#[derive(Clone, Copy, Debug, Default)]
pub struct HoldParams {
    /// Place the changed cells at the end of the rounds.
    pub legalize: bool,
    /// The most rounds; `None`: `opt.repair_timing.hold_rounds`. 0 is `OPT0067`.
    pub max_rounds: Option<u32>,
}

/// The most times a round is made again with fewer moves.
const HARM_RETRIES: u32 = 6;

/// The most times the endpoints that the placement harmed are collected before the whole rounds
/// are taken back instead.
const PLACE_RETRIES: u32 = 3;

/// A buffer cell the command may insert.
struct HoldBuf {
    cell: LibCellId,
    in_pin: u16,
    out_pin: u16,
    in_cap_ff: f64,
    area: f64,
}

/// The load a move puts on the driver of a net: the driver must stay within its capacitance
/// limit with the loads of all the moves of the round on that net.
#[derive(Clone, Copy, Debug)]
struct Claim {
    /// The graph net.
    flat: u32,
    /// Its load now in fF (the pins and the wire).
    load_ff: f64,
    /// The capacitance limit of the driver in fF, with `opt.buffer.limit_share`.
    limit_ff: f64,
    /// The change of the load by this move in fF.
    delta_ff: f64,
}

/// An inserted buffer as planned.
#[derive(Clone, Debug)]
struct Insert {
    plan: BufferPlan,
    /// The key of the sink pin (as `Timer::vertex_key`).
    key: usize,
    area: f64,
    driver: String,
    sink: String,
}

/// A resize as planned: a buffer of the command sized to a slower cell, or a register sized down.
#[derive(Clone, Debug)]
struct Size {
    plan: ResizePlan,
    area: f64,
    /// A register sized down (else a buffer of the command sized to a slower cell).
    register: bool,
}

/// The moves of a round.
#[derive(Clone, Debug, Default)]
struct Moves {
    inserts: Vec<Insert>,
    sizes: Vec<Size>,
}

impl Moves {
    fn len(&self) -> usize {
        self.inserts.len() + self.sizes.len()
    }
}

/// A round kept by its own figures. The plans name objects as they were when the round was
/// first made; a replay in the bisection makes new ones (`HoldRun::ri`, `rn`).
struct HKept {
    moves: Moves,
    row: usize,
    /// The buffers and nets of the round as first made.
    orig_insts: Vec<InstId>,
    orig_nets: Vec<NetId>,
    /// The buffers of the round as they are in the design now.
    new: Vec<InstId>,
}

impl HKept {
    /// The round without its moves on the endpoints `bad`: the buffers in front of them, and the
    /// sizes of the buffers `theirs`, those in front of them as first made. The round has one
    /// buffer and one net per insert, in the order of the inserts.
    fn without(&self, bad: &BTreeSet<usize>, theirs: &BTreeSet<InstId>) -> HKept {
        fn pick<T: Clone>(v: &[T], stays: &[bool]) -> Vec<T> {
            let both = v.iter().zip(stays);
            both.filter(|(_, s)| **s).map(|(x, _)| x.clone()).collect()
        }
        let stays: Vec<bool> = self
            .moves
            .inserts
            .iter()
            .map(|i| !bad.contains(&i.key))
            .collect();
        let mut sizes = self.moves.sizes.clone();
        sizes.retain(|s| !theirs.contains(&s.plan.inst));
        HKept {
            moves: Moves {
                inserts: pick(&self.moves.inserts, &stays),
                sizes,
            },
            row: self.row,
            orig_insts: pick(&self.orig_insts, &stays),
            orig_nets: pick(&self.orig_nets, &stays),
            new: Vec::new(),
        }
    }
}

/// Why an endpoint got no move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// An output port, or a pin of no leaf cell.
    Port,
    /// A clock-network or constant net.
    Clock,
    /// A fixed cell.
    Fixed,
    /// The timer could not describe it.
    Shape,
    /// No buffer and no register size meets the limits.
    Limits,
    /// Every buffer would take the setup slack of the endpoint below zero and below its slack
    /// at the start.
    Setup,
}

enum Eval {
    Insert(Insert, Claim),
    Size(Size, Claim),
    Left(Left),
}

/// The counts of the endpoints left out.
#[derive(Default)]
struct LeftCount {
    port: u64,
    clock: u64,
    fixed: u64,
    shape: u64,
    limits: u64,
    setup: u64,
}

impl LeftCount {
    fn add(&mut self, l: Left) {
        match l {
            Left::Port => self.port += 1,
            Left::Clock => self.clock += 1,
            Left::Fixed => self.fixed += 1,
            Left::Shape => self.shape += 1,
            Left::Limits => self.limits += 1,
            Left::Setup => self.setup += 1,
        }
    }
}

/// Everything the planning of an endpoint reads.
struct Planner<'a> {
    tr: TimingReady<'a>,
    drc: sc_timing::drc::DrcReady<'a>,
    ix: &'a sc_timing::drc::DrcIndex<'a>,
    design: &'a craft_db::Design,
    libs: &'a craft_db::LibSet,
    /// The hierarchy index: a net with a terminal of no known direction gets no buffer.
    hier: &'a crate::Hier<'a>,
    at: &'a dyn craft_db::PlacementView,
    /// The stage model on the late side: the limits of a stage (load and slews).
    model: &'a sc_timing::stage::StageCalc<'a>,
    /// The same on the early side: the delay a buffer adds to an early path.
    early: &'a sc_timing::stage::StageCalc<'a>,
    bufs: &'a [HoldBuf],
    sizes: &'a Sizes,
    share: f64,
    /// The registers sized so far by the command: never sized twice.
    done_sizing: &'a BTreeSet<InstId>,
    /// The setup endpoints below zero at the start, by key: the floors of the setup guard.
    setup0: &'a [(usize, f64)],
    /// The sink pins (by key) whose buffer made an endpoint worse: left alone.
    blocked: &'a BTreeSet<usize>,
    /// The faults of the planning, taken once on the caller: the plans run on pool threads.
    faults: PlanFaults,
}

/// The test faults the planning reads.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each test fault of the planning"
)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PlanFaults {
    largest: bool,
    driver_placed: bool,
    no_room: bool,
    no_swap: bool,
    bidir_moves: bool,
}

impl PlanFaults {
    /// The faults armed on this thread.
    #[must_use]
    pub fn current() -> Self {
        Self {
            largest: crate::hooks::armed(crate::hooks::HoldFault::LargestBuffer),
            driver_placed: crate::hooks::armed(crate::hooks::HoldFault::DriverPlaced),
            no_room: crate::hooks::armed(crate::hooks::HoldFault::NoSetupRoom),
            no_swap: crate::hooks::armed(crate::hooks::HoldFault::NoSwap),
            bidir_moves: crate::hooks::armed(crate::hooks::HoldFault::BidirMoves),
        }
    }
}

/// The stop of the loop after the placement of the changed cells and the removal of surplus
/// buffers: a loop that ended clean (`met`) but leaves hold endpoints below zero was cut back by
/// the placement (a shorter prefix of the kept rounds, or all rounds taken back), so it stopped
/// at `placed`.
fn final_stop(code: &'static str, left: usize) -> &'static str {
    if code == "met" && left > 0 {
        "placed"
    } else {
        code
    }
}

fn pin_name(d: &craft_db::Design, p: craft_core::id::PinId) -> String {
    let inst = *d.pins.inst.get(p.raw());
    let inst_name = d.inst_name(inst);
    let port_name = craft_core::names::NameLookup::name(d, *d.pins.port.get(p.raw()));
    if let Ok(s) = craft_core::hier_name::seg(port_name) {
        let mut out = String::with_capacity(inst_name.len() + 1 + port_name.len());
        craft_core::hier_name::pin(&mut out, &inst_name, s);
        out
    } else {
        craft_core::hier_name::object_parts(&inst_name, port_name).concat()
    }
}

fn mid(a: craft_core::geom::Point, b: craft_core::geom::Point) -> craft_core::geom::Point {
    let m =
        |p: i32, q: i32| i32::try_from((i64::from(p) + i64::from(q)).div_euclid(2)).unwrap_or(p);
    craft_core::geom::Point {
        x: m(a.x, b.x),
        y: m(a.y, b.y),
    }
}

impl Planner<'_> {
    fn leaf_inst(&self, p: craft_core::id::PinId) -> InstId {
        *self.design.pins.inst.get(p.raw())
    }

    /// The load of the net the driver `v_drv` drives in fF, from the path.
    fn net_cap(path: &Path, v_drv: sc_timing::types::VertexId) -> Option<f64> {
        path.points
            .iter()
            .find(|p| p.kind == sc_timing::path::PointKind::Pin && p.vertex == v_drv)
            .and_then(|p| p.cap)
    }

    /// The claim on the driver `v_drv` of the net of `v_sink` for a change of the load by
    /// `delta_ff`; a port driver has no limit. `None` when the timer cannot describe the net.
    fn driver_claim(
        &self,
        path: &Path,
        v_drv: sc_timing::types::VertexId,
        v_sink: sc_timing::types::VertexId,
        delta_ff: f64,
    ) -> Option<Claim> {
        let flat = self.tr.vertex_net(v_sink)?;
        let load = Self::net_cap(path, v_drv)?;
        let limit = match self
            .tr
            .vertex_pin(v_drv)
            .and_then(|p| self.tr.leaf_pin(sc_timing::Scenario(0), p, self.at))
        {
            Some(dl) => {
                let nl = self.drc.net_limits(self.ix, flat)?;
                self.drc
                    .driver_limits(&nl, dl.cell, dl.lib_pin)
                    .max_cap
                    .unwrap_or(f64::INFINITY)
                    * self.share
            }
            None => f64::INFINITY,
        };
        Some(Claim {
            flat,
            load_ff: load,
            limit_ff: limit,
            delta_ff,
        })
    }

    /// The setup slack the endpoint `v` may lose: its slack now less the floor of the guard (the
    /// lower of its slack at the start of the command and zero); `None` when it has no setup
    /// slack (nothing to protect).
    fn setup_room(&self, v: sc_timing::types::VertexId) -> Option<f64> {
        let now = self
            .tr
            .slack(v, El::Late)
            .map(|s| s[0].min(s[1]))
            .filter(|s| s.is_finite())?;
        let key = self
            .tr
            .timer()
            .vertex_key(v)
            .map_or(usize::MAX, |k| k as usize);
        let floor = self
            .setup0
            .binary_search_by_key(&key, |&(k, _)| k)
            .map_or(0.0, |i| self.setup0[i].1.min(0.0));
        Some(now - floor)
    }

    /// The estimate of buffer `b` driving the sink `sink` from `at`, with the input slew.
    fn estimate(
        &self,
        b: &HoldBuf,
        at: craft_core::geom::Point,
        sink: sc_timing::stage::LeafPin,
        sink_at: craft_core::geom::Point,
        in_slew: f64,
    ) -> Option<sc_buffer::StageEst> {
        let s = [sc_buffer::StageSink {
            at: sink_at,
            cap_ff: sink.cap_ff,
            pin: Some((sink.cell, sink.lib_pin)),
        }];
        let late = self.model.stage_estimate(b.cell, at, &s, in_slew).ok()?;
        let early = self.early.stage_estimate(b.cell, at, &s, in_slew).ok()?;
        Some(sc_buffer::StageEst {
            delay_ps: early.delay_ps,
            ..late
        })
    }

    /// Whether the buffer `b` with the estimate `est` meets the limits of its pins and of the
    /// sink `sink_trans`.
    fn buffer_ok(
        &self,
        g: &sc_timing::drc::GenericLimits,
        b: &HoldBuf,
        est: &sc_buffer::StageEst,
        in_slew: f64,
        sink_trans: f64,
    ) -> bool {
        let o = self.drc.pin_limits(g, b.cell, b.out_pin);
        let i = self.drc.pin_limits(g, b.cell, b.in_pin);
        let inf = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
        est.delay_ps.is_finite()
            && est.load_ff <= inf(o.max_cap) * self.share
            && est.worst_slew_ps <= inf(o.max_transition).min(sink_trans) * self.share
            && in_slew <= inf(i.max_transition) * self.share
    }

    /// The move of one endpoint, from its worst early path.
    #[allow(
        clippy::too_many_lines,
        reason = "the choices of one endpoint in order"
    )]
    fn plan(&self, path: &Path) -> Eval {
        let pv = pins(path);
        let n = pv.len();
        if n < 2 {
            return Eval::Left(Left::Shape);
        }
        let (v_end, v_drv) = (pv[n - 1], pv[n - 2]);
        let d = self.design;
        let Some(sink_pin) = self.tr.vertex_pin(v_end) else {
            return Eval::Left(Left::Port);
        };
        let Some(sink) = self.tr.leaf_pin(sc_timing::Scenario(0), sink_pin, self.at) else {
            return Eval::Left(Left::Port);
        };
        let inst = self.leaf_inst(sink_pin);
        if *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed {
            return Eval::Left(Left::Fixed);
        }
        let Some(flat) = self.tr.vertex_net(v_end) else {
            return Eval::Left(Left::Shape);
        };
        if self.tr.net_kind(flat) != sc_timing::drc::NetKind::Data {
            return Eval::Left(Left::Clock);
        }
        let (Some(net), Some(sink_at), Some(nl)) = (
            *d.pins.net.get(sink_pin.raw()),
            sink.at,
            self.drc.net_limits(self.ix, flat),
        ) else {
            return Eval::Left(Left::Shape);
        };
        if !self.faults.bidir_moves && self.hier.keeps_whole(net) {
            return Eval::Left(Left::Shape);
        }
        let module = *d.nets.parent.get(net.raw());
        let deficit = -path.slack;
        let drv_pin = self.tr.vertex_pin(v_drv);
        let drv_leaf = drv_pin.and_then(|p| {
            self.tr
                .leaf_pin(sc_timing::Scenario(0), p, self.at)
                .map(|l| (p, l))
        });
        let drv_at = drv_leaf.and_then(|(_, l)| l.at).unwrap_or(sink_at);
        // The midpoint of a point-to-point net; on a net with other sinks the sink's own place, so
        // the wires to the other sinks stay as they are (a buffer at the midpoint of a long
        // wire changes the tree and the delay of its other sinks).
        let at = if self.tr.net_sinks(flat) > 1 {
            sink_at
        } else if self.faults.driver_placed {
            drv_at
        } else {
            mid(drv_at, sink_at)
        };
        let in_slew = path
            .points
            .iter()
            .rev()
            .find(|p| p.kind == sc_timing::path::PointKind::Pin)
            .map_or(0.0, |p| p.slew);
        let sink_trans = nl.max_transition([sink_pin.raw()]).unwrap_or(f64::INFINITY);
        let g = &nl.generic;
        let driver_name = drv_pin.map_or_else(|| "port".to_owned(), |p| pin_name(d, p));
        // A sink pin driven by a buffer of the command: size that buffer, not a second one.
        if let Some((dp, dl)) = drv_leaf {
            let binst = self.leaf_inst(dp);
            if d.insts.origin_of(binst) == InstOrigin::Hold
                && !self.faults.no_swap
                && n >= 4
                && let Some(cur) = self.bufs.iter().find(|b| b.cell == dl.cell)
                && let Some((e, c)) = self.swap(path, &pv, cur, binst, sink, sink_at, deficit)
            {
                return Eval::Size(e, c);
            }
        }
        // The smallest delay that covers the deficit within the limits, else the largest.
        if self.blocked.contains(&(sink_pin.raw() as usize)) {
            return Eval::Left(Left::Setup);
        }
        let room = self.setup_room(v_end).filter(|_| !self.faults.no_room);
        let mut setup_blocked = false;
        let mut best: Option<(&HoldBuf, f64, Claim)> = None;
        let mut covering: Option<(&HoldBuf, f64, Claim)> = None;
        for b in self.bufs {
            let Some(est) = self.estimate(b, at, sink, sink_at, in_slew) else {
                continue;
            };
            let Some(cl) = self.driver_claim(path, v_drv, v_end, b.in_cap_ff - sink.cap_ff) else {
                continue;
            };
            if !self.buffer_ok(g, b, &est, in_slew, sink_trans)
                || cl.load_ff + cl.delta_ff > cl.limit_ff
            {
                continue;
            }
            let dl = est.delay_ps;
            if room.is_some_and(|r| dl > r) {
                setup_blocked = true;
                continue;
            }
            if dl >= deficit && covering.is_none_or(|(c, cd, _)| (dl, b.area) < (cd, c.area)) {
                covering = Some((b, dl, cl));
            }
            if best.is_none_or(|(_, bd, _)| dl > bd) {
                best = Some((b, dl, cl));
            }
        }
        let chosen = if self.faults.largest {
            best.or(covering)
        } else {
            covering.or(best)
        };
        if let Some((b, _, cl)) = chosen {
            let plan = BufferPlan {
                net: Some(net),
                nets: vec![module],
                buffers: vec![NewBuffer {
                    module,
                    cell: b.cell,
                    at,
                    input: NetRef::Existing(net),
                    output: NetRef::New(0),
                }],
                moves: vec![PinMove {
                    pin: sink_pin,
                    to: NetRef::New(0),
                }],
                punches: Vec::new(),
                port_moves: Vec::new(),
            };
            return Eval::Insert(
                Insert {
                    plan,
                    key: sink_pin.raw() as usize,
                    area: b.area,
                    driver: driver_name,
                    sink: pin_name(d, sink_pin),
                },
                cl,
            );
        }
        if setup_blocked {
            return Eval::Left(Left::Setup);
        }
        // No buffer meets the limits: the launch register one size down.
        match self.register(&pv, deficit) {
            Some((s, cl)) => Eval::Size(s, cl),
            None => Eval::Left(Left::Limits),
        }
    }

    /// A buffer of the command on the sink pin sized to a slower buffer.
    #[allow(clippy::too_many_arguments, reason = "the stage of one buffer")]
    fn swap(
        &self,
        path: &Path,
        pv: &[sc_timing::types::VertexId],
        cur: &HoldBuf,
        binst: InstId,
        sink: sc_timing::stage::LeafPin,
        sink_at: craft_core::geom::Point,
        deficit: f64,
    ) -> Option<(Size, Claim)> {
        let n = pv.len();
        let (v_in, v_up) = (pv[n - 3], pv[n - 4]);
        let flat = self.tr.vertex_net(pv[n - 1])?;
        let nl = self.drc.net_limits(self.ix, flat)?;
        let sink_pin = self.tr.vertex_pin(pv[n - 1])?;
        let sink_trans = nl.max_transition([sink_pin.raw()]).unwrap_or(f64::INFINITY);
        let bp = self.tr.vertex_pin(pv[n - 2])?;
        let at = self.tr.leaf_pin(sc_timing::Scenario(0), bp, self.at)?.at?;
        let in_slew = path
            .points
            .iter()
            .find(|p| p.kind == sc_timing::path::PointKind::Pin && p.vertex == v_in)
            .map_or(0.0, |p| p.slew);
        let base = self.estimate(cur, at, sink, sink_at, in_slew)?.delay_ps;
        let room = self.setup_room(pv[n - 1]);
        let mut best: Option<(&HoldBuf, f64, Claim)> = None;
        let mut covering: Option<(&HoldBuf, f64, Claim)> = None;
        for b in self.bufs.iter().filter(|b| b.cell != cur.cell) {
            let Some(est) = self.estimate(b, at, sink, sink_at, in_slew) else {
                continue;
            };
            let gain = est.delay_ps - base;
            let Some(cl) = self.driver_claim(path, v_up, v_in, b.in_cap_ff - cur.in_cap_ff) else {
                continue;
            };
            if gain <= 0.0
                || !self.buffer_ok(&nl.generic, b, &est, in_slew, sink_trans)
                || cl.load_ff + cl.delta_ff > cl.limit_ff
                || room.is_some_and(|r| gain > r)
            {
                continue;
            }
            if gain >= deficit && covering.is_none_or(|(c, cg, _)| (gain, b.area) < (cg, c.area)) {
                covering = Some((b, gain, cl));
            }
            if best.is_none_or(|(_, bg, _)| gain > bg) {
                best = Some((b, gain, cl));
            }
        }
        let (b, _, cl) = covering.or(best)?;
        Some((
            Size {
                plan: ResizePlan {
                    inst: binst,
                    from: cur.cell,
                    to: b.cell,
                },
                area: b.area - cur.area,
                register: false,
            },
            cl,
        ))
    }

    /// The launch register of the path one size down, within the limits of its output net.
    fn register(&self, pv: &[sc_timing::types::VertexId], deficit: f64) -> Option<(Size, Claim)> {
        let d = self.design;
        let (&v_clk, &v_q) = (pv.first()?, pv.get(1)?);
        let (qp, cp) = (self.tr.vertex_pin(v_q)?, self.tr.vertex_pin(v_clk)?);
        let q = self.tr.leaf_pin(sc_timing::Scenario(0), qp, self.at)?;
        let inst = self.leaf_inst(qp);
        if inst != self.leaf_inst(cp)
            || self.libs.master(q.cell).seq.is_none()
            || self.done_sizing.contains(&inst)
            || *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed
        {
            return None;
        }
        let flat = self.tr.vertex_net(v_q)?;
        if self.tr.net_kind(flat) != sc_timing::drc::NetKind::Data {
            return None;
        }
        let nl = self.drc.net_limits(self.ix, flat)?;
        let ns = self.drc.net_stage(flat, self.at)?;
        let at = q.at.or(ns.at)?;
        let sink_trans = nl
            .sinks
            .iter()
            .filter_map(sc_timing::drc::SinkLimit::min_transition)
            .fold(f64::INFINITY, f64::min);
        // The limits of the stage are read on the late side, the delay on the early side.
        let est = |c: LibCellId| {
            let late = self
                .model
                .driver_stage_estimate(c, q.lib_pin, v_q.0, at, &ns.sinks)
                .ok()?;
            let early = self
                .early
                .driver_stage_estimate(c, q.lib_pin, v_q.0, at, &ns.sinks)
                .ok()?;
            Some(sc_buffer::StageEst {
                delay_ps: early.delay_ps,
                ..late
            })
        };
        let base = est(q.cell)?.delay_ps;
        let mut best: Option<(LibCellId, f64, Claim)> = None;
        let mut covering: Option<(LibCellId, f64, Claim)> = None;
        for c in self.sizes.smaller(q.cell) {
            let Some(e) = est(c) else {
                continue;
            };
            let gain = e.delay_ps - base;
            let l = self.drc.driver_limits(&nl, c, q.lib_pin);
            let inf = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
            if !gain.is_finite()
                || gain <= 0.0
                || e.load_ff > inf(l.max_cap) * self.share
                || e.worst_slew_ps > inf(l.max_transition).min(sink_trans) * self.share
            {
                continue;
            }
            let cl = Claim {
                flat,
                load_ff: e.load_ff,
                limit_ff: inf(l.max_cap) * self.share,
                delta_ff: 0.0,
            };
            if gain >= deficit && covering.is_none_or(|(_, cg, _)| gain < cg) {
                covering = Some((c, gain, cl));
            }
            if best.is_none_or(|(_, bg, _)| gain > bg) {
                best = Some((c, gain, cl));
            }
        }
        let (c, _, cl) = covering.or(best)?;
        let area = |c: LibCellId| self.libs.master(c).area_um2.unwrap_or(0.0);
        Some((
            Size {
                plan: ResizePlan {
                    inst,
                    from: q.cell,
                    to: c,
                },
                area: area(c) - area(q.cell),
                register: true,
            },
            cl,
        ))
    }
}

/// The moves of the endpoints that the limits of the drivers allow together: a move claims the
/// change of the load on the net of its driver, and a driver must stay within its capacitance
/// limit with the claims of all the moves on its net (inserts first, then sizes of command
/// buffers, then registers, each in the order of the endpoints). Returns the moves in the order
/// of the edit (inserts by net, sizes by instance) and the number of endpoints that got one.
fn admit(evals: Vec<Eval>, left: &mut LeftCount) -> (Moves, u64) {
    let mut ins: Vec<(Insert, Claim)> = Vec::new();
    let mut swaps: Vec<(Size, Claim)> = Vec::new();
    let mut regs: Vec<(Size, Claim)> = Vec::new();
    for e in evals {
        match e {
            Eval::Insert(i, c) => ins.push((i, c)),
            Eval::Size(s, c) if s.register => regs.push((s, c)),
            Eval::Size(s, c) => swaps.push((s, c)),
            Eval::Left(l) => left.add(l),
        }
    }
    let mut acc: BTreeMap<u32, f64> = BTreeMap::new();
    let mut seen: BTreeSet<InstId> = BTreeSet::new();
    let mut moves = Moves::default();
    let mut ok = |c: &Claim, left: &mut LeftCount| {
        let a = acc.entry(c.flat).or_insert(0.0);
        if c.load_ff + *a + c.delta_ff > c.limit_ff {
            left.limits += 1;
            return false;
        }
        *a += c.delta_ff;
        true
    };
    for (i, c) in ins {
        if ok(&c, left) {
            moves.inserts.push(i);
        }
    }
    for (sz, c) in swaps.into_iter().chain(regs) {
        if seen.contains(&sz.plan.inst) {
            continue;
        }
        if ok(&c, left) {
            seen.insert(sz.plan.inst);
            moves.sizes.push(sz);
        }
    }
    moves.inserts.sort_by_key(|i| i.plan.net);
    moves.sizes.sort_by_key(|s| s.plan.inst);
    let n = moves.len() as u64;
    (moves, n)
}

/// What an edit made.
struct Edited {
    insts: Vec<InstId>,
    nets: Vec<NetId>,
}

/// Takes the last commit back. The hierarchy index is dropped: a hold edit changes pins and
/// nets, so the next use builds a new one.
fn undo_hold(cx: &mut Cx<'_>, hs: &mut HierState) -> Result<(), Diagnostic> {
    cx.db.undo().map_err(|e| {
        Diagnostic::new(
            TIMING_UNDO,
            format!("a round of the hold repair could not be taken back: {e}"),
        )
    })?;
    cx.db.discard_redo();
    hs.reset();
    Ok(())
}

/// Takes the last commits back until `commits` is `target`.
fn roll_hold(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    commits: &mut u32,
    target: u32,
) -> Result<(), Diagnostic> {
    while *commits > target {
        undo_hold(cx, hs)?;
        *commits -= 1;
    }
    Ok(())
}

/// The moves with the buffers and nets of rounds that were made again named as they are now.
fn translate(m: &Moves, ri: &BTreeMap<InstId, InstId>, rn: &BTreeMap<NetId, NetId>) -> Moves {
    let net = |n: NetId| rn.get(&n).copied().unwrap_or(n);
    let mut out = m.clone();
    for i in &mut out.inserts {
        i.plan.net = i.plan.net.map(net);
        for b in &mut i.plan.buffers {
            if let NetRef::Existing(n) = b.input {
                b.input = NetRef::Existing(net(n));
            }
        }
    }
    for s in &mut out.sizes {
        s.plan.inst = ri.get(&s.plan.inst).copied().unwrap_or(s.plan.inst);
    }
    out
}

/// The edit of a round: the buffers and sizes in one transaction after the independent check.
/// Returns the epoch of the commit and the buffers and nets made, in plan order.
fn edit_hold(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    snap: &Snapshot,
    m: &Moves,
    round: u32,
) -> Result<Edited, Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let work = hier.index().work();
    hs.record(cx.env, "opt.repair_timing", round, work);
    let mut plans: Vec<BufferPlan> = m.inserts.iter().map(|i| i.plan.clone()).collect();
    plans.sort_by_key(|p| p.net);
    let sizes: Vec<ResizePlan> = m.sizes.iter().map(|s| s.plan).collect();
    let mut touched: Vec<craft_core::id::ModuleId> =
        plans.iter().flat_map(|p| p.nets.iter().copied()).collect();
    touched.sort_unstable();
    touched.dedup();
    let mut names = Names::scan(design, &touched);
    let mut txn = cx.db.begin();
    let applied = match crate::apply(
        &mut txn,
        libs,
        &mut names,
        &plans,
        &sizes,
        InstOrigin::Hold,
        &hs.known_marks(),
    ) {
        Ok(a) => a,
        Err(e) => {
            drop(txn);
            return Err(e);
        }
    };
    for &(inst, at) in &applied.buffers {
        if let Err(e) = txn.place(inst, at, craft_core::geom::Orient::N, PlaceStatus::Placed) {
            drop(txn);
            return Err(Diagnostic::from(e));
        }
    }
    if let Err(e) = crate::buffering::verify_edit(cx.env, &hier, &txn) {
        drop(txn);
        return Err(e);
    }
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("repair_hold round");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    Ok(Edited {
        insts: applied.buffers.iter().map(|b| b.0).collect(),
        nets: applied.nets.clone(),
    })
}

/// The keys of the endpoints of `now` below their floor in `base` by more than `ripple` ps.
fn harmed(base: &[(usize, f64)], now: &[(usize, f64)], ripple: f64) -> Vec<usize> {
    now.iter()
        .filter(|&&(i, s)| {
            let floor = base
                .binary_search_by_key(&i, |&(j, _)| j)
                .map_or(0.0, |k| base[k].1.min(0.0));
            s + ripple < floor
        })
        .map(|&(i, _)| i)
        .collect()
}

/// The endpoint of the lowest slack among `harmed` (keys), the first by key among equals: its kind,
/// its pin and its slack. `hold` and `setup` are the harm and the violators of each side. Empty
/// when no endpoint was harmed.
fn worst_harmed(
    tr: TimingReady<'_>,
    d: &craft_db::Design,
    harmed: &[usize],
    hold: (HoldHarm, &[(usize, f64)]),
    setup: (HoldHarm, &[(usize, f64)]),
) -> String {
    let keys: BTreeSet<usize> = harmed.iter().copied().collect();
    let low = |kind: &'static str, (harm, all): (HoldHarm, &[(usize, f64)])| {
        let w = harm.worst_ps?;
        all.iter()
            .filter(|(k, s)| keys.contains(k) && s.total_cmp(&w).is_eq())
            .map(|&(k, _)| (kind, k, w))
            .min_by_key(|x| x.1)
    };
    let worst = [low("hold", hold), low("setup", setup)]
        .into_iter()
        .flatten()
        .min_by(|a, b| a.2.total_cmp(&b.2));
    let Some((kind, key, slack)) = worst else {
        return String::new();
    };
    let t = tr.timer();
    let pin = u32::try_from(key)
        .ok()
        .and_then(|k| t.key_vertex(k))
        .and_then(|v| t.vertex_pin(v));
    let at = pin.map_or_else(
        || "at a port".to_owned(),
        |p| format!("`{}`", pin_name(d, p)),
    );
    format!("{kind} endpoint {at}, {slack:.1} ps")
}

/// The hold figures are strictly better: the total negative slack, then the worst slack.
fn hold_better(new: &Fp, old: &Fp) -> bool {
    let w = |f: &Fp| f.hold_wns.unwrap_or(i64::MAX);
    (new.hold_tns, w(new)) > (old.hold_tns, w(old))
}

/// The placements of the prefixes of the kept rounds: as `PlaceRun` of the setup mode, for the
/// buffers and sizes of the hold rounds.
struct HoldRun<'a> {
    kept: &'a mut Vec<HKept>,
    cfg: &'a Rules,
    round: u32,
    hold0: &'a [(usize, f64)],
    setup0: &'a [(usize, f64)],
    ripple: f64,
    cur: usize,
    /// The buffers and nets of the rounds first made, by what they are now.
    ri: BTreeMap<InstId, InstId>,
    rn: BTreeMap<NetId, NetId>,
    tried: u64,
    good: Option<HJudged>,
    rejected: Option<HJudged>,
    /// The endpoints that the last placement harmed.
    harmed: Vec<usize>,
    /// The endpoints whose moves are left out of the rounds after the prefix, when set: then
    /// `judge` makes those rounds too, without these moves, and `tail` has them as made.
    without: Option<BTreeSet<usize>>,
    tail: Vec<HKept>,
}

struct HJudged {
    prefix: usize,
    fin: Placed,
    figures: Fp,
    hold: HoldHarm,
    setup: HoldHarm,
    /// The harmed endpoint of the lowest slack: its kind, pin and slack; empty with no harm.
    worst: String,
}

impl HoldRun<'_> {
    fn judge(
        &mut self,
        cx: &mut Cx<'_>,
        hs: &mut HierState,
        timers: &mut Timing,
        commits: &mut u32,
        n: usize,
    ) -> Result<bool, Diagnostic> {
        roll_hold(cx, hs, commits, u32::try_from(self.cur).unwrap_or(u32::MAX))?;
        if n < self.cur {
            roll_hold(cx, hs, commits, u32::try_from(n).unwrap_or(u32::MAX))?;
        }
        self.cur = self.cur.min(n);
        while self.cur < n {
            let k = self.cur;
            let moves = translate(&self.kept[k].moves, &self.ri, &self.rn);
            let snap = cx.db.snapshot();
            let made = edit_hold(cx, hs, &snap, &moves, self.round)?;
            for (o, c) in self.kept[k].orig_insts.iter().zip(&made.insts) {
                self.ri.insert(*o, *c);
            }
            for (o, c) in self.kept[k].orig_nets.iter().zip(&made.nets) {
                self.rn.insert(*o, *c);
            }
            self.kept[k].new = made.insts;
            *commits += 1;
            self.cur += 1;
        }
        // The rounds after the prefix without the moves on the endpoints left out. `cur` stays at
        // the prefix, so the next judgement takes them back.
        self.tail.clear();
        if let Some(bad) = self.without.clone() {
            let theirs = self.buffers_before(&bad);
            for k in n..self.kept.len() {
                let mut part = self.kept[k].without(&bad, &theirs);
                if part.moves.len() > 0 {
                    let moves = translate(&part.moves, &self.ri, &self.rn);
                    let snap = cx.db.snapshot();
                    let made = edit_hold(cx, hs, &snap, &moves, self.round)?;
                    self.ri.extend(
                        part.orig_insts
                            .iter()
                            .copied()
                            .zip(made.insts.iter().copied()),
                    );
                    self.rn.extend(
                        part.orig_nets
                            .iter()
                            .copied()
                            .zip(made.nets.iter().copied()),
                    );
                    part.new = made.insts;
                    *commits += 1;
                }
                self.tail.push(part);
            }
        }
        let changed: BTreeSet<InstId> = self.kept[..n]
            .iter()
            .chain(&self.tail)
            .flat_map(|k| {
                k.new.iter().copied().chain(
                    k.moves
                        .sizes
                        .iter()
                        .map(|s| self.ri.get(&s.plan.inst).copied().unwrap_or(s.plan.inst)),
                )
            })
            .collect();
        self.tried += 1;
        let fin = place_changed(cx, &changed, commits)?;
        let snap = cx.db.snapshot();
        let committed = DesignPlacement::of(cx.db.id(), &snap);
        let (tm_view, _) = timers.placed(cx.db, &committed, *self.cfg, &cx.env.job)?;
        let tm = tm_view.timer();
        let guard = tm.timing_ready(sc_timing::Scenario(0))?;
        let tr = guard.ready();
        let (figures, _) = read_figures(tr, 0.0)?;
        let (early, late) = (violators(tr, El::Early), violators(tr, El::Late));
        let hold = hold_harm(self.hold0, &early, self.ripple);
        let setup = hold_harm(self.setup0, &late, self.ripple);
        self.harmed = harmed(self.hold0, &early, self.ripple);
        self.harmed.extend(harmed(self.setup0, &late, self.ripple));
        let bad = hold.endpoints > 0 || setup.endpoints > 0;
        let worst = worst_harmed(
            tr,
            &snap.design,
            &self.harmed,
            (hold, &early),
            (setup, &late),
        );
        let j = HJudged {
            prefix: n,
            fin,
            figures,
            hold,
            setup,
            worst,
        };
        if bad {
            if self.without.is_none() && self.rejected.as_ref().is_none_or(|r| n < r.prefix) {
                self.rejected = Some(j);
            }
        } else {
            self.good = Some(j);
        }
        Ok(!bad)
    }

    /// The buffers in front of the endpoints `bad`, as first made.
    fn buffers_before(&self, bad: &BTreeSet<usize>) -> BTreeSet<InstId> {
        self.kept
            .iter()
            .flat_map(|k| k.moves.inserts.iter().zip(&k.orig_insts))
            .filter(|(i, _)| bad.contains(&i.key))
            .map(|(_, &b)| b)
            .collect()
    }

    /// After a placement of all rounds that did harm: takes back the moves on the harmed
    /// endpoints alone, from the latest round they can keep on, and leaves every other move in.
    /// Returns the harmed endpoints and the number of their moves taken back; the rounds in
    /// `kept` are then those in the design. `None` when this does not end the harm (the harm is
    /// on endpoints with no move, or more endpoints come up each time).
    fn without_harmed(
        &mut self,
        cx: &mut Cx<'_>,
        hs: &mut HierState,
        timers: &mut Timing,
        commits: &mut u32,
    ) -> Result<Option<(usize, usize)>, Diagnostic> {
        let paired = |k: &HKept| {
            let n = k.moves.inserts.len();
            k.orig_insts.len() == n && k.orig_nets.len() == n
        };
        if !self.kept.iter().all(paired) {
            return Ok(None);
        }
        let moved: BTreeSet<usize> = self
            .kept
            .iter()
            .flat_map(|k| k.moves.inserts.iter().map(|i| i.key))
            .collect();
        let mut bad = BTreeSet::new();
        let mut ended = false;
        for _ in 0..PLACE_RETRIES {
            let before = bad.len();
            bad.extend(self.harmed.iter().copied().filter(|k| moved.contains(k)));
            if bad.len() == before {
                break;
            }
            self.without = Some(bad.clone());
            if self.judge(cx, hs, timers, commits, 0)? {
                ended = true;
                break;
            }
        }
        if ended {
            let k = self.kept.len();
            let found = bisect_prefix(k, |n| self.judge(cx, hs, timers, commits, n))?;
            // The bisection ends on the prefix it found, but for the empty one.
            ended = found.settled
                && (found.kept > 0
                    || found.tried == 0
                    || self.judge(cx, hs, timers, commits, 0)?);
            if ended {
                let count = |v: &[HKept]| v.iter().map(|k| k.moves.len()).sum::<usize>();
                let all = count(self.kept);
                self.kept.truncate(found.kept);
                self.kept.append(&mut self.tail);
                return Ok(Some((bad.len(), all - count(self.kept))));
            }
        }
        self.without = None;
        self.good = None;
        Ok(None)
    }
}

/// The buffers marked `Hold` in block `b` of the instance table.
fn hold_inserted(d: &craft_db::Design, b: u32) -> Vec<InstId> {
    let len = d.insts.len();
    let lo = b.saturating_mul(remove::BLOCK).min(len);
    (lo..lo.saturating_add(remove::BLOCK).min(len))
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && d.insts.origin_of(i) == InstOrigin::Hold)
        .collect()
}

#[allow(
    clippy::many_single_char_names,
    reason = "d the design, c the cell, i the instance, s the slack, v the vertex"
)]
/// The surplus buffers: marked `Hold`, with a hold slack at their output at or above their delay
/// by the stage estimate, so that taking them out leaves the slack at or above zero.
fn surplus(
    cx: &mut Cx<'_>,
    tr: TimingReady<'_>,
    snap: &Snapshot,
    at: &dyn craft_db::PlacementView,
) -> Result<Vec<InstId>, Diagnostic> {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(remove::BLOCK)).collect();
    let all: Vec<InstId> = try_map(&blocks, |_, &b| Ok(hold_inserted(d, b)))?
        .into_iter()
        .flatten()
        .collect();
    if all.is_empty() {
        return Ok(all);
    }
    let _p = cx.env.live.phase("stages");
    let drc = tr.drc()?;
    let inputs = drc.driver_inputs();
    let model = tr
        .timer()
        .stage_calc(sc_timing::Scenario(0), StageWire::of(!tr.has_wire_model()))?
        .with_inputs(&inputs)
        .on_side(El::Early);
    let picked =
        try_map(&all, |_, &i| {
            let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
                return Ok(None);
            };
            let Some((_, out)) = buffer_pins(libs.master(c)) else {
                return Ok(None);
            };
            let Some(zp) = d.pins_of(i).into_iter().find(|&p| {
                craft_core::names::NameLookup::name(d, *d.pins.port.get(p.raw())) == out
            }) else {
                return Ok(None);
            };
            let (Some(v), Some(lp)) = (
                tr.timer().pin_vertex(zp),
                tr.leaf_pin(sc_timing::Scenario(0), zp, at),
            ) else {
                return Ok(None);
            };
            let Some(s) = tr.slack(v, El::Early).map(|s| s[0].min(s[1])) else {
                return Ok(None);
            };
            let (Some(flat), Some(place)) = (tr.vertex_net(v), lp.at) else {
                return Ok(None);
            };
            let Some(ns) = drc.net_stage(flat, at) else {
                return Ok(None);
            };
            let Ok(e) = model.driver_stage_estimate(c, lp.lib_pin, v.0, place, &ns.sinks) else {
                return Ok(None);
            };
            Ok((e.delay_ps.is_finite() && s >= e.delay_ps).then_some(i))
        })?;
    Ok(picked.into_iter().flatten().collect())
}

/// The figures and endpoint lists of the timer now.
struct Now {
    fp: Fp,
    hold: Vec<(usize, f64)>,
    setup: Vec<(usize, f64)>,
}

fn read_now(
    cx: &mut Cx<'_>,
    timers: &mut Timing,
    cfg: &Rules,
) -> Result<(Now, Snapshot), Diagnostic> {
    let snap = cx.db.snapshot();
    let committed = DesignPlacement::of(cx.db.id(), &snap);
    let (tm_view, _) = timers.placed(cx.db, &committed, *cfg, &cx.env.job)?;
    let tm = tm_view.timer();
    let guard = tm.timing_ready(sc_timing::Scenario(0))?;
    let tr = guard.ready();
    let (fp, _) = read_figures(tr, 0.0)?;
    Ok((
        Now {
            fp,
            hold: violators(tr, El::Early),
            setup: violators(tr, El::Late),
        },
        snap,
    ))
}

/// Takes the surplus hold buffers out in one transaction, kept when no hold or setup endpoint is
/// harmed against the start and against the state just before the removal (a violation this
/// command fixed must not come back). Returns the names taken out and their area.
#[allow(clippy::too_many_arguments, reason = "the state of the command")]
fn remove_surplus(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    timers: &mut Timing,
    cfg: &Rules,
    commits: &mut u32,
    hold0: &[(usize, f64)],
    setup0: &[(usize, f64)],
    ripple: f64,
) -> Result<(Vec<String>, f64), Diagnostic> {
    let snap = cx.db.snapshot();
    let committed = DesignPlacement::of(cx.db.id(), &snap);
    let (tm_view, _) = timers.placed(cx.db, &committed, *cfg, &cx.env.job)?;
    let tm = tm_view.timer();
    let guard = tm.timing_ready(sc_timing::Scenario(0))?;
    let tr = guard.ready();
    let before_hold = hold_base(&violators(tr, El::Early));
    let before_setup = hold_base(&violators(tr, El::Late));
    let set = surplus(cx, tr, &snap, &committed)?;
    drop(guard);
    if set.is_empty() {
        return Ok((Vec::new(), 0.0));
    }
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let routed = remove::routed_nets(design);
    let mut plan = remove::plan_routed_of(&hier, &set, &routed, InstOrigin::Hold);
    let marks = hs.known_marks();
    if !marks.is_empty() {
        let mut g = crate::Guard::new(design, &marks);
        plan.keep_dont_touch(&mut g);
        hs.blocked.merge(g.finish());
    }
    if plan.trees.is_empty() {
        hs.keep(hier, snap.epoch);
        return Ok((Vec::new(), 0.0));
    }
    let area = |i: InstId| match *design.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => libs.master(c).area_um2.unwrap_or(0.0),
        MasterRef::Module(_) => 0.0,
    };
    let mut names: Vec<(InstId, String)> = Vec::new();
    let mut gone = 0.0;
    for t in &plan.trees {
        for &i in &t.insts {
            gone += area(i);
            names.push((i, design.inst_name(i).into_owned()));
        }
    }
    names.sort_by_key(|n| n.0);
    let edit_phase = cx.env.live.phase("edit");
    let mut txn = cx.db.begin();
    if let Err(e) = remove::apply(&mut txn, &plan) {
        drop(txn);
        return Err(e);
    }
    if let Err(e) = crate::buffering::verify_of_edit(
        cx.env,
        &hier,
        &txn,
        remove::Scope::Marked,
        InstOrigin::Hold,
    ) {
        drop(txn);
        return Err(e);
    }
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("repair_hold removal");
    for note in &change.notes {
        cx.env.emit(note.clone());
    }
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    *commits += 1;
    drop(edit_phase);
    let (now, _) = read_now(cx, timers, cfg)?;
    let harmed = hold_harm(hold0, &now.hold, ripple).endpoints
        + hold_harm(setup0, &now.setup, ripple).endpoints
        + hold_harm(&before_hold, &now.hold, ripple).endpoints
        + hold_harm(&before_setup, &now.setup, ripple).endpoints;
    if harmed > 0 {
        undo_hold(cx, hs)?;
        *commits -= 1;
        return Ok((Vec::new(), 0.0));
    }
    Ok((names.into_iter().map(|n| n.1).collect(), gone))
}

#[allow(
    clippy::too_many_lines,
    reason = "the rounds, the placement and the removal in order"
)]
pub fn body(
    cx: &mut Cx<'_>,
    an: &mut craft_kernel::Analyses,
    p: &HoldParams,
    commits: &mut u32,
) -> Result<RepairTimingOut, Diagnostic> {
    let ok = OptKnobs::from_values(&cx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&cx.env.knobs)?;
    let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let ripple = check_ripple(rk.ripple_ps)?;
    let tk = TimingKnobs::from_values(&cx.env.knobs)?;
    let wk = WireKnobs::from_values(&cx.env.knobs)?;
    let hk = HfnKnobs::from_values(&cx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let rounds = match p.max_rounds {
        Some(0) if !crate::hooks::armed(crate::hooks::HoldFault::ZeroRoundsOk) => {
            return Err(Diagnostic::new(
                HOLD_BAD_ROUNDS,
                "`max_rounds` is 0: the hold repair needs at least one round",
            ));
        }
        Some(r) => r,
        None => u32::try_from(rk.hold_rounds).unwrap_or(u32::MAX),
    };
    let snap0 = cx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let sizes = Sizes::new(libs0, |n| dont_use.matches(n));
    let ids = match crate::usable_buffers(libs0, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail_in(cx.env, diags, "choosing the buffers")),
    };
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    let cfg = Rules {
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    let mut timers = an.lease::<Timing>(
        cx.db,
        cx.env,
        (),
        TimingKey {
            tk: tk.clone(),
            wk: wk.clone(),
            bound: u32::try_from(hk.threshold).unwrap_or(u32::MAX),
            per_call: false,
            self_check: craft_kernel::self_check_requested(&cx.env.knobs)?,
            unit: None,
        },
    )?;
    let mut hs = an.lease::<HierState>(cx.db, cx.env, (), false)?;
    let zero = Figures {
        setup_wns_ps: None,
        setup_tns_ps: 0.0,
        violating: 0,
        hold_wns_ps: None,
        hold_tns_ps: 0.0,
    };
    let mut out = RepairTimingOut {
        start: zero,
        end: zero,
        after_placement: None,
        rounds: Vec::new(),
        kept_rounds: 0,
        undone_rounds: 0,
        upsized: 0,
        downsized: 0,
        split_loads: 0,
        swapped_pins: 0,
        area_delta_um2: 0.0,
        stop: Stop::Clean,
        left_out: LeftOut::default(),
        undone: false,
        legalized: None,
        placed_first: None,
        after_rounds: None,
        placement_loss_wns_ps: None,
        placement_loss_tns_ps: 0.0,
        placement_hold_endpoints: 0,
        placement_hold_worst_ps: None,
        placement_kept_rounds: None,
        placements_tried: 0,
        hold: None,
    };
    let mut extra = HoldOut::default();
    let mut kept: Vec<HKept> = Vec::new();
    let mut done_sizing: BTreeSet<InstId> = BTreeSet::new();
    let mut blocked: BTreeSet<usize> = BTreeSet::new();
    let mut start = None;
    let mut hold0: Vec<(usize, f64)> = Vec::new();
    let mut setup0: Vec<(usize, f64)> = Vec::new();
    let mut rows = Rows::new(craft_api::progress::timing_repair_hold_iter(), rounds);
    let mut stop_code: &'static str;
    let mut area_run = 0.0_f64;
    let round_late = crate::hooks::armed(crate::hooks::HoldFault::RoundLimitLate);
    let keep_without_gain = crate::hooks::armed(crate::hooks::HoldFault::KeepWithoutGain);
    let no_hold_guard = crate::hooks::armed(crate::hooks::HoldFault::NoHoldGuard);
    let no_retry = crate::hooks::armed(crate::hooks::HoldFault::NoHarmRetry);
    let mut round = 0_u32;
    loop {
        round += 1;
        let live = cx.env.live.phase("repair");
        cx.env
            .live
            .progress(u64::from(round), u64::from(rounds) + 1);
        let snap = cx.db.snapshot();
        let committed = DesignPlacement::of(cx.db.id(), &snap);
        let timing = cx.env.live.phase("timing");
        let update = cx.env.live.phase("update");
        let (tm_view, notes) = timers.placed(cx.db, &committed, cfg, &cx.env.job)?;
        let tm = tm_view.timer();
        let guard = tm.timing_ready(sc_timing::Scenario(0))?;
        let tr = guard.ready();
        drop(update);
        let (f0, _) = read_figures(tr, 0.0)?;
        let mut hv = tr.violating_endpoints(El::Early);
        drop(timing);
        if round == 1 {
            for n in notes {
                cx.env.emit(n);
            }
            start = Some(f0);
            hold0 = hold_base(&violators(tr, El::Early));
            setup0 = hold_base(&violators(tr, El::Late));
            out.start = f0.out();
            rows.bins = bins_of(tr, El::Early);
        }
        out.end = f0.out();
        if hv.is_empty() {
            out.stop = Stop::Clean;
            stop_code = "met";
            break;
        }
        if round > rounds + u32::from(round_late) {
            out.stop = Stop::RoundLimit;
            stop_code = "limit";
            cx.env.emit(Diagnostic::new(
                HOLD_ROUND_LIMIT,
                format!(
                    "the hold repair stopped at `max_rounds` = {rounds}; left: worst hold slack \
                     {:?} ps, total {} ps, {} endpoints below zero",
                    f0.out().hold_wns_ps,
                    f0.out().hold_tns_ps,
                    hv.len()
                ),
            ));
            break;
        }
        if round == 1 {
            rows.area0 = design_area(&snap)?;
            let g = f0.out();
            rows.row(
                &cx.env.live,
                0,
                &Round {
                    accepted: 0,
                    rejected: 0,
                    wns_ps: g.hold_wns_ps,
                    tns_ps: g.hold_tns_ps,
                    violators: hv.len() as u64,
                    area_added_um2: 0.0,
                    moves: &[0, 0, 0],
                },
            );
        }
        hv.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        let eis: Vec<usize> = hv.iter().map(|h| h.0).collect();
        let paths_phase = cx.env.live.phase("paths");
        let paths = tr.worst_paths(&eis, El::Early)?;
        drop(paths_phase);
        let drc = tr.drc()?;
        let ix = drc.drc_index();
        let inputs = drc.driver_inputs();
        let model = tr
            .timer()
            .stage_calc(sc_timing::Scenario(0), StageWire::of(!tr.has_wire_model()))?
            .with_inputs(&inputs);
        let early = model.on_side(El::Early);
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let bufs: Vec<HoldBuf> = ids
            .iter()
            .filter_map(|&c| {
                let t = model.buffer_timing(c)?;
                Some(HoldBuf {
                    cell: c,
                    in_pin: t.in_pin,
                    out_pin: t.out_pin,
                    in_cap_ff: t.in_cap_ff,
                    area: libs.master(c).area_um2?,
                })
            })
            .collect();
        let hier_plan = hs.get(snap.epoch, &snap.design, libs)?;
        let planner = Planner {
            tr,
            drc,
            ix: &ix,
            design: &snap.design,
            libs,
            hier: &hier_plan,
            at: &committed,
            model: &model,
            early: &early,
            bufs: &bufs,
            sizes: &sizes,
            share: bk.limit_share,
            done_sizing: &done_sizing,
            setup0: &setup0,
            blocked: &blocked,
            faults: PlanFaults::current(),
        };
        let stages = cx.env.live.phase("stages");
        let evals = try_map(&paths, |_, p| {
            Ok(p.as_ref()
                .map_or(Eval::Left(Left::Shape), |p| planner.plan(p)))
        })?;
        drop(stages);
        hs.keep(hier_plan, snap.epoch);
        let mut left = LeftCount::default();
        let with_move = evals.iter().filter(|e| !matches!(e, Eval::Left(_))).count() as u64;
        let (mut moves, _) = admit(evals, &mut left);
        let marks = hs.marks(|| tr.timer().dont_touch());
        if !marks.is_empty() {
            let mut g = crate::Guard::new(&snap.design, &marks);
            moves.inserts.retain(|i| {
                g.plans(std::slice::from_ref(&i.plan), crate::Fix::HoldBuffer)
                    .len()
                    == 1
            });
            moves
                .sizes
                .retain(|s| g.resizes(std::slice::from_ref(&s.plan)).len() == 1);
            hs.blocked.merge(g.finish());
        }
        out.left_out.clock += left.clock;
        out.left_out.fixed += left.fixed;
        out.left_out.shape += left.port + left.shape;
        extra.setup_blocked += left.setup;
        count(cx, round, "endpoints", hv.len() as u64);
        count(cx, round, "candidates", with_move);
        count(cx, round, "moves", moves.len() as u64);
        drop(guard);
        timers.record(cx.env, "opt.repair_timing.timer", round);
        let mut ro = RoundOut {
            phase: "hold".to_owned(),
            endpoints: hv.len() as u64,
            stages: 0,
            candidates: with_move,
            moves: moves.len() as u64,
            mv: None,
            verdict: "back".to_owned(),
            kept: false,
            before: f0.out(),
            after: f0.out(),
            hold: Some(HoldRoundOut::default()),
        };
        if moves.len() == 0 {
            cx.env.emit(Diagnostic::new(
                HOLD_NO_MOVE,
                format!(
                    "the hold repair found no move for {} endpoints: left out {} not a pin of a \
                     cell, {} on a clock or constant net, {} fixed, {} not described, {} with no \
                     buffer or register size within the limits, {} that every buffer would take \
                     below zero and below their setup slack at the start, or whose earlier buffer \
                     made an endpoint worse",
                    hv.len(),
                    left.port,
                    left.clock,
                    left.fixed,
                    left.shape,
                    left.limits,
                    left.setup
                ),
            ));
            out.rounds.push(ro);
            let g = f0.out();
            rows.row(
                &cx.env.live,
                round,
                &Round {
                    accepted: 0,
                    rejected: 0,
                    wns_ps: g.hold_wns_ps,
                    tns_ps: g.hold_tns_ps,
                    violators: hv.len() as u64,
                    area_added_um2: area_run,
                    moves: &[0, 0, 0],
                },
            );
            out.stop = Stop::NoGain;
            stop_code = "no_move";
            drop(live);
            break;
        }
        let tried = moves.len();
        let mut retries = 0_u32;
        let mut exhausted = false;
        let (made, f1, hold_harm_now, setup_harm, hn, bins1) = loop {
            let edit_phase = cx.env.live.phase("edit");
            let made = edit_hold(cx, &mut hs, &snap, &moves, round)?;
            *commits += 1;
            drop(edit_phase);
            let sync = cx.env.live.phase("sync");
            let snap1 = cx.db.snapshot();
            let committed1 = DesignPlacement::of(cx.db.id(), &snap1);
            let update = cx.env.live.phase("update");
            let (tm_view, _) = timers.placed(cx.db, &committed1, cfg, &cx.env.job)?;
            let tm = tm_view.timer();
            let guard = tm.timing_ready(sc_timing::Scenario(0))?;
            let tr1 = guard.ready();
            drop(update);
            let (f1, _) = read_figures(tr1, 0.0)?;
            let (hold_now, setup_now) = (violators(tr1, El::Early), violators(tr1, El::Late));
            let hold_harm_now = if no_hold_guard {
                HoldHarm::default()
            } else {
                hold_harm(&hold0, &hold_now, ripple)
            };
            let setup_harm = hold_harm(&setup0, &setup_now, ripple);
            let hn = hold_now.len() as u64;
            let bins1 = bins_of(tr1, El::Early);
            drop(guard);
            drop(sync);
            timers.record(cx.env, "opt.repair_timing.sync", round);
            if (hold_harm_now.endpoints == 0 && setup_harm.endpoints == 0)
                || retries >= if no_retry { 0 } else { HARM_RETRIES }
            {
                break (made, f1, hold_harm_now, setup_harm, hn, bins1);
            }
            // A buffer can make its own endpoint worse (the hold time of a flop grows with the
            // slew at its pin) and the load of a new buffer moves the other sinks of the net:
            // the moves on the endpoints that got worse are left out and the round is made
            // again, never the endpoint again.
            let bad: BTreeSet<usize> = harmed(&hold0, &hold_now, ripple)
                .into_iter()
                .chain(harmed(&setup0, &setup_now, ripple))
                .collect();
            let mut trial = moves.clone();
            trial.inserts.retain(|i| !bad.contains(&i.key));
            let mut dropped = moves.inserts.len() - trial.inserts.len();
            let halved = dropped == 0;
            if halved {
                // No move is to blame: the loads of the new buffers together move the sinks of
                // the shared nets. Half of the moves (in the order of the nets) go in.
                if moves.inserts.len() < 2 {
                    break (made, f1, hold_harm_now, setup_harm, hn, bins1);
                }
                trial.inserts.truncate(moves.inserts.len() / 2);
                dropped = moves.inserts.len() - trial.inserts.len();
            }
            blocked.extend(
                moves
                    .inserts
                    .iter()
                    .map(|i| i.key)
                    .filter(|k| !halved && bad.contains(k)),
            );
            if !halved {
                extra.harm_blocked += dropped as u64;
            }
            let undo = cx.env.live.phase("undo");
            undo_hold(cx, &mut hs)?;
            *commits -= 1;
            drop(undo);
            let (code, what, n, worst) = if setup_harm.endpoints > 0 {
                (
                    HOLD_ROUND_SETUP,
                    "setup",
                    setup_harm.endpoints,
                    setup_harm.worst_ps,
                )
            } else {
                (
                    HOLD_ROUND_HOLD,
                    "hold",
                    hold_harm_now.endpoints,
                    hold_harm_now.worst_ps,
                )
            };
            cx.env.emit(Diagnostic::new(
                code,
                format!(
                    "round {round} of the hold repair with {} moves was undone: {n} {what} \
                     endpoints are below zero and below their slack at the start of the \
                     command, the worst at {worst:?} ps; the {dropped} moves on endpoints that \
                     got worse (or, with none to blame, the second half of the moves) are left out and the \
                     round is made again",
                    moves.len(),
                ),
            ));
            retries += 1;
            moves = trial;
            if moves.len() == 0 {
                exhausted = true;
                break (made, f1, hold_harm_now, setup_harm, hn, bins1);
            }
        };
        if exhausted {
            cx.env.emit(Diagnostic::new(
                HOLD_NO_MOVE,
                format!(
                    "the hold repair found no move left for {} endpoints after the moves that \
                     made endpoints worse were left out",
                    hv.len()
                ),
            ));
            out.rounds.push(ro);
            let g = f0.out();
            rows.row(
                &cx.env.live,
                round,
                &Round {
                    accepted: 0,
                    rejected: tried,
                    wns_ps: g.hold_wns_ps,
                    tns_ps: g.hold_tns_ps,
                    violators: hv.len() as u64,
                    area_added_um2: area_run,
                    moves: &[0, 0, 0],
                },
            );
            out.stop = Stop::NoGain;
            stop_code = "no_move";
            drop(live);
            break;
        }
        ro.moves = moves.len() as u64;
        ro.after = f1.out();
        let gain = keep_without_gain || hold_better(&f1, &f0);
        if gain && hold_harm_now.endpoints == 0 && setup_harm.endpoints == 0 {
            ro.kept = true;
            "keep".clone_into(&mut ro.verdict);
            out.kept_rounds += 1;
            for s in &moves.sizes {
                done_sizing.insert(s.plan.inst);
            }
            out.end = f1.out();
            let accepted = moves.len();
            let buffers_sized = moves.sizes.iter().filter(|z| !z.register).count();
            let by_kind = [
                moves.inserts.len(),
                buffers_sized,
                moves.sizes.len() - buffers_sized,
            ];
            area_run += moves.inserts.iter().map(|i| i.area).sum::<f64>()
                + moves.sizes.iter().map(|z| z.area).sum::<f64>();
            kept.push(HKept {
                moves,
                row: out.rounds.len(),
                orig_insts: made.insts.clone(),
                orig_nets: made.nets,
                new: made.insts,
            });
            out.rounds.push(ro);
            rows.bins = bins1;
            let g = f1.out();
            rows.row(
                &cx.env.live,
                round,
                &Round {
                    accepted,
                    rejected: 0,
                    wns_ps: g.hold_wns_ps,
                    tns_ps: g.hold_tns_ps,
                    violators: hn,
                    area_added_um2: area_run,
                    moves: &by_kind,
                },
            );
        } else {
            let undo = cx.env.live.phase("undo");
            undo_hold(cx, &mut hs)?;
            *commits -= 1;
            drop(undo);
            out.undone_rounds += 1;
            let (code, why) = if setup_harm.endpoints > 0 {
                let h = ro.hold.get_or_insert_default();
                h.setup_endpoints = setup_harm.endpoints;
                h.setup_worst_ps = setup_harm.worst_ps;
                (
                    HOLD_ROUND_SETUP,
                    format!(
                        "{} setup endpoints are below zero and below their slack at the start \
                         of the command, the worst at {:?} ps",
                        setup_harm.endpoints, setup_harm.worst_ps
                    ),
                )
            } else if hold_harm_now.endpoints > 0 {
                let h = ro.hold.get_or_insert_default();
                h.hold_endpoints = hold_harm_now.endpoints;
                h.hold_worst_ps = hold_harm_now.worst_ps;
                (
                    HOLD_ROUND_HOLD,
                    format!(
                        "{} hold endpoints are below zero and below their slack at the start \
                         of the command, the worst at {:?} ps",
                        hold_harm_now.endpoints, hold_harm_now.worst_ps
                    ),
                )
            } else {
                (
                    HOLD_ROUND_NO_GAIN,
                    format!(
                        "hold worst slack {:?} -> {:?} ps, total {} -> {} ps",
                        f0.out().hold_wns_ps,
                        f1.out().hold_wns_ps,
                        f0.out().hold_tns_ps,
                        f1.out().hold_tns_ps
                    ),
                )
            };
            cx.env.emit(Diagnostic::new(
                code,
                format!(
                    "round {round} of the hold repair with {} moves was undone: {why}",
                    moves.len()
                ),
            ));
            out.rounds.push(ro);
            let g = f0.out();
            rows.row(
                &cx.env.live,
                round,
                &Round {
                    accepted: 0,
                    rejected: moves.len(),
                    wns_ps: g.hold_wns_ps,
                    tns_ps: g.hold_tns_ps,
                    violators: hv.len() as u64,
                    area_added_um2: area_run,
                    moves: &[0, 0, 0],
                },
            );
            out.stop = Stop::NoGain;
            stop_code = "undone";
            drop(live);
            break;
        }
        drop(live);
    }
    let end = cx.db.snapshot();
    hs.emit_blocked(cx.env, "opt.repair_timing", &end.design);
    let Some(start) = start else {
        // No baseline row was sent, so there is no loop to stop.
        out.hold = Some(extra);
        an.give_back(cx.db, timers);
        an.give_back(cx.db, hs);
        return Ok(out);
    };
    // The placement of the changed cells.
    let mut stays = kept.len();
    if p.legalize && !kept.is_empty() {
        let _p = cx.env.live.phase("legalize");
        let k = kept.len();
        let mut run = HoldRun {
            kept: &mut kept,
            cfg: &cfg,
            round,
            hold0: &hold0,
            setup0: &setup0,
            ripple,
            cur: k,
            ri: BTreeMap::new(),
            rn: BTreeMap::new(),
            tried: 0,
            good: None,
            rejected: None,
            harmed: Vec::new(),
            without: None,
            tail: Vec::new(),
        };
        let mut ok_all = run.judge(cx, &mut hs, &mut timers, commits, k)?;
        let left_out = if ok_all {
            None
        } else {
            run.without_harmed(cx, &mut hs, &mut timers, commits)?
        };
        if left_out.is_some() {
            ok_all = true;
        } else if !ok_all {
            let found = bisect_prefix(k, |n| run.judge(cx, &mut hs, &mut timers, commits, n))?;
            stays = if found.settled { found.kept } else { 0 };
            ok_all = stays > 0;
        }
        let (tried, good, rejected) = (run.tried, run.good.take(), run.rejected.take());
        // The worst harm of the smallest prefix that was rejected.
        let worst = rejected.as_ref().map_or("", |r| r.worst.as_str());
        out.placements_tried = tried;
        out.placement_kept_rounds = Some(stays as u64);
        if let Some(r) = rejected.as_ref() {
            if r.hold.endpoints > 0 {
                out.placement_hold_endpoints = r.hold.endpoints;
                out.placement_hold_worst_ps = r.hold.worst_ps;
            }
            if r.setup.endpoints > 0 {
                extra.placement_setup_endpoints = r.setup.endpoints;
                extra.placement_setup_worst_ps = r.setup.worst_ps;
            }
        }
        if let Some(j) = good.filter(|_| ok_all) {
            out.placed_first = Some(j.fin.first.clone());
            out.legalized = Some(j.fin.last.clone());
            out.after_placement = Some(j.figures.out());
            out.end = j.figures.out();
        }
        if let Some((endpoints, moves)) = left_out {
            extra.placement_moves_left_out = moves as u64;
            cx.env.emit(Diagnostic::new(
                HOLD_PLACEMENT_PART,
                format!(
                    "the placement of the changed cells of all {k} kept rounds took endpoints \
                     below zero and below their slack at the start of the command (the worst: \
                     {worst}); {moves} moves on \
                     {endpoints} endpoints are taken back and all other moves stay after \
                     {tried} placements"
                ),
            ));
        }
        if ok_all {
            if stays < k {
                for kr in &kept[stays..] {
                    out.rounds[kr.row].kept = false;
                    out.rounds[kr.row]
                        .hold
                        .get_or_insert_default()
                        .dropped_by_placement = true;
                }
                out.kept_rounds = stays as u64;
                out.undone_rounds += (k - stays) as u64;
                cx.env.emit(Diagnostic::new(
                    HOLD_PLACEMENT_PREFIX,
                    format!(
                        "the placement of the changed cells of all {k} kept rounds was worse \
                         than the start of the command; the first {stays} rounds stay after \
                         {tried} placements (the worst endpoint of the smallest prefix \
                         rejected: {worst})"
                    ),
                ));
            }
        } else {
            cx.env.emit(Diagnostic::new(
                HOLD_PLACEMENT_LOST,
                format!(
                    "after the placement of the changed cells no prefix of the {k} kept rounds \
                     survives it ({} hold endpoints, the worst at {:?} ps, and {} setup endpoints, \
                     the worst at {:?} ps, below zero and below their slack at the start, after \
                     {tried} placements; the worst endpoint of the smallest prefix: {worst}): all \
                     commits are taken back",
                    out.placement_hold_endpoints,
                    out.placement_hold_worst_ps,
                    extra.placement_setup_endpoints,
                    extra.placement_setup_worst_ps
                ),
            ));
            roll_hold(cx, &mut hs, commits, 0)?;
            out.undone = true;
            out.end = start.out();
            stays = 0;
            for kr in &kept {
                out.rounds[kr.row].kept = false;
                out.rounds[kr.row]
                    .hold
                    .get_or_insert_default()
                    .dropped_by_placement = true;
            }
            out.kept_rounds = 0;
            out.undone_rounds += k as u64;
        }
    }
    kept.truncate(stays);
    for k in &kept {
        for i in &k.moves.inserts {
            extra.buffers_inserted += 1;
            extra.area_added_um2 += i.area;
        }
        for s in &k.moves.sizes {
            extra.cells_resized += 1;
            extra.area_added_um2 += s.area;
        }
    }
    // The names and cells of the buffers that stay, from the design.
    let snap = cx.db.snapshot();
    for k in &kept {
        for (ins, &inst) in k.moves.inserts.iter().zip(&k.new) {
            extra.inserted.push(InsertedBuffer {
                name: craft_core::names::NameLookup::name(
                    &snap.design,
                    snap.design.inst_local_id(inst.raw()),
                )
                .to_owned(),
                cell: match *snap.design.insts.master.get(inst.raw()) {
                    MasterRef::LibCell(c) => snap
                        .design
                        .libs
                        .as_deref()
                        .map_or_else(String::new, |l| l.master(c).name.clone()),
                    MasterRef::Module(_) => String::new(),
                },
                driver_pin: ins.driver.clone(),
                sink_pin: ins.sink.clone(),
            });
        }
    }
    // Upsized and downsized for the shared counters: a slower cell is a smaller or larger one by
    // area.
    for k in &kept {
        for s in &k.moves.sizes {
            if s.area >= 0.0 {
                out.upsized += 1;
            } else {
                out.downsized += 1;
            }
            out.area_delta_um2 += s.area;
        }
    }
    out.area_delta_um2 += kept
        .iter()
        .flat_map(|k| &k.moves.inserts)
        .map(|i| i.area)
        .sum::<f64>();
    // The removal of surplus buffers.
    let (removed, gone) = remove_surplus(
        cx,
        &mut hs,
        &mut timers,
        &cfg,
        commits,
        &hold0,
        &setup0,
        ripple,
    )?;
    extra.buffers_removed = removed.len() as u64;
    extra.area_added_um2 -= gone;
    out.area_delta_um2 -= gone;
    extra.removed = removed;
    // The figures at the end.
    let (now, _) = read_now(cx, &mut timers, &cfg)?;
    out.end = now.fp.out();
    extra.hold_endpoints_left = now.hold.len() as u64;
    stop_code = final_stop(stop_code, now.hold.len());
    out.hold = Some(extra);
    let g = out.end;
    rows.finish(
        &cx.env.live,
        stop_code,
        &Round {
            accepted: 0,
            rejected: 0,
            wns_ps: g.hold_wns_ps,
            tns_ps: g.hold_tns_ps,
            violators: now.hold.len() as u64,
            area_added_um2: out.area_delta_um2,
            moves: &[],
        },
    );
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    {
        let ev = &mut cx.env.events;
        let h = out.hold.as_ref();
        ev.metric(
            None,
            "opt.repair_timing.rounds_kept",
            out.kept_rounds as f64,
        );
        ev.metric(
            None,
            "opt.repair_timing.rounds_undone",
            out.undone_rounds as f64,
        );
        ev.metric(
            None,
            "opt.repair_timing.placements",
            out.placements_tried as f64,
        );
        if let Some(h) = h {
            ev.metric(
                None,
                "opt.repair_timing.buffers_inserted",
                h.buffers_inserted as f64,
            );
            ev.metric(
                None,
                "opt.repair_timing.buffers_removed",
                h.buffers_removed as f64,
            );
            ev.metric(None, "opt.repair_timing.area_added_um2", h.area_added_um2);
        }
        if let Some(w) = out.start.hold_wns_ps {
            ev.metric(None, "opt.repair_timing.start.hold_wns_ps", w);
        }
        if let Some(w) = out.end.hold_wns_ps {
            ev.metric(None, "opt.repair_timing.end.hold_wns_ps", w);
        }
        ev.metric(
            None,
            "opt.repair_timing.end.hold_tns_ps",
            out.end.hold_tns_ps,
        );
    }
    an.give_back(cx.db, timers);
    an.give_back(cx.db, hs);
    Ok(out)
}

#[cfg(test)]
mod final_stop_tests {
    use super::final_stop;

    #[test]
    fn a_clean_loop_with_endpoints_left_stops_at_the_placement() {
        assert_eq!(final_stop("met", 52), "placed");
        assert_eq!(final_stop("met", 1), "placed");
    }

    #[test]
    fn a_clean_loop_with_none_left_stays_met_and_other_stops_stay() {
        assert_eq!(final_stop("met", 0), "met");
        assert_eq!(final_stop("undone", 52), "undone");
        assert_eq!(final_stop("no_move", 3), "no_move");
        assert_eq!(final_stop("limit", 3), "limit");
    }
}
