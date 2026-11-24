//! The logical repair of design-rule violations after the trees of `opt.buffer`.
//!
//! Rounds, at most `opt.buffer.rounds`. Each round syncs the timer of the command with the
//! commit of the round before and the buffers placed since (`drc_view::Timers`), checks the
//! design on the trial placement, takes the nets that violate, and proposes one move per net
//! in parallel: the driver goes to a strictly larger cell of its family that meets the limits
//! of the violating classes, else the net gets a tree (once per driver), else the driver goes
//! to the first larger cell that fixes the first violating class; a net driven by an input port,
//! which has no cell, gets one buffer at the port when its tree is tried and gave none, or was
//! tried before (`port_move`, once per port, `OPT0035`). Proposals claim the driver
//! instance and the nets of the flat net (an upsize also reads the nets of its input pins); `sc_kernel::commit_round` keeps
//! the lowest key (class, flat net) of each conflict, and the winners are applied in one
//! transaction after `sc_opt::verify`. The losers need no list: the next round checks again.
//!
//! The loop stops when nothing violates, when a round commits nothing (`OPT0019`: every move is
//! strictly monotone, an upsize goes to a larger cell only and a driver gets a tree once, so
//! the moves run out, and a round may leave the count unchanged or higher, for example when an
//! upsize puts the violation on the input net), or at the round limit (`OPT0009`).
//!
//! Memory: the timer and the estimator of the command, one hierarchy index for the
//! command (patched by each commit, `HierState`), and per thread the arrays of the net it works on (as in `opt.buffer`); the proposals of a round are
//! held until its commit, and the commit uses a dense index of the claimed resources.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_buffer::{BuildKnobs, Sizes};
use sc_core::geom::Orient;
use sc_core::id::{Epoch, InstId, LibCellId, ModuleId, PinId, PortId};
use sc_db::{Design, LibSet, PlacementOverlay};
use sc_kernel::{CommitKey, Ctx, commit_round, try_map_costed};
use sc_opt::codes::{
    BUFFERED, LEFT_CAPACITANCE, LEFT_FANOUT, LEFT_GAIN, LEFT_NO_MOVE, LEFT_TRANSITION, NO_MOVE,
    PORT_BUFFER, ROUND_LIMIT,
};
use sc_opt::{
    BufferPlan, Entry, Hier, HierDelta, HierWork, Names, NetSegments, ResizePlan, apply, build_net,
    port_buffer, verify,
};
use sc_synth::DontUse;
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcRecord, DrcReport};
use sc_timing::{Timer, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use super::buffer_rows::Rows;
use super::drc_view::{DrcCounts, Ready, TimerCfg, Timers};
use super::remove::Commit;
use super::source::{Buf, NetJob, Source};
use sc_timing::stage::{StageCalc, StageWire};

/// What drives a flat net, for the rule that a driver gets a tree once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Drv {
    /// A pin of a leaf cell.
    Pin(PinId),
    /// An input port of the top module.
    Port(PortId),
}

impl Drv {
    /// The driver of the flat net of `job`.
    pub(super) fn of(job: &NetJob) -> Option<Drv> {
        match job.segs.driver() {
            Entry::Driver(p) => Some(Drv::Pin(p)),
            Entry::TopPort(p) => Some(Drv::Port(p)),
            _ => None,
        }
    }
}

/// Why the repair stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// Nothing violates.
    Clean,
    /// A round committed nothing (`OPT0019`).
    NoMove,
    /// The round limit (`OPT0009`).
    RoundLimit,
}

/// One round.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundOut {
    /// The violations at the start of the round.
    pub violations: DrcCounts,
    /// The drivers that went to a larger cell.
    pub upsized: u64,
    /// The nets that got a tree.
    pub buffered_nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
}

/// The output of the repair.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairOut {
    /// The rounds that changed the design, in order.
    pub rounds: Vec<RoundOut>,
    /// Why it stopped.
    pub stop: Stop,
    /// The violations at the first check, before any move.
    pub start: DrcCounts,
    /// The violations at the end.
    pub left: DrcCounts,
    /// The drivers that went to a larger cell.
    pub upsized: u64,
    /// The nets that got a tree.
    pub buffered_nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The buffers inserted, by library cell.
    pub by_cell: BTreeMap<String, u64>,
    /// The area of the buffers inserted in um^2.
    pub buffer_area_um2: f64,
    /// The drivers of data nets left above the gain range of the fit of one of their arcs
    /// (`OPT0033`).
    pub gain_overloads: u64,
}

/// What the repair reads, fixed over the rounds.
pub(super) struct RepairIn<'a> {
    /// Whether the first round emits the notes of the timer and of the buffer list (when the
    /// trees did not run).
    pub first_notes: bool,
    pub rounds: u32,
    pub tk: &'a TimingKnobs,
    pub wk: &'a WireKnobs,
    pub fanout_fallback: Option<f64>,
    pub margin: sc_timing::drc::LimitMargin,
    pub ids: &'a [LibCellId],
    pub dont_use: &'a DontUse,
    pub logical: bool,
    pub bknobs: BuildKnobs,
    /// `opt.buffer.dp_step_um`; the step in database units comes from each round's timer.
    pub dp_step_um: f64,
}

/// The state the repair carries over the rounds.
pub(super) struct RepairState {
    /// The trial placement with the buffers placed, `None` for logical.
    pub overlay: Option<PlacementOverlay>,
    /// The estimator and the timer of the command.
    pub timers: Timers,
    /// The drivers that got a tree or were tried.
    pub buffered: BTreeSet<Drv>,
    /// The drivers whose tree attempt gave notes, which name why the net is left.
    pub noted: BTreeSet<Drv>,
    /// The drivers whose tree attempt needed no buffer and gave no note, with why.
    pub tree_why: BTreeMap<Drv, String>,
    /// The buffers made by this stage.
    pub created: BTreeSet<InstId>,
    /// The buffers this command inserted and the cells it resized, for the placement of
    /// `legalize_changed`. A cell taken out later stays in it; the reader skips dead cells.
    pub changed: BTreeSet<InstId>,
    /// The input ports that got a buffer at the port (`OPT0035`).
    pub port_buffered: BTreeSet<PortId>,
    /// The commits made by the repair.
    pub commits: u32,
    /// Whether new buffers are committed `Placed` at their places in the transaction that
    /// makes them (`opt.repair_design`), instead of placed on the trial overlay after it.
    pub place: bool,
    /// The hierarchy index of the command.
    pub hier: HierState,
    /// The rows of the loop (`buffer.iter`).
    pub rows: Rows,
}

