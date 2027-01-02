//! `cts.refine`: the passes of `sc_cts::refine` against the timer in propagated mode.
//!
//! One timer and one parasitics estimator serve the whole command. Each pass reads the clock
//! tree record of the committed design, builds the trees of `sc_cts::refine` (one per clock
//! root, the trees below clock gates hung under their gate), asks the timer for the latency
//! and slew at the input pin of every node (`Timer::clock_pin_times_alone`), lets `sc-cts`
//! propose the moves, commits them in one transaction with the legalisation of the cells they
//! touch, syncs the timer and keeps the pass or undoes it. The `ctree` hook of the record follows
//! every commit. A resize or a move on the clock network makes the timer's values stale; the
//! read runs the clock pre-pass alone, not a full update, since the command reads nothing of the
//! data path. A repeater is a topology edit of the clock network, which builds the timer again
//! (`IncrStats::rebuilds_clock_network`).
#![allow(
    clippy::many_single_char_names,
    reason = "short names of tree nodes, cells and passes in loops"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::{Diagnostic, Severity};
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::{DesignPlacement, MasterRef, PlaceStatus, Snapshot};
use craft_kernel::Ctx;
use sc_buffer::{BufferCell, BuildKnobs};
use sc_ctree::{ClockTreeRecord, NodeData, Obj, Role, Tree};
use sc_cts::codes::{INTERNAL, REBUILT, REFINE_NO_LATENCY, REFINED, UNCLOCKED};
use sc_cts::refine::{
    Cx, Figures, Kind, Limits, Meas, NONE, Pass, RCell, RNode, RTree, Set, Split, SplitCx, figures,
};
use sc_cts::{CtsKnobs, CtsRefineKnobs};
use sc_opt::{BufferPlan, NetRef, NewBuffer, PinMove, ResizePlan};
use sc_place::{ObjSrc, PlaceModel};
use sc_timing::incr::IncrStats;
use sc_timing::stage::StageWire;
use sc_timing::{Estimator, Timer, TimingKnobs, VertexId, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::accept::Accept;
use super::build::{Cells, master_pin, setup};
use super::cmd::cts_flow;

/// One tree of the refinement and what it stands for in the design.
#[derive(Clone)]
struct Forest {
    tree: RTree,
    /// Per node: the object of the record (the input pin of a repeater, gate or sink; the
    /// root), and the vertex where the timer measures it.
    objs: Vec<Obj>,
    verts: Vec<Option<VertexId>>,
    /// Per node: the instance of a buffer.
    insts: Vec<Option<InstId>>,
    /// Per node: the net it drives (root, buffers, fixed cells).
    nets: Vec<Option<NetId>>,
}

/// The cells: those of `cts.cells` first (usable), then the other buffers on the trees.
struct CellTable {
    cells: Vec<RCell>,
    index: BTreeMap<LibCellId, u16>,
}

fn rcell(
    libs: &craft_db::LibSet,
    timer: &Timer,
    id: LibCellId,
    max_cap: f64,
    usable: bool,
) -> Option<RCell> {
    let m = libs.master(id);
    let bt = timer.buffer_timing(sc_timing::Scenario(0), id)?;
    Some(RCell {
        buf: BufferCell {
            cell: id,
            name: m.name.clone(),
            area_um2: m.area_um2.unwrap_or(0.0),
            in_cap_ff: bt.in_cap_ff,
            in_fanout: bt.in_fanout_load.unwrap_or(1.0),
            in_max_trans: f64::INFINITY,
            out_max_cap: max_cap,
            out_max_fanout: f64::INFINITY,
            out_max_trans: f64::INFINITY,
            in_off: sc_timing::stage::pin_offset(m, usize::from(bt.in_pin)),
            out_off: sc_timing::stage::pin_offset(m, usize::from(bt.out_pin)),
            width_sites: 0,
        },
        out_pin: bt.out_pin,
        in_pin: bt.in_pin,
        offs: sc_cts::refine::ORIENTS
            .iter()
            .map(|&o| {
                let at = |pin: u16| {
                    sc_timing::stage::pin_at(m, usize::from(pin), Point { x: 0, y: 0 }, o)
                        .unwrap_or(Point { x: 0, y: 0 })
                };
                [at(bt.in_pin), at(bt.out_pin)]
            })
            .collect(),
        usable,
    })
}

impl CellTable {
    fn new(libs: &craft_db::LibSet, timer: &Timer, cells: &Cells) -> CellTable {
        let mut t = CellTable {
            cells: Vec::new(),
            index: BTreeMap::new(),
        };
        for (k, &id) in cells.ids.iter().enumerate() {
            let cap = cells.model.cells[k].max_cap_ff;
            if let Some(c) = rcell(libs, timer, id, cap, true)
                && let Ok(i) = u16::try_from(t.cells.len())
            {
                t.index.insert(id, i);
                t.cells.push(c);
            }
        }
        t
    }

    /// The index of buffer cell `id`, added as a cell the refinement does not use.
    fn of(&mut self, libs: &craft_db::LibSet, timer: &Timer, id: LibCellId) -> Option<u16> {
        if let Some(&i) = self.index.get(&id) {
            return Some(i);
        }
        let c = rcell(libs, timer, id, f64::INFINITY, false)?;
        let i = u16::try_from(self.cells.len()).ok()?;
        self.index.insert(id, i);
        self.cells.push(c);
        Some(i)
    }
}

/// The trees of the record of `d`, one per tree without a parent gate, with the trees below
/// gates hung under their gate node.
#[allow(clippy::too_many_lines, reason = "one arm per role")]
fn forests(
    d: &craft_db::Design,
    rec: &ClockTreeRecord,
    timer: &Timer,
    place: &dyn craft_db::PlacementView,
    table: &mut CellTable,
) -> Result<Vec<Forest>, Diagnostic> {
    let libs = d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let below: BTreeMap<u32, usize> = rec
        .trees()
        .iter()
        .enumerate()
        .filter_map(|(k, t)| t.meta().parent_gate.map(|g| (g, k)))
        .collect();
    let origin = |i: InstId| Point {
        x: *d.insts.x.get(i.raw()),
        y: *d.insts.y.get(i.raw()),
    };
    let mut out = Vec::new();
    for top in rec
        .trees()
        .iter()
        .filter(|t| t.meta().parent_gate.is_none())
    {
        let mut f = Parts::default();
        let mut nodes: Vec<RNode> = Vec::new();
        // (tree, record node, parent in `nodes`), breadth first.
        let mut queue: std::collections::VecDeque<(&Arc<Tree>, u32, u32)> =
            std::collections::VecDeque::new();
        // The root.
        let root_obj = top.root();
        let (kind, vert) = match root_obj {
            Obj::Pin(p) => {
                let cell = master_pin(d, p).and_then(|(_, ix, inst)| {
                    let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
                        return None;
                    };
                    Some((c, u16::try_from(ix).ok()?))
                });
                (
                    Kind::Root(cell),
                    timer
                        .leaf_pin(sc_timing::Scenario(0), p, place)
                        .map(|l| VertexId(l.vertex)),
                )
            }
            _ => (
                Kind::Root(None),
                match root_obj {
                    Obj::Port(p) => timer.port_vertex(p).map(VertexId),
                    _ => None,
                },
            ),
        };
        nodes.push(RNode {
            parent: NONE,
            kind,
            at: top.at(0),
            orient: Orient::N,
        });
        f.objs.push(root_obj);
        f.verts.push(vert);
        f.insts.push(None);
        f.nets.push(top.net(0));
        for c in top.children(0) {
            queue.push_back((top, c, 0));
        }
        while let Some((t, i, parent)) = queue.pop_front() {
            let role = t.role(i);
            if role == Role::Steiner {
                for c in t.children(i) {
                    queue.push_back((t, c, parent));
                }
                continue;
            }
            let obj = t.obj(i);
            let me = u32::try_from(nodes.len())
                .map_err(|_| Diagnostic::new(INTERNAL, "too many nodes"))?;
            let (kind, at, inst, vert) = match obj {
                Obj::Pin(p) => {
                    let leaf = timer.leaf_pin(sc_timing::Scenario(0), p, place);
                    let vert = leaf.map(|l| VertexId(l.vertex));
                    let at = leaf.and_then(|l| l.at).unwrap_or_else(|| t.at(i));
                    let cap = leaf.map_or(0.0, |l| l.cap_ff);
                    let mp = master_pin(d, p);
                    match (role, mp) {
                        // A gate that the clock enters through several pins has the tree below
                        // it under one of them. Another one is a load of its net: the clock
                        // does not end there, so it has no latency of its own.
                        (Role::Gate, Some((_, ix, inst))) if !below.contains_key(&p.raw()) => {
                            let pin = match *d.insts.master.get(inst.raw()) {
                                MasterRef::LibCell(c) => u16::try_from(ix).ok().map(|ix| (c, ix)),
                                MasterRef::Module(_) => None,
                            };
                            (Kind::Leaf { cap_ff: cap, pin }, at, None, None)
                        }
                        (r, Some((m, ix, inst))) if r.is_repeater() || r == Role::Gate => {
                            let MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
                                return Err(Diagnostic::new(INTERNAL, "a clock cell is a module"));
                            };
                            let buf = (r == Role::Buffer)
                                .then(|| table.of(libs, timer, cell))
                                .flatten();
                            if let Some(c) = buf {
                                (Kind::Buffer { cell: c }, origin(inst), Some(inst), vert)
                            } else {
                                // The output pin: the root of the tree below a gate, or the
                                // output of the repeater.
                                let out_pin = if r == Role::Gate {
                                    below
                                        .get(&p.raw())
                                        .and_then(|&k| match rec.trees()[k].root() {
                                            Obj::Pin(o) => master_pin(d, o).map(|x| x.1),
                                            _ => None,
                                        })
                                } else {
                                    m.repeater().map(|x| usize::from(x.output))
                                };
                                let Some(op) = out_pin else {
                                    return Err(Diagnostic::new(
                                        INTERNAL,
                                        "a clock cell has no output pin",
                                    ));
                                };
                                let out = sc_timing::stage::pin_at(
                                    m,
                                    op,
                                    origin(inst),
                                    *d.insts.orient.get(inst.raw()),
                                )
                                .unwrap_or(at);
                                (
                                    Kind::Fixed {
                                        cell,
                                        out_pin: u16::try_from(op).unwrap_or(0),
                                        out,
                                        in_cap_ff: cap,
                                        in_pin: u16::try_from(ix).unwrap_or(0),
                                    },
                                    at,
                                    None,
                                    vert,
                                )
                            }
                        }
                        (_, mp) => {
                            let pin = mp.and_then(|(_, ix, inst)| {
                                let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
                                    return None;
                                };
                                Some((c, u16::try_from(ix).ok()?))
                            });
                            (Kind::Leaf { cap_ff: cap, pin }, at, None, vert)
                        }
                    }
                }
                Obj::Port(port) => (
                    Kind::Leaf {
                        cap_ff: 0.0,
                        pin: None,
                    },
                    t.at(i),
                    None,
                    timer.port_vertex(port).map(VertexId),
                ),
                Obj::Point => continue,
            };
            let orient = inst.map_or(Orient::N, |i| *d.insts.orient.get(i.raw()));
            nodes.push(RNode {
                parent,
                kind,
                at,
                orient,
            });
            f.objs.push(obj);
            f.verts.push(vert);
            f.insts.push(inst);
            if role == Role::Gate {
                let Obj::Pin(p) = obj else { continue };
                if let Some(&k) = below.get(&p.raw()) {
                    let g = &rec.trees()[k];
                    f.nets.push(g.net(0));
                    for c in g.children(0) {
                        queue.push_back((g, c, me));
                    }
                } else {
                    f.nets.push(None);
                }
            } else {
                f.nets.push(t.net(i));
                for c in t.children(i) {
                    queue.push_back((t, c, me));
                }
            }
        }
        let tree = RTree::new(nodes).map_err(|why| {
            Diagnostic::new(
                INTERNAL,
                format!("a clock tree is not a refinement tree: {why}"),
            )
        })?;
        out.push(Forest {
            tree,
            objs: f.objs,
            verts: f.verts,
            insts: f.insts,
            nets: f.nets,
        });
    }
    Ok(out)
}