/// The hierarchy index of a command: built once, patched by every commit.
#[derive(Default)]
pub(super) struct HierState {
    /// Build a new index at every use, the reference of the tests (`run_timer_per_round`).
    pub fresh: bool,
    /// The index with the epoch of the design it describes.
    slot: Option<(Epoch, NetSegments)>,
    /// The work of the index at the last record, for the metrics of a round.
    seen: HierWork,
    /// The commit that the index has not been patched by yet.
    pub commit: Option<Commit>,
    /// The objects `set_dont_touch` marks, read from the first timer of the command.
    dont_touch: Option<sc_db::dont_touch::DontTouch>,
    /// The fixes the marked objects stopped, for the notes at the end of the command.
    pub blocked: sc_opt::Blocked,
    /// The indices built so far, and the count at the last record: an index built since starts
    /// its work at zero, so the metrics of a round count it whole.
    built: u64,
    seen_built: u64,
}

impl HierState {
    /// An empty state; `fresh` builds a new index at every use.
    pub(super) fn new(fresh: bool) -> Self {
        Self {
            fresh,
            ..Self::default()
        }
    }

    /// The marked objects of the command: read from `timer` on the first call.
    pub(super) fn marks(&mut self, timer: &sc_timing::Timer) -> sc_db::dont_touch::DontTouch {
        self.dont_touch
            .get_or_insert_with(|| timer.dont_touch())
            .clone()
    }

    /// The marked objects read so far: empty before the first timer of the command.
    pub(super) fn known_marks(&self) -> sc_db::dont_touch::DontTouch {
        self.dont_touch.clone().unwrap_or_default()
    }

    /// Emits `OPT0090` for each object that stopped a fix since the last call, in object
    /// order, and forgets them: an object is named once per command.
    pub(super) fn emit_blocked(&mut self, ctx: &mut Ctx, step: &str, design: &Design) {
        let blocked = std::mem::take(&mut self.blocked);
        for d in blocked.diagnostics(step, design, design) {
            ctx.env.emit(d);
        }
    }

    /// Drops the index and the commit that has not patched it: the next use builds a new one.
    /// For an undo of an edit that changed pins or nets.
    pub(super) fn reset(&mut self) {
        self.slot = None;
        self.commit = None;
    }

    /// The hierarchy of `design`, the design at `epoch`: the index of the command when it
    /// describes this epoch, else a new build.
    ///
    /// # Errors
    /// `OPT0003` from a build.
    pub(super) fn get<'a>(
        &mut self,
        epoch: Epoch,
        design: &'a Design,
        libs: &'a LibSet,
    ) -> Result<Hier<'a>, Diagnostic> {
        match self.slot.take() {
            Some((at, idx)) if at == epoch && !self.fresh => {
                Ok(Hier::from_index(design, libs, idx))
            }
            _ => {
                self.built += 1;
                Hier::new(design, libs)
            }
        }
    }

    /// Keeps the index of `hier` for the next use, patched by the commit that came since
    /// (`commit`; the design was at `epoch` before it). An edit the patch does not cover drops
    /// the index: the next use builds a new one.
    pub(super) fn keep(&mut self, hier: Hier<'_>, epoch: Epoch) {
        let mut idx = hier.into_index();
        self.slot = match self.commit.take() {
            // A commit patches the index only when it started from the epoch the index
            // describes; any other commit drops the index.
            Some((base, e, delta)) if base == epoch => idx.apply(&delta).then_some((e, idx)),
            Some(_) => None,
            None => Some((epoch, idx)),
        };
    }

    /// Moves the index on over a commit that changes no pin, port or net (a placement): the
    /// index of the design at `from` describes the design at `to`. Any other state is left.
    pub(super) fn advance(&mut self, from: Epoch, to: Epoch) {
        if self.commit.is_none()
            && let Some((at, _)) = self.slot.as_mut()
            && *at == from
        {
            *at = to;
        }
    }

    /// Records the work of the index since the last record as the metrics
    /// `<prefix>.hier.*` of `round`: builds and patches, the pins and ports the
    /// patches looked at and the rows they changed.
    pub(super) fn record(&mut self, ctx: &mut Ctx, prefix: &str, round: u32, now: HierWork) {
        // A new index at every use starts its count at zero.
        let was = if self.fresh || self.built != self.seen_built {
            HierWork::default()
        } else {
            self.seen
        };
        let rows = [
            ("builds", was.builds, now.builds),
            ("patches", was.patches, now.patches),
            ("touched", was.touched, now.touched),
            ("rows", was.rows, now.rows),
        ];
        for (name, old, new) in rows {
            #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
            let v = new.saturating_sub(old) as f64;
            ctx.env
                .events
                .metric(Some(round), &format!("{prefix}.hier.{name}"), v);
        }
        self.seen = now;
        self.seen_built = self.built;
    }
}

/// `sc_opt::apply` with every new buffer marked as inserted by a repair step and, with `place`,
/// committed `Placed` at its place in the same transaction (a `Place` operation, which
/// `sc_opt::verify` allows). With `centre` the place of a tree is where the middle of the cell
/// goes, so the lower-left corner is put half the cell size below and left of it. The caller
/// drops the transaction on `Err`.
#[allow(clippy::too_many_arguments, reason = "the edit and its marks")]
pub(super) fn apply_placed(
    txn: &mut sc_db::Txn<'_>,
    libs: &LibSet,
    names: &mut Names,
    plans: &[BufferPlan],
    resizes: &[ResizePlan],
    place: bool,
    centre: bool,
    marks: &sc_db::dont_touch::DontTouch,
) -> Result<sc_opt::Applied, Diagnostic> {
    let applied = apply(
        txn,
        libs,
        names,
        plans,
        resizes,
        sc_db::InstOrigin::Repair,
        marks,
    )?;
    if place {
        for &(inst, at) in &applied.buffers {
            let mut at = at;
            if centre
                && let sc_db::MasterRef::LibCell(c) = *txn.design().insts.master.get(inst.raw())
            {
                let size = libs.master(c).size;
                at.x -= size.x / 2;
                at.y -= size.y / 2;
            }
            txn.place(inst, at, Orient::N, sc_db::PlaceStatus::Placed)?;
        }
    }
    Ok(applied)
}

/// The classes in the order of the repair.
const CLASSES: [DrcClass; 3] = [
    DrcClass::Capacitance,
    DrcClass::Transition,
    DrcClass::Fanout,
];