/// The columns of a [`Forest`] while its tree is collected.
#[derive(Default)]
struct Parts {
    objs: Vec<Obj>,
    verts: Vec<Option<VertexId>>,
    insts: Vec<Option<InstId>>,
    nets: Vec<Option<NetId>>,
}

/// The figures of the trees and what they cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct Fig {
    /// The largest sink latency over both edges, in ps.
    pub latency_max_ps: f64,
    /// The largest global skew of the two edges, in ps.
    pub skew_ps: f64,
    /// The largest slew at a node of the trees, in ps.
    pub slew_max_ps: f64,
    /// The buffers of the trees.
    pub buffers: u64,
    /// Their area in um^2.
    pub area_um2: f64,
    /// The largest tracking error at a sink, in ps: its latency less the median of its
    /// clock root's sinks at the same edge.
    pub track_worst_ps: f64,
    /// The 95th percentile of the tracking error, in ps.
    pub track_p95_ps: f64,
}

/// One pass.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PassOut {
    /// The round, from 1; 0 for the sizing for area after the rounds.
    pub round: u32,
    /// `speed`, `relocate`, `repeaters` or `recover`; `area` after the rounds.
    pub pass: String,
    /// The moves proposed: buffers resized or moved, or nets that got repeaters.
    pub moves: u64,
    /// Whether the pass was kept.
    pub kept: bool,
    /// What the stage model predicted for the moves; `null` for repeaters.
    pub predicted: Option<Predicted>,
    /// The figures after the pass, as the timer gives them.
    pub after: Fig,
}

/// The figures the stage model predicts for the moves of a pass.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Predicted {
    /// The largest sink latency in ps.
    pub latency_max_ps: f64,
    /// The global skew in ps.
    pub skew_ps: f64,
}

impl Predicted {
    fn of(f: Figures) -> Predicted {
        Predicted {
            latency_max_ps: f.latency_max,
            skew_ps: f.skew,
        }
    }
}

/// The parameters of `cts.refine`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RefineParams {}

/// The output of `cts.refine`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct RefineOut {
    /// The figures before.
    pub before: Fig,
    /// The figures after.
    pub after: Fig,
    /// The skew bound the passes kept, in ps.
    pub max_skew_ps: f64,
    /// The slew limit, in ps.
    pub max_slew_ps: f64,
    /// The passes in order.
    pub passes: Vec<PassOut>,
    /// Whether the state the passes ended in was not the best within the bounds, so the
    /// passes after the best were taken back.
    pub restored: bool,
    /// The planned detour wire taken out of the record, in database units.
    pub detour_removed_dbu: i64,
    /// Syncs of the timer that built it again, and of those for a change of the clock network.
    pub timer_rebuilds: u64,
    /// Of those, for a change of the clock network.
    pub timer_rebuilds_clock_network: u64,
    /// Clock pre-passes run to read the clock times after an edit of the clock network; the
    /// data arrivals are not updated.
    pub timer_clock_passes: u64,
}

/// The state of the command between passes.
struct Run {
    timer: Timer,
    para: Estimator,
    table: CellTable,
    lim: Limits,
    split: BuildKnobs,
    /// The objects `set_dont_touch` marks, and the fixes they stopped over the command.
    marks: craft_db::dont_touch::DontTouch,
    blocked: std::cell::RefCell<sc_opt::Blocked>,
}

/// The trees, their measurements and figures at the committed design. An undo restores the
/// design exactly, so the state before a commit stands for it again.
#[derive(Clone)]
struct State {
    forests: Vec<Forest>,
    meas: Vec<Meas>,
    fig: Fig,
    /// The earliest sink latency over both edges, in ps: the floor of sizing for area.
    latency_min_ps: f64,
}

/// The figures the model gives for the trees the committed design has now, against those of
/// `prior`: the measured values of `prior` plus the change of the model's times from the tree
/// before to the tree after, with every cell at the place it has on its site. `None` when a
/// tree has other nodes than before (repeaters were added).
fn predict_legal(
    r: &Run,
    prior: &State,
    forests: &[Forest],
) -> Result<Option<Figures>, Diagnostic> {
    if prior.forests.len() != forests.len() {
        return Ok(None);
    }
    let model = r
        .timer
        .stage_calc(sc_timing::Scenario(0), StageWire::Clock)?;
    let cells = &r.table.cells;
    let mut pm = Vec::with_capacity(forests.len());
    for (k, after) in forests.iter().enumerate() {
        let before = &prior.forests[k];
        if before.objs.len() != after.objs.len() {
            return Ok(None);
        }
        let index: std::collections::HashMap<Obj, usize> = after
            .objs
            .iter()
            .enumerate()
            .map(|(i, &o)| (o, i))
            .collect();
        let Some(map) = before
            .objs
            .iter()
            .map(|o| index.get(o).copied())
            .collect::<Option<Vec<usize>>>()
        else {
            return Ok(None);
        };
        let root = prior.meas[k].slew[0];
        let tb = sc_cts::refine::model_times(&before.tree, cells, &model, root)?;
        let ta = sc_cts::refine::model_times(&after.tree, cells, &model, root)?;
        pm.push(sc_cts::refine::predict_from_times(
            &prior.meas[k],
            &tb,
            &ta,
            &map,
        ));
    }
    let pairs: Vec<(&RTree, &Meas)> = prior.forests.iter().map(|f| &f.tree).zip(&pm).collect();
    Ok(Some(figures(&pairs)))
}