fn class_ix(c: DrcClass) -> usize {
    CLASSES.iter().position(|&x| x == c).unwrap_or(0)
}

/// A net that violates, with its classes.
struct NetViol {
    net: u32,
    classes: [bool; 3],
}

impl NetViol {
    /// The first violating class in repair order.
    fn first(&self) -> usize {
        self.classes.iter().position(|&b| b).unwrap_or(0)
    }
}

fn group(rep: &DrcReport) -> Vec<NetViol> {
    let mut out: Vec<NetViol> = Vec::new();
    for r in &rep.records {
        if out.last().is_none_or(|l| l.net != r.net) {
            out.push(NetViol {
                net: r.net,
                classes: [false; 3],
            });
        }
        if let Some(l) = out.last_mut() {
            l.classes[class_ix(r.class)] = true;
        }
    }
    out
}

/// One move for a net.
enum Move {
    Resize(ResizePlan),
    Buffer {
        plan: Box<BufferPlan>,
        levels: u32,
        root_load_ff: f64,
        net_name: String,
    },
    /// One buffer at the input port that drives the net (`port_move`), with its note.
    PortBuffer {
        plan: Box<BufferPlan>,
        port: PortId,
        note: String,
    },
    /// Nothing; `tried` when a tree was asked for and gave none.
    Nothing,
}

struct Prop {
    flat: u32,
    drv: Option<Drv>,
    tried: bool,
    notes: Vec<Diagnostic>,
    mv: Move,
    inst: Option<InstId>,
    /// With `Move::Nothing`: why no move is left (`OPT0034`); `None` when a tree is still to
    /// be tried (a dry proposal).
    why: Option<String>,
    /// When the tree builder was asked and needed no buffer: why, for later rounds.
    tree_why: Option<String>,
    /// The driver, when it is marked `dont_touch` and so was not resized.
    marked: Option<InstId>,
}

/// Why a tree gave no buffer although the net violates.
pub(super) fn no_tree_why(root_load_ff: f64) -> String {
    format!(
        "the tree builder needs no buffer: by its stage estimate the net fits the driver with \
         {root_load_ff} fF left on it"
    )
}

/// The names of the classes in repair order, for messages.
const CLASS_NAMES: [&str; 3] = ["capacitance", "transition", "fanout"];

/// What `propose` reads.
struct Env<'a> {
    tm: Ready<'a>,
    source: &'a Source<'a>,
    model: &'a StageCalc<'a>,
    bufs: &'a [Buf],
    sizes: &'a Sizes,
    knobs: BuildKnobs,
    fallback: Option<f64>,
    buffered: &'a BTreeSet<Drv>,
    created: &'a BTreeSet<InstId>,
    port_buffered: &'a BTreeSet<PortId>,
    tree_why: &'a BTreeMap<Drv, String>,
    ids: &'a [LibCellId],
    logical: bool,
}