/// The trees, their times and figures after the edits so far. With `prior` (the state before
/// a pass) also the figures the model predicts for the cells where the legaliser put them,
/// made before the timer reads the clock times.
fn measure(
    ctx: &mut Ctx,
    r: &mut Run,
    prior: Option<&State>,
) -> Result<(State, Option<Figures>), Diagnostic> {
    let snap = ctx.db.snapshot();
    let place = DesignPlacement::of(ctx.db.id(), &snap);
    r.timer.sync(&ctx.db, &place, &mut r.para, &ctx.env.job)?;
    let rec = ClockTreeRecord::of(&snap.design)
        .filter(|x| x.is_live())
        .ok_or_else(|| {
            Diagnostic::new(
                sc_ctree::codes::NO_TREE,
                "the clock tree record was dropped during refinement",
            )
        })?;
    let forests = forests(&snap.design, rec, &r.timer, &place, &mut r.table)?;
    let predicted = match prior {
        Some(p) => predict_legal(r, p, &forests)?,
        None => None,
    };
    let mut meas = Vec::with_capacity(forests.len());
    let mut fig = Fig::default();
    // One read for the pins of every tree: the clock times are brought up to date once.
    let all: Vec<VertexId> = forests
        .iter()
        .flat_map(|f| f.verts.iter().map(|v| v.unwrap_or(VertexId(u32::MAX))))
        .collect();
    let mut all_times = r
        .timer
        .clock_pin_times_alone(sc_timing::Scenario(0), &all, &ctx.env.job)?
        .into_iter();
    for f in &forests {
        let verts: Vec<VertexId> = f
            .verts
            .iter()
            .map(|v| v.unwrap_or(VertexId(u32::MAX)))
            .collect();
        let times: Vec<_> = all_times.by_ref().take(verts.len()).collect();
        let mut m = Meas {
            arr: vec![[f64::NAN; 2]; verts.len()],
            slew: vec![[f64::NAN; 2]; verts.len()],
        };
        for (i, t) in times.iter().enumerate() {
            if let (Some(t), Some(_)) = (t, f.verts[i]) {
                m.arr[i] = t.latency[1];
                m.slew[i] = t.slew[1];
                // A register is timed at its active edges only; another sink at both.
                if t.active.iter().any(|&a| a) {
                    for e in 0..2 {
                        if !t.active[e] {
                            m.arr[i][e] = f64::NAN;
                        }
                    }
                }
            } else if matches!(f.tree.nodes()[i].kind, Kind::Buffer { .. }) {
                return Err(Diagnostic::new(
                    REFINE_NO_LATENCY,
                    format!(
                        "the timer gives no propagated latency at `{}`",
                        sc_ctree::netlist::obj_name(&snap.design, f.objs[i])
                    ),
                ));
            }
        }
        for v in f.tree.nodes() {
            if let Kind::Buffer { cell } = v.kind {
                fig.buffers += 1;
                fig.area_um2 += r.table.cells[usize::from(cell)].buf.area_um2;
            }
        }
        meas.push(m);
    }
    let pairs: Vec<(&RTree, &Meas)> = forests.iter().map(|f| &f.tree).zip(&meas).collect();
    let Figures {
        latency_max,
        latency_min,
        skew,
        slew_max,
        track_worst,
        track_p95,
    } = figures(&pairs);
    fig.latency_max_ps = latency_max;
    fig.skew_ps = skew;
    fig.slew_max_ps = slew_max;
    fig.track_worst_ps = track_worst;
    fig.track_p95_ps = track_p95;
    Ok((
        State {
            forests,
            meas,
            fig,
            latency_min_ps: latency_min,
        },
        predicted,
    ))
}

/// The moves of one pass over every tree.
enum Moves {
    Sets(Vec<(usize, Vec<Set>)>),
    Splits(Vec<(usize, Vec<Split>)>),
}

impl Moves {
    fn count(&self) -> u64 {
        match self {
            Moves::Sets(v) => v.iter().map(|x| x.1.len() as u64).sum(),
            Moves::Splits(v) => v.iter().map(|x| x.1.len() as u64).sum(),
        }
    }
}

/// The moves of pass `p` (the repeaters for `None`) over every tree, and for a sizing or
/// relocation pass the figures the model predicts for them.
fn propose(r: &Run, s: &State, p: Option<Pass>) -> Result<(Moves, Option<Figures>), Diagnostic> {
    // Every stage of a clock tree is on the unit RC of the clock nets, as the timer times the
    // nets driven from the clock network.
    let model = r
        .timer
        .stage_calc(sc_timing::Scenario(0), StageWire::Clock)?;
    let lut = sc_steiner::Lut::load()?;
    let mut sets = Vec::new();
    let mut splits = Vec::new();
    let mut predicted = Vec::new();
    for (k, f) in s.forests.iter().enumerate() {
        let cx = Cx {
            tree: &f.tree,
            cells: &r.table.cells,
            model: &model,
            meas: &s.meas[k],
            lim: r.lim,
        };
        match p {
            Some(p) => {
                let (v, pm) = sc_cts::refine::pass(&cx, p)?;
                predicted.push(pm);
                sets.push((k, v));
            }
            None => splits.push((
                k,
                sc_cts::refine::split(
                    &cx,
                    &SplitCx {
                        knobs: r.split,
                        lut,
                    },
                )?,
            )),
        }
    }
    if p.is_none() {
        return Ok((Moves::Splits(splits), None));
    }
    let pairs: Vec<(&RTree, &Meas)> = s.forests.iter().map(|f| &f.tree).zip(&predicted).collect();
    Ok((Moves::Sets(sets), Some(figures(&pairs))))
}