/// The move for net `v`. A `dry` proposal builds no tree: where one would be tried it gives
/// nothing and no reason, so it only names why the nets without a move have none.
#[allow(clippy::too_many_lines, reason = "the moves of a net in their order")]
fn propose(env: &Env<'_>, v: &NetViol, job: &NetJob, dry: bool) -> Result<Prop, Diagnostic> {
    let tm = env.tm;
    let d = env.source.design;
    let mut p = Prop {
        flat: v.net,
        drv: Drv::of(job),
        tried: false,
        notes: Vec::new(),
        mv: Move::Nothing,
        inst: None,
        why: None,
        tree_why: None,
        marked: None,
    };
    let Some(ns) = tm.net_stage(v.net, env.source.at) else {
        p.why = Some("the timer gives the net no driver stage".to_owned());
        return Ok(p);
    };
    let at = ns.at.unwrap_or(sc_core::geom::Point { x: 0, y: 0 });
    let first = v.first();
    // The strictly larger cells of the driver: the first that meets the limits of every
    // violating class, and the first that meets the first violating class.
    let mut all = None;
    let mut one = None;
    let mut driver_inst = None;
    // Why no larger cell is taken: the cells tried and the last estimate of the first class.
    let mut sizing = "the driver is a port or has no cell to resize".to_owned();
    // A stage with a driver cell has a driver vertex.
    let drv_v = tm.net_driver(v.net);
    debug_assert!(
        ns.driver.is_none() || drv_v.is_some(),
        "a net stage with a driver cell has a driver vertex"
    );
    if let (Some((pin, cell, out_pin)), Some(drv_v)) = (ns.driver, drv_v) {
        let mut tried_cells = 0_u32;
        // The last cell tried: its name, the test it failed and its value and limit.
        let mut last: Option<(String, &str, f64, f64, &str)> = None;
        let inst = *d.pins.inst.get(pin.raw());
        driver_inst = Some(inst);
        // A marked driver is never resized; a tree on its net leaves it as it is.
        let marked = env.source.dont_touch.inst(inst);
        if marked {
            p.marked = Some(inst);
        }
        let sink_trans = job
            .limits
            .sinks
            .iter()
            .filter_map(sc_timing::drc::SinkLimit::min_transition)
            .fold(f64::INFINITY, f64::min);
        let pin_cap_sum: f64 = ns.sinks.iter().map(|s| s.cap_ff).sum();
        // A buffer of this stage stays within the list of buffers.
        let ours = env.created.contains(&inst);
        for cand in env.sizes.larger(cell).filter(|_| !marked) {
            if ours && !env.ids.contains(&cand) {
                continue;
            }
            let lim = tm.pin_limits(&job.limits.driver_sdc, cand, out_pin);
            let fo_lim = lim.max_fanout.or(env.fallback);
            let ok_fo = fo_lim.is_none_or(|m| ns.fanout_load <= m);
            // The wire only adds to the pin capacitance: a cell that cannot carry the pins
            // cannot carry the net.
            tried_cells += 1;
            if let Some(m) = lim.max_cap.filter(|&m| pin_cap_sum > m) {
                let test = "the pin load alone is above the capacitance limit";
                last = Some((
                    tm.lib_cell_name(cand).to_owned(),
                    test,
                    pin_cap_sum,
                    m,
                    " fF",
                ));
                continue;
            }
            // The output pin of the larger cell where the timer puts it after the resize: the
            // place of the instance and the shapes of the new master.
            let cand_at = env
                .source
                .at
                .inst_place(inst)
                .and_then(|pl| {
                    sc_timing::stage::pin_at(
                        env.source.libs.master(cand),
                        usize::from(out_pin),
                        pl.at,
                        pl.orient,
                    )
                })
                .unwrap_or(at);
            let est = env
                .model
                .driver_stage_estimate(cand, out_pin, drv_v.0, cand_at, &ns.sinks)?;
            let ok_cap = lim.max_cap.is_none_or(|m| est.load_ff <= m);
            let tmax = lim.max_transition.unwrap_or(f64::INFINITY).min(sink_trans);
            let ok_tr = est.worst_slew_ps <= tmax;
            let ok = [ok_cap, ok_tr, ok_fo];
            let (test, val, lim_v, unit) = match first {
                0 => (
                    "the load is above the capacitance limit",
                    est.load_ff,
                    lim.max_cap.unwrap_or(f64::INFINITY),
                    " fF",
                ),
                1 => (
                    "the slew is above the transition limit",
                    est.worst_slew_ps,
                    tmax,
                    " ps",
                ),
                _ => (
                    "the fanout load is above the fanout limit",
                    ns.fanout_load,
                    fo_lim.unwrap_or(f64::INFINITY),
                    "",
                ),
            };
            last = Some((tm.lib_cell_name(cand).to_owned(), test, val, lim_v, unit));
            if (0..3).all(|c| !v.classes[c] || ok[c]) {
                all = Some(ResizePlan {
                    inst,
                    from: cell,
                    to: cand,
                });
                break;
            }
            if one.is_none() && ok[first] {
                one = Some(ResizePlan {
                    inst,
                    from: cell,
                    to: cand,
                });
            }
        }
        sizing = match last {
            None => format!("`{}` has no larger cell to go to", tm.lib_cell_name(cell)),
            Some((name, test, val, lim_v, unit)) => format!(
                "none of the {tried_cells} larger cells of `{}` meets the {} limit by the stage \
                 estimate (for the last, `{name}`, {test}: {val}{unit} against {lim_v}{unit})",
                tm.lib_cell_name(cell),
                CLASS_NAMES[first]
            ),
        };
    }
    p.inst = driver_inst;
    if let Some(r) = all {
        p.mv = Move::Resize(r);
        return Ok(p);
    }
    let buffered = p.drv.is_some_and(|k| env.buffered.contains(&k));
    let ours = driver_inst.is_some_and(|i| env.created.contains(&i));
    let fresh = p.drv.is_some() && !buffered && !ours;
    let tree = if fresh && !env.bufs.is_empty() {
        if dry {
            // A tree is still to be tried: no reason to give.
            if let Some(r) = one {
                p.mv = Move::Resize(r);
            }
            return Ok(p);
        }
        p.tried = true;
        let input = env.source.input(job, env.bufs, env.model, env.knobs)?;
        let b = build_net(&input)?;
        p.notes = b.notes;
        if !b.plan.buffers.is_empty() {
            let mut plan = b.plan;
            plan.net = Some(job.root);
            p.mv = Move::Buffer {
                plan: Box::new(plan),
                levels: b.levels,
                root_load_ff: b.root_load_ff,
                net_name: tm.net_name(v.net),
            };
            return Ok(p);
        }
        let why = no_tree_why(b.root_load_ff);
        if p.notes.is_empty() {
            p.tree_why = Some(why.clone());
        }
        why
    } else if env.bufs.is_empty() {
        "no buffer is allowed".to_owned()
    } else if ours {
        "the driver is a buffer of this stage, which gets no tree".to_owned()
    } else if matches!(p.drv, Some(Drv::Port(q)) if env.port_buffered.contains(&q)) {
        "the port got its buffer (`OPT0035`) before".to_owned()
    } else if let Some(why) = p.drv.and_then(|k| env.tree_why.get(&k)) {
        why.clone()
    } else {
        // `buffered`: the root of a net is always a driver pin or an input port.
        "the driver got a tree before".to_owned()
    };
    if let Some(r) = one {
        p.mv = Move::Resize(r);
        return Ok(p);
    }
    // An input port has no cell to resize: once its tree is done, one buffer at the port.
    if let Some(Drv::Port(port)) = p.drv
        && !env.bufs.is_empty()
        && !env.port_buffered.contains(&port)
    {
        if dry {
            return Ok(p);
        }
        match port_move(env, job, &ns, port)? {
            Ok(mv) => p.mv = mv,
            Err(w) => p.why = Some(format!("{sizing}; {tree}; no buffer at the port: {w}")),
        }
        return Ok(p);
    }
    p.why = Some(format!("{sizing}; {tree}"));
    Ok(p)
}