/// Commits the moves in one transaction, the cells of the moves on the sites at their points and
/// the cells around them moved to make room (`place_clock_cells`).
#[allow(clippy::too_many_lines, reason = "the edit in order")]
fn commit(ctx: &mut Ctx, r: &Run, s: &State, moves: &Moves) -> Result<(), Diagnostic> {
    let snap = ctx.db.snapshot();
    let d0 = &snap.design;
    let libs = d0.libs.clone().ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let top = d0.top.ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NOT_FLAT, "the design has no top module")
    })?;
    let cells = &r.table.cells;
    let mut resizes = Vec::new();
    let mut places: Vec<(InstId, Point)> = Vec::new();
    let mut plans: Vec<BufferPlan> = Vec::new();
    match moves {
        Moves::Sets(v) => {
            for (k, sets) in v {
                let f = &s.forests[*k];
                for m in sets {
                    let i = m.node as usize;
                    let (Some(inst), Kind::Buffer { cell }) = (f.insts[i], &f.tree.nodes()[i].kind)
                    else {
                        return Err(Diagnostic::new(
                            INTERNAL,
                            "a move of a node that is no buffer",
                        ));
                    };
                    if m.cell != *cell {
                        resizes.push(ResizePlan {
                            inst,
                            from: cells[usize::from(*cell)].buf.cell,
                            to: cells[usize::from(m.cell)].buf.cell,
                        });
                    }
                    if m.at != f.tree.nodes()[i].at {
                        places.push((inst, m.at));
                    }
                }
            }
        }
        Moves::Splits(v) => {
            for (k, splits) in v {
                let f = &s.forests[*k];
                for sp in splits {
                    let Some(net) = f.nets[sp.driver as usize] else {
                        continue;
                    };
                    let mut plan = BufferPlan {
                        net: Some(net),
                        ..BufferPlan::default()
                    };
                    for (j, b) in sp.bufs.iter().enumerate() {
                        let kj = u32::try_from(j).unwrap_or(u32::MAX);
                        plan.nets.push(top);
                        plan.buffers.push(NewBuffer {
                            module: top,
                            cell: cells[usize::from(b.cell)].buf.cell,
                            at: b.at,
                            input: b.parent.map_or(NetRef::Existing(net), NetRef::New),
                            output: NetRef::New(kj),
                        });
                        for &l in &b.loads {
                            // A port load stays on the driver's net.
                            if let Obj::Pin(pin) = f.objs[l as usize] {
                                plan.moves.push(PinMove {
                                    pin,
                                    to: NetRef::New(kj),
                                });
                            }
                        }
                    }
                    plans.push(plan);
                }
            }
            plans.sort_by_key(|p| p.net);
        }
    }
    if !r.marks.is_empty() {
        let mut g = sc_opt::Guard::new(d0, &r.marks);
        plans = g.plans(&plans, sc_opt::Fix::Buffer);
        resizes = g.resizes(&resizes);
        places.retain(|&(i, _)| g.inst_free(i, sc_opt::Fix::Move));
        r.blocked.borrow_mut().merge(g.finish());
    }
    let marks = &r.marks;
    let env = &mut ctx.env;
    let mut t = ctx.db.begin();
    let res: Result<(), Diagnostic> = (|| {
        let mut names = sc_opt::Names::scan(t.design(), &[top]);
        let applied = sc_opt::apply(
            &mut t,
            &libs,
            &mut names,
            &plans,
            &resizes,
            craft_db::InstOrigin::Netlist,
            marks,
        )?;
        for &(inst, at) in &applied.buffers {
            t.place(inst, at, Orient::N, PlaceStatus::Placed)?;
        }
        for &(inst, at) in &places {
            t.place(inst, at, Orient::N, PlaceStatus::Placed)?;
        }
        let lsnap = Snapshot {
            design: t.design().clone(),
            epoch: snap.epoch,
        };
        let (model, notes) = PlaceModel::build(&lsnap, &env.job)?;
        drop(notes);
        // The cells of this pass go on sites; the cells around them may move to make room.
        let touched: std::collections::BTreeSet<InstId> = applied
            .buffers
            .iter()
            .map(|b| b.0)
            .chain(places.iter().map(|p| p.0))
            .chain(resizes.iter().map(|r: &ResizePlan| r.inst))
            .collect();
        let only: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|s| matches!(s, ObjSrc::Inst(i) if touched.contains(i)))
            .collect();
        // The other cells of the clock trees stay where they are.
        let tree = sc_ctree::tree_cells(&lsnap.design);
        let keep: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|s| {
                matches!(s, ObjSrc::Inst(i) if !touched.contains(i) && tree.binary_search(i).is_ok())
            })
            .collect();
        let p = super::cmd::place_clock_cells(env, &model, &only, &keep, &vec![false; only.len()])?;
        for (oi, src) in model.objs.src.iter().enumerate() {
            if let ObjSrc::Inst(inst) = src
                && model.objs.movable[oi]
                && p.moved(&model, oi)
            {
                t.place(*inst, p.pos[oi], p.orient[oi], PlaceStatus::Placed)?;
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            let _ = t.commit("cts.refine");
            Ok(())
        }
        Err(e) => {
            drop(t);
            Err(e)
        }
    }
}

/// Clears the planned detours of every tree of the record; returns the wire taken out.
fn clear_detours(ctx: &mut Ctx) -> Result<i64, Diagnostic> {
    let snap = ctx.db.snapshot();
    let Some(rec) = ClockTreeRecord::of(&snap.design).filter(|x| x.is_live()) else {
        return Ok(0);
    };
    let mut removed = 0;
    let mut trees = Vec::with_capacity(rec.trees().len());
    for t in rec.trees() {
        let nodes: Vec<NodeData> = (0..t.len())
            .map(|i| {
                let mut n = t.node(i);
                removed += i64::from(n.detour);
                n.detour = 0;
                n
            })
            .collect();
        trees.push(Arc::new(Tree::new(t.meta().clone(), &nodes).map_err(
            |why| {
                Diagnostic::new(
                    INTERNAL,
                    format!("a tree without detours is not a record tree: {why}"),
                )
            },
        )?));
    }
    if removed == 0 {
        return Ok(0);
    }
    let r = ClockTreeRecord::live(trees, rec.user_arc())
        .map_err(|why| Diagnostic::new(INTERNAL, why))?;
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(r))?;
    let _ = t.commit("cts.refine");
    Ok(removed)
}

/// The sizing passes for area that follow each pass at most.
const RECOVER_PASSES: u32 = 3;
/// The most passes of sizing for area after the rounds, with a target of the tracking error: each
/// one that is refused halves the share of the slack.
const AREA_PASSES: u32 = 6;

/// Takes back the last `n` commits of the command.
fn undo(ctx: &mut Ctx, n: u32) -> Result<(), Diagnostic> {
    for _ in 0..n {
        ctx.db
            .undo()
            .map_err(|e| Diagnostic::new(INTERNAL, e.to_string()))?;
    }
    ctx.db.discard_redo();
    Ok(())
}

pub(super) struct RefineCmd;

impl Command<Ctx> for RefineCmd {
    type Params = RefineParams;
    type Output = RefineOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "cts.refine",
            "Refine the clock trees against the timer",
            CommandKind::Mutation,
            Stability::Experimental,
            &["cts", "timing", "wire", "route.estimate", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Brings the sinks of the clock trees of the record to their common latency (lowers the tracking error: per clock root and edge, a sink's latency less the median of the sinks), with the timer in propagated mode on the Steiner wire model as the truth (whatever `timing.clocks` and `timing.wire` say; note `CTS0016` gives the figures and the bound). It runs the checks of `cts.check` first for the cells and the slew limit.\n\n\
            Each round runs four passes, in this order: sizing for latency (per net, the cell of one buffer at a time that lowers the latest latency below the net most), relocation (each buffer at the best of `cts.refine.relocate_points` places on the way to the centroid of its loads), repeaters (the van Ginneken dynamic program of the optimiser on each net, kept where it lowers the latency below the net; `cts.refine.repeater_step_um` apart, 0 by default: off) and sizing for area (the smallest cells that keep each net within its share of the slack to the latest latency and leave no subtree earlier than the earliest sink latency, unless it was there: a smaller cell lightens its net, so the other loads of the net get earlier). The moves come from a model of each net on the timer's tables and wire model, added to the latencies and slews the timer measured, decided net by net from the root down; sizing for latency and relocation leave no subtree earlier than the latency the model predicts for the pass less the skew bound. A pass the model sees no gain in is not committed. Every pass is one transaction in which the cells it moved, grew or added take the sites at their points and the other cells they land on move, with the cells around them, while every clock cell stays (as `cts.build` places its buffers; `CTS0025` when that placement falls back to free sites), followed by up to three passes of sizing for area, each kept when the timer finds it lowers the skew or the tracking error, or keeps both and lowers the area, within the slew limit; one that does not is undone and tried again with half the slack. The pass of sizing for area alone is judged the same way: undone and tried again with half the slack, and kept with what the timer kept. The timer then decides on the group: it is kept when it lowers the skew over the sinks of all trees (a sink below a gate measured through the gate), or keeps it and lowers the tracking error (the worst, then the 95th percentile), with the slews within the limit. Refinement stops after `cts.refine.iterations` rounds, a round that keeps nothing or a round that takes less than `cts.refine.min_round_gain` of the worst error off (0: no lower at all), and returns the best state it reached (the passes after it are undone). From that state sizing for area goes on for up to six passes (`area` in the output, round 0): each is kept when it lowers the area while the tracking error stays below `cts.refine.track_target_pct` percent of the latest latency at the start (5 by default, 0: no such passes) or does not rise, and the skew within `cts.refine.max_skew_ps` or no higher; one that is refused is undone and tried again with half the slack. With `cts.refine.remove_detours` the planned detours of the record are cleared at the end when the skew is within the bound. The clock tree record follows every edit through its hook. The result is the same at any thread count.\n\n\
            The metrics are `cts.refine.latency_start_ps`, `cts.refine.skew_start_ps`, `cts.refine.skew_bound_ps`, `cts.refine.latency_max_ps`, `cts.refine.skew_ps`, `cts.refine.track_worst_start_ps`, `cts.refine.track_p95_start_ps`, `cts.refine.track_worst_ps`, `cts.refine.track_p95_ps`, `cts.refine.area_um2`, `cts.refine.buffers` and `cts.refine.passes_kept`.",
        )
        .with_examples(const { &[Example::script("Build and refine the clock tree of a placed netlist", concat!(cts_flow!("cts", "cts.build"), "cts.refine -label refine\n"))] })
        .with_see_also(&["cts.build", "cts.report", "timing.clock_latency"])
        .with_diagnostics(&[
            "APP1426",
            "CTS0001", "CTS0002", "CTS0003", "CTS0004", "CTS0005", "CTS0006", "CTS0007",
            "CTS0010", "CTS0014", "CTS0016", "CTS0017", "CTS0025", "CTR0201", "TIM0463", "OPT0090",
            "OPT0091", "PLC0605", "PLC0608",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["check", "refine"])
        .with_summary(&["cts.refine.track_worst_ps", "cts.refine.latency_max_ps"])
        .with_facts(
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Constraints,
                Fact::Legal,
                Fact::ClockTree,
            ],
            &[],
            &[Fact::Parasitics],
        )
    }