/// One buffer at input port `port`, which drives the flat net of `job` (`sc_opt::port_buffer`):
/// the port keeps the buffer input and the other top ports bound to its net, and the pins of the
/// top module on the net move to the buffer output. The cell is the first of the buffer list by
/// (area, cell) whose stage (at the port, every sink of the flat net but the ports that stay, at
/// the slew the port gives its input) meets the limits of its output pin under the SDC limits of
/// the net and the transition limits of the sinks, and whose input the port's own stage (its
/// drive as the check computes it, `Timer::port_stage_estimate`, with the ports that stay) meets
/// within the port's limits, the input limit of the buffer and the limits of the ports that stay;
/// else the largest. The sinks behind a child pin that closes a cycle stay on the port net but
/// are counted in the stage of the buffer. The buffer is
/// placed with its origin at the port pin. `Err` with the reason when the port has no place or
/// no pin can move.
#[allow(
    clippy::too_many_lines,
    reason = "the sinks split, the buffers tried in order, the plan and its note"
)]
fn port_move(
    env: &Env<'_>,
    job: &NetJob,
    ns: &sc_timing::stage::NetStage,
    port: PortId,
) -> Result<Result<Move, String>, Diagnostic> {
    let tm = env.tm;
    let lumped = env.logical || !tm.has_wire_model();
    let Some((port_at, _)) = tm.top_port(port, env.source.at) else {
        return Ok(Err("the port is not in the timing graph".to_owned()));
    };
    let port_at = match (env.logical, port_at) {
        (true, _) => sc_core::geom::Point { x: 0, y: 0 },
        (false, Some(a)) => a,
        (false, None) => return Ok(Err("the port has no place".to_owned())),
    };
    let root = &job.segs.segs[0];
    let stay: BTreeSet<PortId> = root.ports.iter().map(|e| e.port).collect();
    // The sinks of the stage and the limits of the net are both in the order of the sinks of
    // the net in the graph.
    let mut stays = Vec::new();
    let mut moves = Vec::new();
    let mut stay_trans = f64::INFINITY;
    for (k, s) in ns.sinks.iter().enumerate() {
        match ns.sink_ports.get(k).copied().flatten() {
            Some(q) if stay.contains(&q) => {
                stays.push(*s);
                if let Some(l) = job
                    .limits
                    .sinks
                    .get(k)
                    .and_then(sc_timing::drc::SinkLimit::min_transition)
                {
                    stay_trans = stay_trans.min(l);
                }
            }
            _ => moves.push(*s),
        }
    }
    let inf = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
    let sink_trans = job
        .limits
        .sinks
        .iter()
        .filter_map(sc_timing::drc::SinkLimit::min_transition)
        .fold(f64::INFINITY, f64::min);
    let port_cap = inf(job.limits.cap.map(|l| l.0));
    let port_trans = job
        .limits
        .driver_transition
        .iter()
        .flatten()
        .map(|l| l.0)
        .fold(f64::INFINITY, f64::min);
    let mut order: Vec<usize> = (0..env.bufs.len()).collect();
    order.sort_by(|&a, &b| {
        env.bufs[a]
            .area
            .total_cmp(&env.bufs[b].area)
            .then(env.bufs[a].cell.cmp(&env.bufs[b].cell))
    });
    // Where a pin of a buffer placed at the port is; the logical topology puts it at the port.
    let shift = |off: sc_core::geom::Point| {
        if env.logical {
            port_at
        } else {
            sc_core::geom::Point {
                x: port_at.x.saturating_add(off.x),
                y: port_at.y.saturating_add(off.y),
            }
        }
    };
    let mut chosen: Option<(usize, f64, f64)> = None;
    let mut last = (0, 0.0, 0.0);
    for &i in &order {
        let b = &env.bufs[i];
        let mut port_sinks = stays.clone();
        port_sinks.push(sc_timing::stage::StageSink {
            at: shift(b.in_off),
            cap_ff: b.timing.in_cap_ff,
            pin: None,
        });
        let Some(pe) =
            tm.port_stage_estimate(sc_timing::Scenario(0), port, port_at, &port_sinks, lumped)?
        else {
            return Ok(Err("the port is not in the timing graph".to_owned()));
        };
        let lin = tm.pin_limits(&job.limits.generic, b.cell, b.timing.in_pin);
        let lout = tm.pin_limits(&job.limits.generic, b.cell, b.timing.out_pin);
        let be = tm.stage_estimate(
            sc_timing::Scenario(0),
            b.cell,
            shift(b.out_off),
            &moves,
            pe.worst_slew_ps,
            lumped,
        )?;
        last = (i, pe.load_ff, be.load_ff);
        let ok_port = pe.load_ff <= port_cap
            && pe.worst_slew_ps <= port_trans.min(stay_trans).min(inf(lin.max_transition));
        let ok_buf = be.load_ff <= inf(lout.max_cap)
            && be.worst_slew_ps <= inf(lout.max_transition).min(sink_trans)
            && ns.fanout_load <= inf(lout.max_fanout.or(env.fallback));
        if ok_port && ok_buf {
            chosen = Some(last);
            break;
        }
    }
    let (i, port_load, buf_load) = chosen.unwrap_or(last);
    let b = &env.bufs[i];
    let Some(mut plan) = port_buffer(&job.segs, b.cell, port_at) else {
        return Ok(Err(
            "no pin of the top module on the net can move".to_owned()
        ));
    };
    plan.net = Some(job.root);
    let note = format!(
        "net `{}`, input port `{}`: one `{}` at the port drives the {} pins of the top module on \
         the net{}; by the stage estimate the port drives {port_load} fF and the buffer \
         {buf_load} fF",
        tm.net_name(job.flat),
        tm.net_driver(job.flat)
            .map(|v| tm.name(v))
            .unwrap_or_default(),
        b.name,
        plan.moves.len(),
        if chosen.is_some() {
            ""
        } else {
            " (the largest buffer: no buffer meets every limit)"
        },
    );
    Ok(Ok(Move::PortBuffer {
        plan: Box::new(plan),
        port,
        note,
    }))
}

/// A proposal with its claims and their dense index.
type Proposed = (Prop, Claims, Vec<u32>);

/// What a proposal touches, in one number space (nets by ID; instances after them).
struct Claims {
    /// Held exclusively: the driver instance and the design nets of the flat net.
    excl: Vec<u64>,
    /// The design nets of the flat net.
    own: Vec<u64>,
    /// The nets that an upsize puts more input capacitance on: read, not held. Two upsizes
    /// may share an input net (both only add load), but not with a move of that net's own
    /// driver stage, which was decided on the load it has now.
    reads: Vec<u64>,
}

fn claims(d: &sc_db::Design, tm: &Timer, p: &Prop, n_nets: u64) -> Claims {
    let mut own: Vec<u64> = tm
        .design_nets(p.flat)
        .iter()
        .map(|n| u64::from(n.raw()))
        .collect();
    own.sort_unstable();
    own.dedup();
    let mut excl = own.clone();
    let mut reads = Vec::new();
    if let Some(i) = p.inst {
        excl.push(n_nets + u64::from(i.raw()));
        if matches!(p.mv, Move::Resize(_)) {
            for q in d.pins_of(i) {
                if let Some(n) = *d.pins.net.get(q.raw()) {
                    let n = u64::from(n.raw());
                    if own.binary_search(&n).is_err() {
                        reads.push(n);
                    }
                }
            }
            reads.sort_unstable();
            reads.dedup();
        }
    }
    Claims { excl, own, reads }
}

/// Keeps the winners, in key order, that do not read a net that an earlier one holds as its
/// own, and do not hold one that an earlier one reads.
fn drop_read_conflicts(won: Vec<(Prop, Claims)>) -> Vec<Prop> {
    let mut owned: BTreeSet<u64> = BTreeSet::new();
    let mut read: BTreeSet<u64> = BTreeSet::new();
    let mut out = Vec::new();
    for (p, c) in won {
        if c.reads.iter().any(|n| owned.contains(n)) || c.own.iter().any(|n| read.contains(n)) {
            continue;
        }
        owned.extend(c.own.iter().copied());
        read.extend(c.reads.iter().copied());
        out.push(p);
    }
    out
}

/// One diagnostic per net and class that is left: the pin with the largest excess, and how many
/// pins of the net violate.
fn left_notes(tm: &Timer, rep: &DrcReport) -> Vec<Diagnostic> {
    let mut worst: BTreeMap<(u32, usize), (&DrcRecord, u64)> = BTreeMap::new();
    for r in &rep.records {
        let e = worst.entry((r.net, class_ix(r.class))).or_insert((r, 0));
        if r.excess() > e.0.excess() {
            e.0 = r;
        }
        e.1 += 1;
    }
    worst
        .into_values()
        .map(|(r, n)| {
            let (code, what, unit) = match r.class {
                DrcClass::Transition => (LEFT_TRANSITION, "transition", " ps"),
                DrcClass::Capacitance => (LEFT_CAPACITANCE, "load", " fF"),
                DrcClass::Fanout => (LEFT_FANOUT, "fanout load", ""),
            };
            let pins = if n > 1 {
                format!(" ({n} pins violate, this has the largest excess)")
            } else {
                String::new()
            };
            Diagnostic::new(
                code,
                format!(
                    "net `{}`, driver `{}`, pin `{}`: {what} {}{unit} is above the limit \
                     {}{unit} ({}){pins}",
                    tm.net_name(r.net),
                    tm.net_driver(r.net).map(|v| tm.name(v)).unwrap_or_default(),
                    tm.name(r.vertex),
                    r.value,
                    r.limit,
                    r.source.name()
                ),
            )
        })
        .collect()
}

/// One `OPT0034` per violating net with no move left, in the order of `work`: not for a net
/// whose tree attempt gave notes (they name the cause), nor for one with a move or a tree still
/// to try.
fn why_notes(
    tm: &Timer,
    work: &[(NetViol, NetJob)],
    props: &[Prop],
    noted: &BTreeSet<Drv>,
) -> Vec<Diagnostic> {
    work.iter()
        .zip(props)
        .filter(|(_, p)| {
            matches!(p.mv, Move::Nothing)
                && p.notes.is_empty()
                && !p.drv.is_some_and(|k| noted.contains(&k))
        })
        .filter_map(|((v, _), p)| {
            let why = p.why.as_ref()?;
            let classes: Vec<&str> = (0..3)
                .filter(|&c| v.classes[c])
                .map(|c| CLASS_NAMES[c])
                .collect();
            Some(Diagnostic::new(
                LEFT_NO_MOVE,
                format!(
                    "net `{}`, driver `{}`: no move is left for its {} violation: {why}",
                    tm.net_name(v.net),
                    tm.net_driver(v.net).map(|d| tm.name(d)).unwrap_or_default(),
                    classes.join(" and ")
                ),
            ))
        })
        .collect()
}

/// How many drivers `OPT0033` names.
const GAIN_NAMED: usize = 10;

/// The drivers of data nets whose load is left above the gain range of the fit of one of their
/// arcs: their count, and one warning (`OPT0033`) with the count and the [`GAIN_NAMED`] worst
/// (the largest gain over the top of the range, net order on a tie); none when there is none.
fn gain_notes(tm: sc_timing::drc::DrcReady<'_>) -> (u64, Option<Diagnostic>) {
    let mut all = tm.gain_overloads();
    let n = all.len() as u64;
    if all.is_empty() {
        return (0, None);
    }
    // Stable: equal shares keep net order.
    all.sort_by(|a, b| (b.gain / b.gain_hi).total_cmp(&(a.gain / a.gain_hi)));
    let named: Vec<String> = all
        .iter()
        .take(GAIN_NAMED)
        .map(|o| {
            format!(
                "`{}` ({}, net `{}`, pin `{}`: total load {} fF over {} fF is gain {}, top {})",
                tm.name(o.driver),
                tm.lib_cell_name(o.cell),
                tm.net_name(o.net),
                tm.lib_pin_name(o.cell, o.from_pin),
                o.load_ff,
                o.c_in_ff,
                o.gain,
                o.gain_hi
            )
        })
        .collect();
    let d = Diagnostic::new(
        LEFT_GAIN,
        format!(
            "{n} drivers are left above the gain range of the fit of one of their arcs; the \
             worst {}: {}",
            named.len(),
            named.join(", ")
        ),
    );
    (n, Some(d))
}

/// The note of `timing.drc` that says which drivers have no fanout limit (`TIM0711`).
fn no_fanout_limit_note(tm: &Timer, rep: &DrcReport) -> Option<Diagnostic> {
    tm.drc_diagnostics(rep)
        .into_iter()
        .find(|d| d.code().as_str() == "TIM0711")
}

fn counts_text(c: DrcCounts) -> String {
    format!(
        "{} capacitance, {} transition, {} fanout",
        c.capacitance, c.transition, c.fanout
    )
}

/// The buffers that may be inserted this round: the cells of `ids` the timer sees as buffers.
pub(super) fn buffer_list(
    tm: &Timer,
    libs: &LibSet,
    ids: &[LibCellId],
) -> (Vec<Buf>, Vec<Diagnostic>) {
    super::source::usable(
        ids.iter()
            .map(|&c| {
                let m = libs.master(c);
                let timing = tm.buffer_timing(sc_timing::Scenario(0), c);
                let off = |p: u16| sc_timing::stage::pin_offset(m, usize::from(p));
                super::source::Cand {
                    cell: c,
                    name: m.name.clone(),
                    area: m.area_um2,
                    offs: timing.map_or_else(Default::default, |t| (off(t.in_pin), off(t.out_pin))),
                    timing,
                }
            })
            .collect(),
    )
}

fn count(ctx: &mut Ctx, round: u32, name: &str, v: u64) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    ctx.env
        .events
        .metric(Some(round), &format!("opt.buffer.repair.{name}"), v as f64);
}