    #[allow(clippy::too_many_lines, reason = "the rounds in order")]
    fn run(&self, ctx: &mut Ctx, _: RefineParams) -> Result<RefineOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "cts.refine");
        let k = CtsKnobs::from_values(&ctx.env.knobs)?;
        let rk = CtsRefineKnobs::from_values(&ctx.env.knobs)?;
        let s = {
            let _p = ctx.env.live.phase("check");
            setup(ctx)?
        };
        if let Some(e) = s.first_error().cloned() {
            return Err(e);
        }
        for f in s.findings {
            // The repeaters stay: refinement works on them.
            if f.code() != REBUILT && f.code() != UNCLOCKED && f.severity() != Severity::Error {
                ctx.env.emit(f);
            }
        }
        let Some(cells) = s.cells else {
            return Err(Diagnostic::new(INTERNAL, "the checks passed without cells"));
        };
        let snap = ctx.db.snapshot();
        if !ClockTreeRecord::of(&snap.design).is_some_and(ClockTreeRecord::is_live) {
            return Err(Diagnostic::new(
                sc_ctree::codes::NO_TREE,
                "the design has no live clock tree record: run `cts.build` or `cts.adopt` first",
            ));
        }
        let _p = ctx.env.live.phase("refine");
        let mut tk = TimingKnobs::from_values(&ctx.env.knobs)?;
        sc_timing::knobs::wired(&tk.wire.clone()).clone_into(&mut tk.wire);
        "propagated".clone_into(&mut tk.clocks);
        let wk = WireKnobs::from_values(&ctx.env.knobs)?;
        let mut para = Estimator::new();
        let (timer, notes) = {
            let place = DesignPlacement::of(ctx.db.id(), &snap);
            Timer::from_db(&ctx.db, &place, &mut para, &tk, &wk, &ctx.env.job)?
        };
        drop(notes);
        let libs = snap.design.libs.clone().ok_or_else(|| {
            Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
        })?;
        let table = CellTable::new(&libs, &timer, &cells);
        let dbu = timer.dbu_per_um().unwrap_or(1000.0);
        #[allow(clippy::cast_possible_truncation, reason = "a step in DBU")]
        let step = (rk.repeater_step_um * dbu).round() as i64;
        let split = BuildKnobs {
            share: k.limit_share,
            gain: f64::INFINITY,
            max_fanout: f64::INFINITY,
            logical: false,
            steiner: sc_timing::wire::pd_knobs(&tk),
            full: true,
            critical_slack: 0.0,
            vg: true,
            dp_sinks: usize::MAX,
            step_dbu: step,
            segments: 0,
            punch: false,
            curve_terms: usize::MAX,
        };
        let timer_marks = timer.dont_touch();
        let mut r = Run {
            timer,
            para,
            table,
            lim: Limits {
                max_slew_ps: s.lim.max_slew_ps,
                share: k.limit_share,
            },
            split,
            marks: timer_marks,
            blocked: std::cell::RefCell::default(),
        };
        let mut st = measure(ctx, &mut r, None)?.0;
        let start = st.fig;
        let bound = if rk.max_skew_ps < 0.0 {
            start.skew_ps
        } else {
            rk.max_skew_ps
        };
        let slew = s.lim.max_slew_ps;
        let mut out = RefineOut {
            before: start,
            max_skew_ps: bound,
            max_slew_ps: slew,
            ..RefineOut::default()
        };
        let rounds = u32::try_from(rk.iterations).unwrap_or(0);
        let points = u32::try_from(rk.relocate_points).unwrap_or(0);
        // What is kept: the skew across the trees decides, then the tracking error, the slew limit bounds (`accept.rs`).
        let acc = Accept {
            slew_limit_ps: slew,
            target_ps: 0.0,
            skew_bound_ps: bound,
        };
        let over = |x: &Fig| (x.slew_max_ps - slew).max(0.0);
        // The commits kept so far, and the best state within the slew limit: (commits, figures).
        let mut kept: u32 = 0;
        let mut best = (0u32, st.clone());
        for round in 1..=rounds {
            let mut kept_any = false;
            let round_start = best.1.fig;
            let mut kinds: Vec<&str> = vec!["speed"];
            if points > 0 {
                kinds.push("relocate");
            }
            if r.split.step_dbu > 0 {
                kinds.push("repeaters");
            }
            kinds.push("recover");
            for name in kinds {
                ctx.env.job.check()?;
                let before = st.fig;
                let mut share = 1.0;
                let p = match name {
                    "speed" => Some(Pass::Speed {
                        floor: f64::NEG_INFINITY,
                    }),
                    "relocate" => Some(Pass::Relocate {
                        points,
                        floor: f64::NEG_INFINITY,
                    }),
                    "recover" => Some(Pass::Recover {
                        target: st.fig.latency_max_ps,
                        floor: st.latency_min_ps,
                        share,
                    }),
                    _ => None,
                };
                let (mut moves, mut pred) = propose(&r, &st, p)?;
                // The moves again with the floor of the latency the model predicts for them:
                // no subtree may end earlier than that less the bound.
                if let (Some(f), Some(Pass::Speed { .. } | Pass::Relocate { .. })) = (pred, p) {
                    let floor = f.latency_max - bound;
                    let p2 = match p {
                        Some(Pass::Relocate { points, .. }) => Pass::Relocate { points, floor },
                        _ => Pass::Speed { floor },
                    };
                    (moves, pred) = propose(&r, &st, Some(p2))?;
                }
                let n = moves.count();
                // A pass the model itself sees no gain in is not committed.
                let hopeless = pred.is_some_and(|f| {
                    if name == "recover" {
                        (f.slew_max - slew).max(0.0) > over(&st.fig)
                    } else {
                        f.latency_max >= st.fig.latency_max_ps
                    }
                });
                if n == 0 || hopeless {
                    continue;
                }
                let at_start = st.clone();
                commit(ctx, &r, &st, &moves)?;
                let mut commits = 1;
                let legal;
                (st, legal) = measure(ctx, &mut r, Some(&at_start))?;
                let first = out.passes.len();
                out.passes.push(PassOut {
                    round,
                    pass: name.to_owned(),
                    moves: n,
                    kept: false,
                    predicted: legal.or(pred).map(Predicted::of),
                    after: st.fig,
                });
                // Sizing for area alone is judged as each sizing for area after a pass: undone
                // and tried again below with half the slack when the timer does not keep it.
                let undone = name == "recover" && !acc.keeps_area(&before, &st.fig);
                if undone {
                    undo(ctx, 1)?;
                    st = at_start.clone();
                    commits = 0;
                    share /= 2.0;
                }
                // Sizing for area after the pass: the early subtrees move toward the latest
                // latency, which brings the sinks back to their common latency and gives back
                // area. Each is kept when it lowers the tracking error, or keeps it and lowers
                // the area, within the slew limit.
                for _ in 0..RECOVER_PASSES {
                    let p = Pass::Recover {
                        target: st.fig.latency_max_ps,
                        floor: st.latency_min_ps,
                        share,
                    };
                    let (moves, pred) = propose(&r, &st, Some(p))?;
                    let n = moves.count();
                    let hopeless =
                        pred.is_some_and(|f| (f.slew_max - slew).max(0.0) > over(&st.fig));
                    if n == 0 || hopeless {
                        break;
                    }
                    commit(ctx, &r, &st, &moves)?;
                    let (new, legal) = measure(ctx, &mut r, Some(&st))?;
                    let good = acc.keeps_area(&st.fig, &new.fig);
                    out.passes.push(PassOut {
                        round,
                        pass: "recover".to_owned(),
                        moves: n,
                        kept: good,
                        predicted: legal.or(pred).map(Predicted::of),
                        after: new.fig,
                    });
                    if good {
                        st = new;
                        commits += 1;
                    } else {
                        // Again with half the slack: the model is not the timer.
                        undo(ctx, 1)?;
                        share /= 2.0;
                    }
                }
                // A pass is kept when, with its sizing for area, it lowers the tracking error
                // within the slew limit; the state returned is the best one.
                // A pass of sizing for area alone is judged as one.
                let keep = if name == "recover" {
                    acc.keeps_area(&before, &st.fig)
                } else {
                    acc.keeps_pass(&before, &st.fig)
                };
                if keep {
                    out.passes[first].kept = !undone;
                    kept_any = true;
                    kept += commits;
                    if acc.better(&st.fig, &best.1.fig) {
                        best = (kept, st.clone());
                    }
                } else {
                    for p in &mut out.passes[first..] {
                        p.kept = false;
                    }
                    undo(ctx, commits)?;
                    st = at_start;
                }
            }
            // Stop when a round keeps nothing or no longer lowers the tracking error.
            if !kept_any
                || !super::accept::round_lowered(&round_start, &best.1.fig, rk.min_round_gain)
            {
                break;
            }
        }
        if best.0 < kept {
            undo(ctx, kept - best.0)?;
            st = best.1;
            out.restored = true;
        }
        // The rounds are over: with a target, more sizing for area while the error stays good
        // enough. It starts from the state the rounds return, so it only takes area off.
        if rk.track_target_pct > 0.0 {
            let acc = Accept {
                target_ps: rk.track_target_pct / 100.0 * start.latency_max_ps,
                ..acc
            };
            let mut share = 1.0;
            for _ in 0..AREA_PASSES {
                ctx.env.job.check()?;
                let p = Pass::Recover {
                    target: st.fig.latency_max_ps,
                    floor: st.latency_min_ps,
                    share,
                };
                let (moves, pred) = propose(&r, &st, Some(p))?;
                let n = moves.count();
                if n == 0 || pred.is_some_and(|f| (f.slew_max - slew).max(0.0) > over(&st.fig)) {
                    break;
                }
                commit(ctx, &r, &st, &moves)?;
                let (new, legal) = measure(ctx, &mut r, Some(&st))?;
                let good = acc.keeps_area(&st.fig, &new.fig);
                out.passes.push(PassOut {
                    round: 0,
                    pass: "area".to_owned(),
                    moves: n,
                    kept: good,
                    predicted: legal.or(pred).map(Predicted::of),
                    after: new.fig,
                });
                if good {
                    st = new;
                } else {
                    undo(ctx, 1)?;
                    share /= 2.0;
                }
            }
        }
        if rk.remove_detours && st.fig.skew_ps <= bound {
            out.detour_removed_dbu = clear_detours(ctx)?;
        }
        out.after = st.fig;
        let is: IncrStats = r.timer.incr_stats();
        out.timer_rebuilds = is.rebuilds;
        out.timer_rebuilds_clock_network = is.rebuilds_clock_network;
        out.timer_clock_passes = is.clock_passes;
        ctx.env.emit(Diagnostic::new(
            REFINED,
            format!(
                "refinement against the timer (propagated clocks, Steiner wires): tracking error worst {:.1} to {:.1} ps and 95th percentile {:.1} to {:.1} ps, latency {:.1} to {:.1} ps, skew {:.1} to {:.1} ps (bound {:.1} ps), worst slew {:.1} to {:.1} ps (limit {:.1} ps), {} to {} buffers, {:.1} to {:.1} um^2",
                start.track_worst_ps,
                out.after.track_worst_ps,
                start.track_p95_ps,
                out.after.track_p95_ps,
                start.latency_max_ps,
                out.after.latency_max_ps,
                start.skew_ps,
                out.after.skew_ps,
                bound,
                start.slew_max_ps,
                out.after.slew_max_ps,
                slew,
                start.buffers,
                out.after.buffers,
                start.area_um2,
                out.after.area_um2
            ),
        ));
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        {
            let ev = &mut ctx.env.events;
            ev.metric(
                None,
                "cts.refine.latency_start_ps",
                out.before.latency_max_ps,
            );
            ev.metric(None, "cts.refine.skew_start_ps", out.before.skew_ps);
            ev.metric(None, "cts.refine.skew_bound_ps", out.max_skew_ps);
            ev.metric(None, "cts.refine.latency_max_ps", out.after.latency_max_ps);
            ev.metric(None, "cts.refine.skew_ps", out.after.skew_ps);
            ev.metric(
                None,
                "cts.refine.track_worst_start_ps",
                out.before.track_worst_ps,
            );
            ev.metric(
                None,
                "cts.refine.track_p95_start_ps",
                out.before.track_p95_ps,
            );
            ev.metric(None, "cts.refine.track_worst_ps", out.after.track_worst_ps);
            ev.metric(None, "cts.refine.track_p95_ps", out.after.track_p95_ps);
            ev.metric(None, "cts.refine.area_um2", out.after.area_um2);
            ev.metric(None, "cts.refine.buffers", out.after.buffers as f64);
            ev.metric(
                None,
                "cts.refine.passes_kept",
                out.passes.iter().filter(|p| p.kept).count() as f64,
            );
        }
        let end = ctx.db.snapshot();
        for n in r
            .blocked
            .borrow()
            .diagnostics("cts.refine", &end.design, &end.design)
        {
            ctx.env.emit(n);
        }
        Ok(out)
    }
}