/// Runs the rounds.
///
/// # Errors
/// What the timer, the tree builder, the edit and its check report. Commits of earlier rounds
/// are counted in `st.commits`, so the caller can take them back.
#[allow(clippy::too_many_lines, reason = "the steps of a round in order")]
pub(super) fn repair(
    ctx: &mut Ctx,
    inp: &RepairIn<'_>,
    st: &mut RepairState,
) -> Result<RepairOut, Diagnostic> {
    let mut out = RepairOut {
        rounds: Vec::new(),
        stop: Stop::Clean,
        start: DrcCounts::default(),
        left: DrcCounts::default(),
        upsized: 0,
        buffered_nets: 0,
        buffers: 0,
        by_cell: BTreeMap::new(),
        buffer_area_um2: 0.0,
        gain_overloads: 0,
    };
    // The cells that can replace each other, once.
    let sizes = {
        let snap = ctx.db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        Sizes::new(libs, |n| inp.dont_use.matches(n))
    };
    let mut round = 0_u32;
    loop {
        round += 1;
        let phase = ctx.env.live.phase("repair");
        ctx.env
            .live
            .progress(u64::from(round), u64::from(inp.rounds) + 1);
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let committed = sc_db::DesignPlacement::of(ctx.db.id(), &snap);
        let at: &dyn sc_db::PlacementView = match &st.overlay {
            Some(o) => o,
            None => &committed,
        };
        let cfg = TimerCfg {
            tk: inp.tk,
            wk: inp.wk,
            fanout_fallback: inp.fanout_fallback,
            margin: inp.margin,
        };
        let (guard, timer_notes, rep) = st.timers.round(ctx, at, &cfg, round)?;
        let tm = Ready::of(&guard);
        let marks = st.hier.marks(tm.timer());
        let counts = DrcCounts::of(&rep);
        if round == 1 && inp.first_notes {
            for n in timer_notes {
                ctx.env.emit(n);
            }
        }
        count(ctx, round, "violations.capacitance", counts.capacitance);
        count(ctx, round, "violations.transition", counts.transition);
        count(ctx, round, "violations.fanout", counts.fanout);
        if round == 1 {
            out.start = counts;
        }
        out.left = counts;
        // The row of the last kept round (its violations are these) or, in round 1, the start.
        let drv = counts.transition + counts.capacitance + counts.fanout;
        if !st.rows.started() {
            // `drc` mode: no tree phase, so the first check is the start.
            st.rows.start(&ctx.env.live, drv);
        }
        if st.rows.waits() {
            let left: BTreeSet<sc_core::id::NetId> = rep
                .records
                .iter()
                .flat_map(|r| tm.design_nets(r.net))
                .collect();
            st.rows.settle(&ctx.env.live, drv, &left);
        }
        if rep.records.is_empty() {
            out.stop = Stop::Clean;
            if let Some(n) = no_fanout_limit_note(&tm, &rep) {
                ctx.env.emit(n);
            }
            let (n, d) = gain_notes(*tm);
            out.gain_overloads = n;
            if let Some(d) = d {
                ctx.env.emit(d);
            }
            break;
        }
        let at_limit = round > inp.rounds;
        // The moves.
        let viols = group(&rep);
        let hier = st.hier.get(snap.epoch, design, libs)?;
        let hier_now = hier.index().work();
        st.hier.record(ctx, "opt.buffer.repair", round, hier_now);
        let source = Source {
            timer: tm,
            at,
            hier: &hier,
            design,
            libs,
            logical: inp.logical,
            slacks: &[],
            root_stage: false,
            dont_touch: &marks,
        };
        let ix = tm.drc_index();
        let mut work: Vec<(NetViol, NetJob)> = Vec::new();
        for v in viols {
            match source.classify(&ix, v.net) {
                Ok(j) => work.push((v, j)),
                Err(super::source::Skip::DontTouch) => {
                    for (o, f) in source.touched(v.net) {
                        st.hier.blocked.add(o, f);
                    }
                }
                Err(_) => {}
            }
        }
        drop(ix);
        let (bufs, buf_notes) = buffer_list(&tm, libs, inp.ids);
        if round == 1 && inp.first_notes {
            for n in buf_notes {
                ctx.env.emit(n);
            }
        }
        let inputs = tm.driver_inputs();
        let model = tm
            .timer()
            .stage_calc(
                sc_timing::Scenario(0),
                StageWire::of(inp.logical || !tm.has_wire_model()),
            )?
            .with_inputs(&inputs);
        let mut bknobs = inp.bknobs;
        bknobs.step_dbu = super::buffer::step_dbu(inp.dp_step_um, tm.dbu_per_um());
        let env = Env {
            tm,
            source: &source,
            model: &model,
            bufs: &bufs,
            sizes: &sizes,
            knobs: bknobs,
            fallback: inp.fanout_fallback,
            buffered: &st.buffered,
            created: &st.created,
            port_buffered: &st.port_buffered,
            tree_why: &st.tree_why,
            ids: inp.ids,
            logical: inp.logical,
        };
        let propose_phase = ctx.env.live.phase("propose");
        // At the round limit the proposals are dry: they only name the nets with no move.
        // A proposal may build a tree, whose cost is the terminals of its net: the largest start
        // first.
        let props = try_map_costed(
            &work,
            |(_, job)| job.terminals(),
            |_, (v, job)| propose(&env, v, job, at_limit),
        )?;
        drop(propose_phase);
        if at_limit {
            out.stop = Stop::RoundLimit;
            ctx.env.emit(Diagnostic::new(
                ROUND_LIMIT,
                format!(
                    "the repair stopped at `opt.buffer.rounds` = {}; left: {}",
                    inp.rounds,
                    counts_text(counts)
                ),
            ));
            for n in left_notes(&tm, &rep) {
                ctx.env.emit(n);
            }
            for n in why_notes(&tm, &work, &props, &st.noted) {
                ctx.env.emit(n);
            }
            if let Some(n) = no_fanout_limit_note(&tm, &rep) {
                ctx.env.emit(n);
            }
            let (n, d) = gain_notes(*tm);
            out.gain_overloads = n;
            if let Some(d) = d {
                ctx.env.emit(d);
            }
            st.hier.keep(hier, snap.epoch);
            break;
        }
        // The nets with no move, for `OPT0034` when the round commits nothing.
        let whys = why_notes(&tm, &work, &props, &st.noted);
        // A tree that gave nothing is not asked for again, and its notes come once.
        let n_nets = u64::from(design.nets.len());
        let mut live: Vec<(CommitKey, Prop, Claims)> = Vec::new();
        let mut tried: Vec<Drv> = Vec::new();
        for ((v, _), p) in work.iter().zip(props) {
            if let Some(i) = p.marked {
                st.hier
                    .blocked
                    .add(sc_opt::Object::Inst(i), sc_opt::Fix::Resize);
            }
            if p.tried
                && !matches!(p.mv, Move::Buffer { .. } | Move::PortBuffer { .. })
                && let Some(k) = p.drv
            {
                tried.push(k);
                if !p.notes.is_empty() {
                    st.noted.insert(k);
                } else if let Some(w) = &p.tree_why {
                    st.tree_why.insert(k, w.clone());
                }
                for n in &p.notes {
                    ctx.env.emit(n.clone());
                }
            }
            if matches!(p.mv, Move::Nothing) {
                continue;
            }
            let c = claims(design, &tm, &p, n_nets);
            let key = CommitKey {
                priority: i64::try_from(v.first()).unwrap_or(0),
                id: u64::from(v.net),
            };
            live.push((key, p, c));
        }
        // A dense index of the claimed resources.
        let mut all: Vec<u64> = live
            .iter()
            .flat_map(|(_, _, c)| c.excl.iter().copied())
            .collect();
        all.sort_unstable();
        all.dedup();
        let dense: Vec<(CommitKey, Proposed)> = live
            .into_iter()
            .map(|(k, p, c)| {
                let d: Vec<u32> = c
                    .excl
                    .iter()
                    .filter_map(|r| all.binary_search(r).ok())
                    .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
                    .collect();
                (k, (p, c, d))
            })
            .collect();
        let resolve = ctx.env.live.phase("resolve");
        let won = commit_round(dense, all.len(), |(_, _, d)| d.as_slice())?.won;
        drop(resolve);
        let won = drop_read_conflicts(won.into_iter().map(|(p, c, _)| (p, c)).collect());
        for k in tried {
            st.buffered.insert(k);
        }
        if won.is_empty() {
            out.stop = Stop::NoMove;
            ctx.env.emit(Diagnostic::new(
                NO_MOVE,
                format!(
                    "the repair stopped after {} rounds with no move left; left: {}",
                    round - 1,
                    counts_text(counts)
                ),
            ));
            for n in left_notes(&tm, &rep) {
                ctx.env.emit(n);
            }
            for n in whys {
                ctx.env.emit(n);
            }
            if let Some(n) = no_fanout_limit_note(&tm, &rep) {
                ctx.env.emit(n);
            }
            let (n, d) = gain_notes(*tm);
            out.gain_overloads = n;
            if let Some(d) = d {
                ctx.env.emit(d);
            }
            st.hier.keep(hier, snap.epoch);
            break;
        }
        // The edit.
        let mut plans: Vec<BufferPlan> = Vec::new();
        let mut resizes: Vec<ResizePlan> = Vec::new();
        let mut touched: Vec<ModuleId> = Vec::new();
        let mut r_out = RoundOut {
            violations: counts,
            upsized: 0,
            buffered_nets: 0,
            buffers: 0,
        };
        let mut notes: Vec<Diagnostic> = Vec::new();
        let (mut ports, mut area_added) = (0_u64, 0.0_f64);
        let mut moved: Vec<Vec<sc_core::id::NetId>> = Vec::new();
        for p in won {
            moved.push(tm.design_nets(p.flat));
            if let (Some(k), Move::Buffer { .. } | Move::PortBuffer { .. }) = (p.drv, &p.mv) {
                st.buffered.insert(k);
            }
            match p.mv {
                Move::Resize(r) => {
                    area_added += libs.master(r.to).area_um2.unwrap_or(0.0)
                        - libs.master(r.from).area_um2.unwrap_or(0.0);
                    r_out.upsized += 1;
                    resizes.push(r);
                }
                Move::Buffer {
                    plan,
                    levels,
                    root_load_ff,
                    net_name,
                } => {
                    r_out.buffered_nets += 1;
                    r_out.buffers += plan.buffers.len() as u64;
                    for nb in &plan.buffers {
                        if let Some(b) = bufs.iter().find(|b| b.cell == nb.cell) {
                            *out.by_cell.entry(b.name.clone()).or_default() += 1;
                            out.buffer_area_um2 += b.area;
                            area_added += b.area;
                        }
                    }
                    touched.extend(plan.nets.iter().copied());
                    touched.extend(plan.buffers.iter().map(|x| x.module));
                    notes.extend(p.notes);
                    notes.push(Diagnostic::new(
                        BUFFERED,
                        format!(
                            "net `{net_name}`: {} buffers in {levels} levels, {root_load_ff} \
                             fF left on the driver",
                            plan.buffers.len(),
                        ),
                    ));
                    plans.push(*plan);
                }
                Move::PortBuffer { plan, port, note } => {
                    st.port_buffered.insert(port);
                    ports += 1;
                    r_out.buffered_nets += 1;
                    r_out.buffers += plan.buffers.len() as u64;
                    for nb in &plan.buffers {
                        if let Some(b) = bufs.iter().find(|b| b.cell == nb.cell) {
                            *out.by_cell.entry(b.name.clone()).or_default() += 1;
                            out.buffer_area_um2 += b.area;
                            area_added += b.area;
                        }
                    }
                    touched.extend(plan.nets.iter().copied());
                    touched.extend(plan.buffers.iter().map(|x| x.module));
                    notes.extend(p.notes);
                    notes.push(Diagnostic::new(PORT_BUFFER, note));
                    plans.push(*plan);
                }
                Move::Nothing => {}
            }
        }
        plans.sort_by_key(|p| p.net);
        resizes.sort_by_key(|r| r.inst);
        let edit = ctx.env.live.phase("edit");
        let mut names = Names::scan(design, &touched);
        let mut txn = ctx.db.begin();
        let applied = match apply_placed(
            &mut txn, libs, &mut names, &plans, &resizes, st.place, false, &marks,
        ) {
            Ok(a) => a,
            Err(e) => {
                drop(txn);
                return Err(e);
            }
        };
        if let Err(e) = verify(&hier, &txn) {
            drop(txn);
            return Err(e);
        }
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit("opt.buffer");
        st.hier.commit = Some((snap.epoch, change.epoch, delta));
        st.hier.keep(hier, snap.epoch);
        drop(edit);
        st.commits += 1;
        for n in notes {
            ctx.env.emit(n);
        }
        st.created.extend(applied.buffers.iter().map(|b| b.0));
        st.changed.extend(applied.buffers.iter().map(|b| b.0));
        st.changed.extend(resizes.iter().map(|r| r.inst));
        if let Some(o) = st.overlay.as_mut() {
            for &(inst, at) in &applied.buffers {
                o.place(inst, at, Orient::N);
            }
        }
        st.rows.kept(
            round,
            [r_out.upsized, r_out.buffered_nets - ports, ports],
            r_out.buffers,
            area_added,
            moved,
        );
        out.upsized += r_out.upsized;
        out.buffered_nets += r_out.buffered_nets;
        out.buffers += r_out.buffers;
        count(ctx, round, "upsized", r_out.upsized);
        count(ctx, round, "buffered_nets", r_out.buffered_nets);
        count(ctx, round, "buffers", r_out.buffers);
        out.rounds.push(r_out);
        drop(phase);
    }
    Ok(out)
}
