//! Refinement of a built clock tree against measured latencies: the moves of `cts.refine`.
//!
//! The caller (`sc-app`) gives the tree as plain data ([`RTree`]: the root, buffers, fixed cells
//! such as clock gates, and sinks, with places), the clock cells ([`RCell`]), the latency and
//! slew the timer measured at the input pin of every node ([`Meas`]) and a stage model
//! (`sc_buffer::StageModel`, the timer's tables and wire model in `sc-app`). The passes propose
//! moves; the caller commits them, times the tree again and keeps or undoes the pass. The
//! timer is the truth, the model gives the change a move makes.
//!
//! **The net model.** A pass decides the children of each net of the tree (the loads of one
//! driver). For a choice of cell and place per buffer child, the stage of the driver and the
//! stage of each changed child are estimated with the stage model, and the latency below each
//! child is predicted as the measured latency plus the change the model gives: the change of
//! the driver delay, of the wire delay to the child, of the child's own delay (at its new input
//! slew) and of the wire delay to each of its loads; for the decision also the change of the
//! delay of each buffer load with its input slew, a slope per cell from the model
//! (`slew_factors`). Slews are the measured ones plus the change the model gives. Subtrees
//! further down are taken as measured. A child whose cell and place stay and whose input slew
//! moves by less than [`SLEW_STILL_PS`] keeps its stage.
//!
//! **Edges.** A stage is timed as the timer times it: per edge, a buffer at the slew of each
//! input edge (`StageModel::stage_detail_edges`), a port root as an ideal source at the slew
//! the timer measured there (`StageModel::ideal_stage_detail`, so the wire from the port to its
//! first buffers counts when they move), each sink at the thresholds and the capacitance of its
//! own pin (`StageSink::pin`). The latency and slew of both edges are predicted apart: the
//! change of an edge is added to the measured value of that edge. One delay or one slew for
//! both edges (the larger of the two) adds the slower edge's change to the faster one, and
//! lands the skew of a pass tens of picoseconds from the timer's.
//!
//! **Levels.** A pass decides the nets of one level at a time from the root down; the
//! prediction of a level (the latencies and slews it changes) is carried down before the next
//! level is decided, so every level of one pass decides against the same timer values and each
//! change is counted once, at the net that decides it.
//!
//! **The passes** follow the published tuning order, buffer sizing first, top down
//! \[@contango10; @lkm10\]:
//!
//! - [`Pass::Speed`]: per net, the single change of a child's cell that lowers the latest
//!   latency below the net most is taken, again until no change lowers it (coordinate descent
//!   on the maximum; ties to the smaller area, then to the lower child and cell index). No
//!   change may leave the earliest latency below a child under the floor, unless it was there.
//! - [`Pass::Recover`]: per net, the largest buffers first, each child takes the smallest
//!   cell that keeps every child of the net within its share of the slack to the target
//!   latency, and the slew and capacitance limits, and leaves no child's earliest latency
//!   under the floor unless it was there (a smaller cell lightens the net, so the other
//!   children get earlier). Downsizing the early subtrees moves them toward the target, so it
//!   gives back area and skew.
//! - [`Pass::Relocate`]: per net, each buffer child is tried at points on the way from its place
//!   to the place that puts its output pin at the centroid of its loads; the point that lowers
//!   the latest latency below the net most is taken, under the floor of `Speed` (our rule; the
//!   issue that asks for it names no published source).
//! - [`split`]: a net is buffered by the van Ginneken dynamic program \[@vanginneken90;
//!   @lillis96\] of `sc-buffer` with the required time of each load the negative of the latency
//!   below it, so its objective, the largest required time at the driver, is the smallest
//!   latency below the net; the buffers are kept when the program with the clock cells beats
//!   the program without buffers on the same net. Slew limits of the stages are those of
//!   `sc-buffer` \[@tellez97\].
//!
//! The nets of a level are decided in parallel (`craft_kernel::try_map` in node order); the moves
//! come out in node order, so the result is the same at any thread count. The serial part is
//! carrying a level's prediction down, one pass over the nodes per level. The work of a net is
//! its children times the cells (sizing) or the candidate points (relocation) times the stages
//! of the net; memory per task is the stages of one net, plus a copy of the tree and its
//! measurements per pass.

#![allow(
    clippy::float_cmp,
    reason = "ties of predicted latencies break by index on exact equality"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::LibCellId;
use sc_buffer::vg::{Extra, Node as VgNode, Shape, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, SinkWire, Src, StageModel, StageSink, Term};
use sc_steiner::Lut;

use crate::codes::INTERNAL;

/// No node.
pub const NONE: u32 = u32::MAX;

/// A child whose input slew moves by less than this many ps keeps the stage it had (its delay
/// is not estimated again).
pub const SLEW_STILL_PS: f64 = 0.5;

/// A move must lower the predicted latency by more than this many ps to be taken: below it the
/// stage model is not finer than its rounding.
pub const GAIN_PS: f64 = 0.01;

/// What a node of the tree is.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// The root, its output pin at the node's place: the driver cell and its output pin, or
    /// none for a port.
    Root(Option<(LibCellId, u16)>),
    /// A buffer of cell `cell` (an index into the cells), its origin at the node's place.
    Buffer {
        /// The cell.
        cell: u16,
    },
    /// A cell the refinement does not change (a clock gate, an inverter): its input pin at
    /// the node's place.
    Fixed {
        /// The library cell.
        cell: LibCellId,
        /// Its output pin.
        out_pin: u16,
        /// The place of its output pin.
        out: Point,
        /// The capacitance of its input pin in fF.
        in_cap_ff: f64,
        /// Its input pin.
        in_pin: u16,
    },
    /// A sink, its pin at the node's place.
    Leaf {
        /// The capacitance of the pin in fF.
        cap_ff: f64,
        /// The library cell and pin, for a cell pin: the stage reads the thresholds and the
        /// capacitance of each edge there, as the timer does.
        pin: Option<(LibCellId, u16)>,
    },
}

/// A node of the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct RNode {
    /// The parent, [`NONE`] for the root.
    pub parent: u32,
    /// What it is.
    pub kind: Kind,
    /// Its place (see [`Kind`]).
    pub at: Point,
    /// Its orientation: where the pins of a buffer are from its place.
    pub orient: Orient,
}

/// The orientations, in the order of [`RCell::offs`].
pub const ORIENTS: [Orient; 8] = [
    Orient::N,
    Orient::S,
    Orient::E,
    Orient::W,
    Orient::FN,
    Orient::FS,
    Orient::FE,
    Orient::FW,
];

/// The index of orientation `o` in [`RCell::offs`].
#[must_use]
pub fn orient_index(o: Orient) -> usize {
    match o {
        Orient::N => 0,
        Orient::S => 1,
        Orient::E => 2,
        Orient::W => 3,
        Orient::FN => 4,
        Orient::FS => 5,
        Orient::FE => 6,
        Orient::FW => 7,
    }
}

/// A clock cell as the refinement sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct RCell {
    /// The cell, its limits and pin offsets.
    pub buf: BufferCell,
    /// The index of its output pin among the pins of the cell.
    pub out_pin: u16,
    /// The index of its input pin.
    pub in_pin: u16,
    /// The offsets of its input and output pin from its place in each orientation (indexed by
    /// [`orient_index`]); empty to take those of the cell in `buf` (orientation N) for all.
    pub offs: Vec<[Point; 2]>,
    /// Whether the refinement may give this cell to a buffer (a cell of `cts.cells`); a buffer
    /// of another cell keeps it.
    pub usable: bool,
}

impl RCell {
    /// The place of the input pin of the cell placed at `at` in orientation `o`.
    #[must_use]
    pub fn in_at(&self, at: Point, o: Orient) -> Point {
        match self.offs.get(orient_index(o)) {
            Some(p) => shift(at, p[0]),
            None => self.buf.in_at(at),
        }
    }

    /// The place of the output pin of the cell placed at `at` in orientation `o`.
    #[must_use]
    pub fn out_at(&self, at: Point, o: Orient) -> Point {
        match self.offs.get(orient_index(o)) {
            Some(p) => shift(at, p[1]),
            None => self.buf.out_at(at),
        }
    }

    /// The offset of the output pin in orientation `o`.
    fn out_off(&self, o: Orient) -> Point {
        self.offs
            .get(orient_index(o))
            .map_or(self.buf.out_off, |p| p[1])
    }
}

fn shift(at: Point, off: Point) -> Point {
    Point {
        x: at.x.saturating_add(off.x),
        y: at.y.saturating_add(off.y),
    }
}

/// The tree: the root first, parents before children.
#[derive(Clone, Debug)]
pub struct RTree {
    nodes: Vec<RNode>,
    kids: Vec<Vec<u32>>,
    depth: Vec<u32>,
}

impl RTree {
    /// The tree of `nodes`.
    ///
    /// # Errors
    /// A message when node 0 is not the only root or a parent does not come before its child.
    pub fn new(nodes: Vec<RNode>) -> Result<RTree, String> {
        let n = nodes.len();
        let mut kids = vec![Vec::new(); n];
        let mut depth = vec![0; n];
        for (i, v) in nodes.iter().enumerate() {
            if i == 0 {
                if v.parent != NONE || !matches!(v.kind, Kind::Root(_)) {
                    return Err("node 0 is not the root".to_owned());
                }
                continue;
            }
            let p = v.parent as usize;
            if p >= i {
                return Err(format!("node {i} comes before its parent"));
            }
            if matches!(nodes[p].kind, Kind::Leaf { .. }) {
                return Err(format!("node {i} hangs from a sink"));
            }
            kids[p].push(u32::try_from(i).map_err(|_| "too many nodes".to_owned())?);
            depth[i] = depth[p] + 1;
        }
        Ok(RTree { nodes, kids, depth })
    }

    /// The nodes.
    #[must_use]
    pub fn nodes(&self) -> &[RNode] {
        &self.nodes
    }

    /// The children of node `i`.
    #[must_use]
    pub fn kids(&self, i: u32) -> &[u32] {
        &self.kids[i as usize]
    }

    /// The number of drivers (root, buffers, fixed cells) on the longest path to a sink.
    #[must_use]
    pub fn levels(&self) -> u32 {
        self.depth.iter().copied().max().unwrap_or(0)
    }

    /// The nets: every node with children, in node order.
    fn nets(&self) -> Vec<u32> {
        (0..self.nodes.len())
            .filter(|&i| !self.kids[i].is_empty())
            .filter_map(|i| u32::try_from(i).ok())
            .collect()
    }
}

/// What the timer measured at the input pin of every node (the output pin of the root), late
/// values per edge at the pin `[rise, fall]`, in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct Meas {
    /// The latency.
    pub arr: Vec<[f64; 2]>,
    /// The slew.
    pub slew: Vec<[f64; 2]>,
}

/// The figures of a tree as the timer measured them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    /// The largest sink latency over both edges in ps.
    pub latency_max: f64,
    /// The smallest sink latency over both edges in ps.
    pub latency_min: f64,
    /// The largest global skew of the two edges in ps.
    pub skew: f64,
    /// The largest slew at any node in ps.
    pub slew_max: f64,
    /// The tracking error: per tree and edge, each sink's latency less the median latency of
    /// the tree's sinks at that edge; the largest and the 95th percentile of its magnitude over
    /// all sinks and edges, in ps. The schedule of every sink is the common latency of its
    /// tree, so the error is how far a sink is from it.
    pub track_worst: f64,
    /// The 95th percentile of the tracking error, in ps.
    pub track_p95: f64,
}

/// The figures of the trees of `trees` with their measurements: latency and skew over the
/// sinks of all of them (one clock's sinks may hang from several roots), slew over every node,
/// the tracking error per tree (the trees of `cts.refine` are one per clock root, the trees
/// below its gates hung under them).
#[must_use]
pub fn figures(trees: &[(&RTree, &Meas)]) -> Figures {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    let mut slew: f64 = 0.0;
    for (t, m) in trees {
        for (i, v) in t.nodes.iter().enumerate() {
            for e in 0..2 {
                if m.slew[i][e].is_finite() {
                    slew = slew.max(m.slew[i][e]);
                }
                if matches!(v.kind, Kind::Leaf { .. }) && m.arr[i][e].is_finite() {
                    lo[e] = lo[e].min(m.arr[i][e]);
                    hi[e] = hi[e].max(m.arr[i][e]);
                }
            }
        }
    }
    let spread = (0..2)
        .filter(|&e| hi[e] >= lo[e])
        .map(|e| hi[e] - lo[e])
        .fold(0.0, f64::max);
    let mut err: Vec<f64> = Vec::new();
    for (t, m) in trees {
        for e in 0..2 {
            let mut v: Vec<f64> = t
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, n)| matches!(n.kind, Kind::Leaf { .. }) && m.arr[*i][e].is_finite())
                .map(|(i, _)| m.arr[i][e])
                .collect();
            if v.is_empty() {
                continue;
            }
            v.sort_by(f64::total_cmp);
            let med = v[v.len() / 2];
            err.extend(v.iter().map(|x| (x - med).abs()));
        }
    }
    err.sort_by(f64::total_cmp);
    let (track_worst, track_p95) = match err.last() {
        Some(&w) => (w, err[err.len() * 95 / 100]),
        None => (0.0, 0.0),
    };
    Figures {
        latency_max: hi[0].max(hi[1]).max(0.0),
        latency_min: lo[0].min(lo[1]),
        skew: spread,
        slew_max: slew,
        track_worst,
        track_p95,
    }
}

/// The limits the moves keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// The slew limit at every pin in ps.
    pub max_slew_ps: f64,
    /// The share of the slew and capacitance limits a stage may use.
    pub share: f64,
}

/// A sizing or relocation pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pass {
    /// Lower the latest latency below each net by the cells of its buffers, keeping every
    /// subtree's earliest latency at or above `floor` (ps) or where it was.
    Speed {
        /// The earliest latency a move may leave below a child.
        floor: f64,
    },
    /// Give back area: the smallest cells within `share` of the slack to `target` (ps),
    /// keeping every subtree's earliest latency at or above `floor` (ps) or where it was.
    Recover {
        /// The latency every sink may reach.
        target: f64,
        /// The earliest latency a move may leave below a child, as for `Speed`.
        floor: f64,
        /// The share of its slack a child may use.
        share: f64,
    },
    /// Lower the latest latency below each net by the places of its buffers, trying `points`
    /// places on the way to the centroid of each buffer's loads.
    Relocate {
        /// The candidate places per buffer.
        points: u32,
        /// The earliest latency a move may leave below a child, as for `Speed`.
        floor: f64,
    },
}

/// A buffer that gets another cell or place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Set {
    /// The node.
    pub node: u32,
    /// The cell (an index into the cells).
    pub cell: u16,
    /// The origin.
    pub at: Point,
}

/// A buffer the split of a net puts in.
#[derive(Clone, Debug, PartialEq)]
pub struct NewBuf {
    /// The cell (an index into the cells).
    pub cell: u16,
    /// The origin.
    pub at: Point,
    /// The new buffer it hangs from, an index into the buffers of the split; `None` for the
    /// driver of the net.
    pub parent: Option<u32>,
    /// The nodes of the tree it drives, ascending.
    pub loads: Vec<u32>,
}

/// The repeaters put on the net of one driver.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    /// The driver of the net.
    pub driver: u32,
    /// The new buffers, parents first.
    pub bufs: Vec<NewBuf>,
    /// The predicted gain of the latest latency below the net, in ps.
    pub gain_ps: f64,
}

/// The choice for one child of a net: a buffer's cell and origin.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Choice {
    cell: u16,
    at: Point,
}

/// One stage as the model gives it.
#[derive(Clone, Debug, Default)]
struct Stage {
    /// Per output edge, the delay of the driver.
    delay: [f64; 2],
    load: f64,
    worst_slew: f64,
    /// Per sink, per edge, the wire delay and the slew at the sink.
    sinks: Vec<[SinkWire; 2]>,
}

/// A value of an edge no arc times is NaN in the stage detail; a change of it is none.
fn nz(x: f64) -> f64 {
    if x.is_nan() { 0.0 } else { x }
}

fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

/// What one pass reads.
pub struct Cx<'a> {
    /// The tree.
    pub tree: &'a RTree,
    /// The cells.
    pub cells: &'a [RCell],
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The measured values.
    pub meas: &'a Meas,
    /// The limits.
    pub lim: Limits,
}

fn finite_or_zero(x: f64) -> f64 {
    if x.is_finite() { x } else { 0.0 }
}

fn max2(x: [f64; 2]) -> f64 {
    x[0].max(x[1])
}

/// The predicted latencies below the children of one net for one choice.
struct NetEval {
    /// Per child, the latest latency below it per edge.
    sub: Vec<[f64; 2]>,
    /// Per child, the earliest latency below it, the smaller edge.
    lo: Vec<f64>,
    /// Whether every changed stage keeps the slew and capacitance limits.
    ok: bool,
    /// Per child, the change of its latency and its new input slew, per edge.
    kid: Vec<([f64; 2], [f64; 2])>,
    /// Per child whose stage was estimated again, the change of the latency and the new
    /// input slew of each of its loads, per edge; empty for the others (their loads move with
    /// them).
    grand: Vec<Vec<([f64; 2], [f64; 2])>>,
}

impl NetEval {
    fn worst(&self) -> f64 {
        self.sub
            .iter()
            .map(|s| max2(*s))
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// Whether no child's earliest latency goes below `floor` unless it was there in `was`.
    fn keeps(&self, was: &NetEval, floor: f64) -> bool {
        self.lo
            .iter()
            .zip(&was.lo)
            .all(|(&l, &w)| !(l < floor && l < w))
    }
}

/// The measured latest (`late`) or earliest latency below every node, per edge; a sink
/// without a value at an edge leaves it out.
fn subtree(t: &RTree, m: &Meas, late: bool) -> Vec<[f64; 2]> {
    let n = t.nodes.len();
    let none = if late {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    let pick = |a: f64, b: f64| if late { a.max(b) } else { a.min(b) };
    let mut sub = vec![[none; 2]; n];
    for i in (0..n).rev() {
        if matches!(t.nodes[i].kind, Kind::Leaf { .. }) {
            let a = m.arr[i];
            sub[i] = [pick(sub[i][0], a[0]), pick(sub[i][1], a[1])];
        }
        let p = t.nodes[i].parent;
        if p != NONE {
            let s = sub[i];
            let q = &mut sub[p as usize];
            q[0] = pick(q[0], s[0]);
            q[1] = pick(q[1], s[1]);
        }
    }
    sub
}

fn subtree_max(t: &RTree, m: &Meas) -> Vec<[f64; 2]> {
    subtree(t, m, true)
}

impl Cx<'_> {
    /// The place and capacitance of the input pin of node `i` under `ch`.
    fn sink(&self, i: u32, ch: Option<Choice>) -> StageSink {
        let v = &self.tree.nodes[i as usize];
        match (&v.kind, ch) {
            (Kind::Buffer { .. }, Some(c)) => {
                let r = &self.cells[usize::from(c.cell)];
                StageSink {
                    at: r.in_at(c.at, v.orient),
                    cap_ff: r.buf.in_cap_ff,
                    pin: Some((r.buf.cell, r.in_pin)),
                }
            }
            (Kind::Buffer { cell }, None) => {
                let r = &self.cells[usize::from(*cell)];
                StageSink {
                    at: r.in_at(v.at, v.orient),
                    cap_ff: r.buf.in_cap_ff,
                    pin: Some((r.buf.cell, r.in_pin)),
                }
            }
            (
                Kind::Fixed {
                    cell,
                    in_cap_ff,
                    in_pin,
                    ..
                },
                _,
            ) => StageSink {
                at: v.at,
                cap_ff: *in_cap_ff,
                pin: Some((*cell, *in_pin)),
            },
            (Kind::Leaf { cap_ff, pin }, _) => StageSink {
                at: v.at,
                cap_ff: *cap_ff,
                pin: *pin,
            },
            (Kind::Root(_), _) => StageSink {
                at: v.at,
                cap_ff: 0.0,
                pin: None,
            },
        }
    }

    /// The current choice of node `i`, when it is a buffer.
    fn current(&self, i: u32) -> Option<Choice> {
        let v = &self.tree.nodes[i as usize];
        match v.kind {
            Kind::Buffer { cell } => Some(Choice { cell, at: v.at }),
            _ => None,
        }
    }

    /// The stage of driver `d` (with choice `own` when it is a buffer) over its children, each
    /// at `kid(j)`, at the input slew of each edge `in_slew`. The stage is timed per edge as the
    /// timer times it: a buffer reads the slew of each input edge, a port root is an ideal
    /// source. `None` for a root the model has no ideal source for.
    fn stage(
        &self,
        d: u32,
        own: Option<Choice>,
        kid: &dyn Fn(usize) -> Option<Choice>,
        in_slew: [f64; 2],
    ) -> Result<Option<Stage>, Diagnostic> {
        let v = &self.tree.nodes[d as usize];
        let sinks: Vec<StageSink> = self
            .tree
            .kids(d)
            .iter()
            .enumerate()
            .map(|(j, &c)| self.sink(c, kid(j)))
            .collect();
        let mut st = Stage::default();
        let drv = |cell: LibCellId, pin: u16, at: Point| {
            self.model
                .driver_stage_detail(cell, pin, sc_buffer::NO_DRIVER, at, &sinks)
        };
        let detail = match &v.kind {
            Kind::Leaf { .. } => return Ok(None),
            Kind::Root(None) => match self.model.ideal_stage_detail(v.at, &sinks, in_slew)? {
                Some(d) => d,
                None => return Ok(None),
            },
            Kind::Root(Some((cell, pin))) => drv(*cell, *pin, v.at)?,
            Kind::Fixed {
                cell,
                out_pin,
                out,
                in_pin,
                ..
            } => self
                .model
                .arc_stage_detail_edges(*cell, *in_pin, *out_pin, *out, &sinks, in_slew)?,
            Kind::Buffer { cell } => {
                let c = own.unwrap_or(Choice {
                    cell: *cell,
                    at: v.at,
                });
                let r = &self.cells[usize::from(c.cell)];
                self.model.stage_detail_edges(
                    r.buf.cell,
                    r.out_at(c.at, v.orient),
                    &sinks,
                    in_slew,
                )?
            }
        };
        let est = detail.est();
        st.sinks = detail.sink[0]
            .iter()
            .zip(&detail.sink[1])
            .map(|(r, f)| {
                [r, f].map(|w| SinkWire {
                    delay_ps: nz(w.delay_ps),
                    slew_ps: nz(w.slew_ps),
                })
            })
            .collect();
        if st.sinks.len() != sinks.len() {
            return Err(Diagnostic::new(
                INTERNAL,
                "the stage model gave another number of sinks than the stage has",
            ));
        }
        st.delay = [nz(detail.delay_ps[0]), nz(detail.delay_ps[1])];
        st.load = est.load_ff;
        st.worst_slew = est.worst_slew_ps;
        Ok(Some(st))
    }

    /// Whether a stage of buffer cell `cell` keeps the limits.
    fn fits(&self, cell: Option<u16>, st: &Stage) -> bool {
        let s = self.lim.share;
        let cap = cell.map_or(f64::INFINITY, |c| {
            self.cells[usize::from(c)].buf.out_max_cap
        });
        st.load <= s * cap + 1e-9 && st.worst_slew <= s * self.lim.max_slew_ps + 1e-9
    }
}

/// The base of one net: its stage and the stages of its buffer children as they are.
struct NetBase {
    d: Option<Stage>,
    kids: Vec<Option<Stage>>,
}

/// The evaluation of the nets of one pass.
struct NetCx<'a, 'b> {
    cx: &'b Cx<'a>,
    sub: &'b [[f64; 2]],
    /// The earliest latency below every node.
    low: &'b [[f64; 2]],
    /// The slews the timer measured; `cx.meas` holds the slews the levels above predict.
    base_slew: &'b [[f64; 2]],
    /// Per cell, the change of its delay per ps of input slew ([`slew_factors`]).
    slew_k: &'b [f64],
}

impl NetCx<'_, '_> {
    fn in_slew(&self, i: u32) -> [f64; 2] {
        self.cx.meas.slew[i as usize].map(finite_or_zero)
    }

    fn base_in_slew(&self, i: u32) -> [f64; 2] {
        self.base_slew[i as usize].map(finite_or_zero)
    }

    /// The stage of `d` as it is (its cell after the levels above, at the input slew they
    /// predict) and of each buffer child as the timer measured it (its cell and slew before
    /// the pass): the changes of a child are counted at this net, those of `d` at the net
    /// above.
    fn base(&self, d: u32) -> Result<NetBase, Diagnostic> {
        let cx = self.cx;
        let ds = cx.stage(d, None, &|_| None, self.in_slew(d))?;
        let mut kids = Vec::new();
        for &c in cx.tree.kids(d) {
            kids.push(match cx.tree.nodes[c as usize].kind {
                Kind::Buffer { .. } | Kind::Fixed { .. } => {
                    cx.stage(c, None, &|_| None, self.base_in_slew(c))?
                }
                _ => None,
            });
        }
        Ok(NetBase { d: ds, kids })
    }

    /// The predicted latencies below the children of net `d` for the choices `ch` (one per
    /// child; `None` for a child that is no buffer).
    fn eval(&self, d: u32, base: &NetBase, ch: &[Option<Choice>]) -> Result<NetEval, Diagnostic> {
        let cx = self.cx;
        let kids = cx.tree.kids(d);
        let nd = cx.stage(d, None, &|j| ch[j], self.in_slew(d))?;
        let own_cell = match cx.tree.nodes[d as usize].kind {
            Kind::Buffer { cell } => Some(cell),
            _ => None,
        };
        let mut ok = nd.as_ref().is_none_or(|s| cx.fits(own_cell, s));
        let dd = match (&nd, &base.d) {
            (Some(n), Some(b)) => sub2(n.delay, b.delay),
            _ => [0.0; 2],
        };
        let mut sub = Vec::with_capacity(kids.len());
        let mut lo = Vec::with_capacity(kids.len());
        let mut kid = Vec::with_capacity(kids.len());
        let mut grand = Vec::with_capacity(kids.len());
        for (j, &c) in kids.iter().enumerate() {
            // Slews are the measured or predicted ones plus the change the model gives, per
            // edge.
            let (dw, new_slew) = match (&nd, &base.d) {
                (Some(n), Some(b)) => {
                    let cur = self.in_slew(c);
                    let mut dw = [0.0; 2];
                    let mut ns = cur;
                    for e in 0..2 {
                        dw[e] = n.sinks[j][e].delay_ps - b.sinks[j][e].delay_ps;
                        ns[e] = cur[e] + n.sinks[j][e].slew_ps - b.sinks[j][e].slew_ps;
                    }
                    (dw, ns)
                }
                _ => ([0.0; 2], self.in_slew(c)),
            };
            let old_slew = self.base_in_slew(c);
            let common = [dd[0] + dw[0], dd[1] + dw[1]];
            kid.push((common, new_slew));
            let mut gs = Vec::new();
            let ci = c as usize;
            let changed = ch[j] != cx.current(c);
            let moved = (0..2).any(|e| (new_slew[e] - old_slew[e]).abs() >= SLEW_STILL_PS);
            let s = match (&cx.tree.nodes[ci].kind, &base.kids[j]) {
                (Kind::Buffer { .. } | Kind::Fixed { .. }, Some(bk)) if changed || moved => {
                    let Some(nk) = cx.stage(c, ch[j], &|_| None, new_slew)? else {
                        return Err(Diagnostic::new(INTERNAL, "a buffer has no stage"));
                    };
                    ok &= cx.fits(ch[j].map(|x| x.cell), &nk);
                    let dc = sub2(nk.delay, bk.delay);
                    let mut m = [f64::NEG_INFINITY; 2];
                    let mut l = f64::INFINITY;
                    for (k, &g) in cx.tree.kids(c).iter().enumerate() {
                        let mut dg = [0.0; 2];
                        let mut sg_new = self.base_in_slew(g);
                        for e in 0..2 {
                            dg[e] = common[e] + dc[e] + nk.sinks[k][e].delay_ps
                                - bk.sinks[k][e].delay_ps;
                            sg_new[e] += nk.sinks[k][e].slew_ps - bk.sinks[k][e].slew_ps;
                        }
                        gs.push((dg, sg_new));
                        // The delay of a buffer load at its new input slew: counted at the
                        // level below, and here for the decision.
                        let mut ds = [0.0; 2];
                        if let Kind::Buffer { cell } = cx.tree.nodes[g as usize].kind {
                            let was = self.base_in_slew(g);
                            for e in 0..2 {
                                ds[e] = self.slew_k[usize::from(cell)] * (sg_new[e] - was[e]);
                            }
                        }
                        let sgm = self.sub[g as usize];
                        let lg = self.low[g as usize];
                        for e in 0..2 {
                            m[e] = m[e].max(sgm[e] + dg[e] + ds[e]);
                            l = l.min(lg[e] + dg[e] + ds[e]);
                        }
                    }
                    (m, l)
                }
                _ => {
                    let sc = self.sub[ci];
                    let lc = self.low[ci];
                    (
                        [sc[0] + common[0], sc[1] + common[1]],
                        (lc[0] + common[0]).min(lc[1] + common[1]),
                    )
                }
            };
            let (s, l) = s;
            sub.push(s);
            lo.push(l);
            grand.push(gs);
        }
        Ok(NetEval {
            sub,
            lo,
            ok,
            kid,
            grand,
        })
    }

    /// The moves of pass `p` on net `d`, and the prediction for them (`None` without moves).
    fn net(&self, d: u32, p: Pass) -> Result<(Vec<Set>, Option<NetEval>), Diagnostic> {
        let cx = self.cx;
        let kids = cx.tree.kids(d);
        let buf_kids: Vec<usize> = (0..kids.len())
            .filter(|&j| cx.current(kids[j]).is_some())
            .collect();
        if buf_kids.is_empty() {
            return Ok((Vec::new(), None));
        }
        let base = self.base(d)?;
        let start: Vec<Option<Choice>> = kids.iter().map(|&c| cx.current(c)).collect();
        let mut ch = start.clone();
        let mut cur = self.eval(d, &base, &ch)?;
        match p {
            Pass::Speed { floor } => {
                self.speed(d, &base, &buf_kids, &mut ch, &mut cur, floor)?;
            }
            Pass::Recover {
                target,
                floor,
                share,
            } => {
                self.recover(d, &base, &buf_kids, &mut ch, &cur, target, floor, share)?;
            }
            Pass::Relocate { points, floor } => {
                self.relocate(d, &base, &buf_kids, &mut ch, &mut cur, points, floor)?;
            }
        }
        let sets: Vec<Set> = buf_kids
            .iter()
            .filter(|&&j| ch[j] != start[j])
            .filter_map(|&j| {
                ch[j].map(|c| Set {
                    node: kids[j],
                    cell: c.cell,
                    at: c.at,
                })
            })
            .collect();
        // The prediction goes down even without a move: the slews from the levels above
        // change the delays of this net.
        let e = match p {
            Pass::Recover { .. } => self.eval(d, &base, &ch)?,
            _ => cur,
        };
        Ok((sets, Some(e)))
    }

    fn area(&self, ch: &[Option<Choice>]) -> f64 {
        ch.iter()
            .flatten()
            .map(|c| self.cx.cells[usize::from(c.cell)].buf.area_um2)
            .sum()
    }

    /// Coordinate descent on the latest latency below the net: the best single change of a
    /// cell per round, until none lowers it.
    fn speed(
        &self,
        d: u32,
        base: &NetBase,
        buf_kids: &[usize],
        ch: &mut [Option<Choice>],
        cur: &mut NetEval,
        floor: f64,
    ) -> Result<(), Diagnostic> {
        let cells = self.cx.cells;
        let rounds = buf_kids.len() * cells.len();
        for _ in 0..rounds {
            let mut best: Option<(f64, f64, usize, u16, NetEval)> = None;
            let w0 = cur.worst();
            for &j in buf_kids {
                let Some(c0) = ch[j] else { continue };
                if !cells[usize::from(c0.cell)].usable {
                    continue;
                }
                for (k, cell) in cells.iter().enumerate() {
                    let Ok(k16) = u16::try_from(k) else { continue };
                    if k16 == c0.cell || !cell.usable {
                        continue;
                    }
                    let mut t = ch.to_vec();
                    t[j] = Some(Choice { cell: k16, ..c0 });
                    let e = self.eval(d, base, &t)?;
                    if (!e.ok && cur.ok) || !e.keeps(cur, floor) {
                        continue;
                    }
                    let (w, a) = (e.worst(), self.area(&t));
                    if w >= w0 - GAIN_PS {
                        continue;
                    }
                    let better = best
                        .as_ref()
                        .is_none_or(|b| w < b.0 || (w == b.0 && a < b.1));
                    if better {
                        best = Some((w, a, j, k16, e));
                    }
                }
            }
            let Some((_, _, j, k, e)) = best else { break };
            if let Some(c) = ch[j].as_mut() {
                c.cell = k;
            }
            *cur = e;
        }
        Ok(())
    }

    /// The smallest cells within the share of the slack, largest buffers first, that leave no
    /// child earlier than `floor` unless it was there: a smaller cell lightens the net, so the
    /// other children get earlier, and the skew is the latest against the earliest.
    #[allow(clippy::too_many_arguments, reason = "the state of one net")]
    fn recover(
        &self,
        d: u32,
        base: &NetBase,
        buf_kids: &[usize],
        ch: &mut [Option<Choice>],
        cur: &NetEval,
        target: f64,
        floor: f64,
        share: f64,
    ) -> Result<(), Diagnostic> {
        let cells = self.cx.cells;
        let lim: Vec<f64> = cur
            .sub
            .iter()
            .map(|s| {
                let w = max2(*s);
                w.max(w + share * (target - w))
            })
            .collect();
        let mut order: Vec<usize> = buf_kids.to_vec();
        let area_of =
            |c: Option<Choice>| c.map_or(0.0, |c| cells[usize::from(c.cell)].buf.area_um2);
        order.sort_by(|&a, &b| area_of(ch[b]).total_cmp(&area_of(ch[a])).then(a.cmp(&b)));
        let mut by_area: Vec<usize> = (0..cells.len()).filter(|&k| cells[k].usable).collect();
        by_area.sort_by(|&a, &b| {
            cells[a]
                .buf
                .area_um2
                .total_cmp(&cells[b].buf.area_um2)
                .then(a.cmp(&b))
        });
        for j in order {
            let Some(c0) = ch[j] else { continue };
            if !cells[usize::from(c0.cell)].usable {
                continue;
            }
            let a0 = cells[usize::from(c0.cell)].buf.area_um2;
            for &k in &by_area {
                if cells[k].buf.area_um2 >= a0 {
                    break;
                }
                let Ok(k16) = u16::try_from(k) else { continue };
                let mut t = ch.to_vec();
                t[j] = Some(Choice { cell: k16, ..c0 });
                let e = self.eval(d, base, &t)?;
                if e.ok
                    && e.sub.iter().zip(&lim).all(|(s, l)| max2(*s) <= *l + 1e-9)
                    && e.keeps(cur, floor)
                {
                    ch[j] = t[j];
                    break;
                }
            }
        }
        Ok(())
    }

    /// Each buffer child at the best of `points` places toward the centroid of its loads.
    #[allow(clippy::too_many_arguments, reason = "the state of one net")]
    fn relocate(
        &self,
        d: u32,
        base: &NetBase,
        buf_kids: &[usize],
        ch: &mut [Option<Choice>],
        cur: &mut NetEval,
        points: u32,
        floor: f64,
    ) -> Result<(), Diagnostic> {
        let cx = self.cx;
        let kids = cx.tree.kids(d);
        for &j in buf_kids {
            let Some(c0) = ch[j] else { continue };
            let gk = cx.tree.kids(kids[j]);
            if gk.is_empty() || points == 0 {
                continue;
            }
            let pins = gk.iter().map(|&g| cx.sink(g, None).at);
            let cen = sc_buffer::cluster::centroid(pins);
            let off =
                cx.cells[usize::from(c0.cell)].out_off(cx.tree.nodes[kids[j] as usize].orient);
            let goal = Point {
                x: cen.x.saturating_sub(off.x),
                y: cen.y.saturating_sub(off.y),
            };
            let mut best: Option<(f64, Choice, NetEval)> = None;
            let w0 = cur.worst();
            for f in 1..=points {
                let at = lerp(c0.at, goal, f, points);
                if at == c0.at {
                    continue;
                }
                let mut t = ch.to_vec();
                t[j] = Some(Choice { at, ..c0 });
                let e = self.eval(d, base, &t)?;
                if (!e.ok && cur.ok) || !e.keeps(cur, floor) {
                    continue;
                }
                let w = e.worst();
                if w < w0 - GAIN_PS && best.as_ref().is_none_or(|b| w < b.0) {
                    best = Some((w, Choice { at, ..c0 }, e));
                }
            }
            if let Some((_, c, e)) = best {
                ch[j] = Some(c);
                *cur = e;
            }
        }
        Ok(())
    }
}

/// The point `f / n` of the way from `a` to `b`, rounded toward `a`.
fn lerp(a: Point, b: Point, f: u32, n: u32) -> Point {
    let t = |x: i32, y: i32| -> i32 {
        let d = (i64::from(y) - i64::from(x)) * i64::from(f) / i64::from(n);
        i32::try_from(i64::from(x) + d).unwrap_or(x)
    };
    Point {
        x: t(a.x, b.x),
        y: t(a.y, b.y),
    }
}

/// The input slews at which [`slew_factors`] reads the delays, in ps: the slews of a clock
/// net between a strong driver and the slew limits of the builds.
const SLEW_FIT_PS: [f64; 2] = [50.0, 200.0];

/// Per cell, the change of its delay per ps of input slew, from the stage model at the two
/// slews of [`SLEW_FIT_PS`] with one load of 10 times its input capacitance at its output: the
/// first-order effect of a slew on the delay of a load below the net a pass decides.
fn slew_factors(cx: &Cx<'_>) -> Result<Vec<f64>, Diagnostic> {
    cx.cells
        .iter()
        .map(|c| {
            let b = &c.buf;
            let at = b.out_at(Point { x: 0, y: 0 });
            let sink = [StageSink {
                at,
                cap_ff: 10.0 * b.in_cap_ff,
                pin: None,
            }];
            let [lo, hi] = SLEW_FIT_PS;
            let d0 = cx.model.estimate(b.cell, at, &sink, lo)?.delay_ps;
            let d1 = cx.model.estimate(b.cell, at, &sink, hi)?.delay_ps;
            Ok((d1 - d0) / (hi - lo))
        })
        .collect()
}

/// The moves of sizing or relocation pass `p`: per net in parallel, in node order.
///
/// # Errors
/// What the stage model reports.
pub fn pass(cx: &Cx<'_>, p: Pass) -> Result<(Vec<Set>, Meas), Diagnostic> {
    let mut tree = cx.tree.clone();
    let mut meas = cx.meas.clone();
    let nets = cx.tree.nets();
    let top = nets
        .iter()
        .map(|&d| tree.depth[d as usize])
        .max()
        .unwrap_or(0);
    let slew_k = slew_factors(cx)?;
    let mut out = Vec::new();
    for l in 0..=top {
        let here: Vec<u32> = nets
            .iter()
            .copied()
            .filter(|&d| tree.depth[d as usize] == l)
            .collect();
        if here.is_empty() {
            continue;
        }
        let sub = subtree_max(&tree, &meas);
        let low = subtree(&tree, &meas, false);
        let lcx = Cx {
            tree: &tree,
            cells: cx.cells,
            model: cx.model,
            meas: &meas,
            lim: cx.lim,
        };
        let nc = NetCx {
            cx: &lcx,
            sub: &sub,
            low: &low,
            base_slew: &cx.meas.slew,
            slew_k: &slew_k,
        };
        let res = craft_kernel::try_map(&here, |_, &d| nc.net(d, p))?;
        // The moves of this level, and their prediction carried down to the levels below.
        let mut add = vec![[0.0; 2]; tree.nodes.len()];
        let mut any = false;
        for (&d, (sets, e)) in here.iter().zip(res) {
            let Some(e) = e else { continue };
            any = true;
            for (j, &c) in tree.kids[d as usize].iter().enumerate() {
                let (dc, sc) = e.kid[j];
                add[c as usize] = dc;
                meas.slew[c as usize] = sc;
                for (k, &g) in tree.kids[c as usize].iter().enumerate() {
                    if let Some(&(dg, sg)) = e.grand[j].get(k) {
                        add[g as usize] = sub2(dg, dc);
                        meas.slew[g as usize] = sg;
                    }
                }
            }
            for s in sets {
                let v = &mut tree.nodes[s.node as usize];
                v.kind = Kind::Buffer { cell: s.cell };
                v.at = s.at;
                out.push(s);
            }
        }
        if any {
            let mut acc = vec![[0.0; 2]; tree.nodes.len()];
            for i in 0..tree.nodes.len() {
                let up = tree.nodes[i].parent;
                for e in 0..2 {
                    acc[i][e] = add[i][e] + if up == NONE { 0.0 } else { acc[up as usize][e] };
                    meas.arr[i][e] += acc[i][e];
                }
            }
        }
    }
    out.sort_by_key(|s| s.node);
    Ok((out, meas))
}

/// The latency and slew of every node of a tree as the stage model times it, per edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Times {
    /// The latency at the input pin of each node, relative to the root's output pin.
    pub arr: Vec<[f64; 2]>,
    /// The slew at the input pin of each node.
    pub slew: Vec<[f64; 2]>,
}

/// Times `tree` stage by stage from the root, at the slew `root_slew` of its output pin: the
/// stages of one depth in parallel, each at the slew the stage above gives it. The memory is
/// the stages of one depth.
///
/// # Errors
/// What the stage model reports.
pub fn model_times(
    tree: &RTree,
    cells: &[RCell],
    model: &dyn StageModel,
    root_slew: [f64; 2],
) -> Result<Times, Diagnostic> {
    let none = Meas {
        arr: Vec::new(),
        slew: Vec::new(),
    };
    let cx = Cx {
        tree,
        cells,
        model,
        meas: &none,
        lim: Limits {
            max_slew_ps: f64::INFINITY,
            share: 1.0,
        },
    };
    let n = tree.nodes.len();
    let mut t = Times {
        arr: vec![[0.0; 2]; n],
        slew: vec![[0.0; 2]; n],
    };
    t.slew[0] = root_slew.map(finite_or_zero);
    let top = tree.depth.iter().copied().max().unwrap_or(0);
    let mut levels: Vec<Vec<u32>> = vec![Vec::new(); top as usize + 1];
    for d in tree.nets() {
        levels[tree.depth[d as usize] as usize].push(d);
    }
    for here in levels {
        let stages = craft_kernel::try_map(&here, |_, &d| {
            cx.stage(d, None, &|_| None, t.slew[d as usize])
        })?;
        for (&d, st) in here.iter().zip(stages) {
            let Some(st) = st else { continue };
            for (j, &c) in tree.kids(d).iter().enumerate() {
                for e in 0..2 {
                    t.arr[c as usize][e] =
                        t.arr[d as usize][e] + st.delay[e] + st.sinks[j][e].delay_ps;
                    t.slew[c as usize][e] = st.sinks[j][e].slew_ps;
                }
            }
        }
    }
    Ok(t)
}

/// The values a tree gets when the model times a changed tree: the measured values of the tree
/// before plus the change of the model's times, per edge. `map[i]` is the node of `after` that
/// is node `i` of `before`. A value the timer did not give (NaN) stays out.
#[must_use]
pub fn predict_from_times(meas: &Meas, before: &Times, after: &Times, map: &[usize]) -> Meas {
    let mut out = meas.clone();
    for (i, &j) in map.iter().enumerate() {
        for e in 0..2 {
            out.arr[i][e] += after.arr[j][e] - before.arr[i][e];
            out.slew[i][e] += after.slew[j][e] - before.slew[i][e];
        }
    }
    out
}

/// What the split pass needs beyond the pass context.
pub struct SplitCx<'a> {
    /// The knobs of the dynamic program (its step, the share of the limits, the Steiner
    /// trees); `full` is set by the pass.
    pub knobs: BuildKnobs,
    /// The Steiner tables.
    pub lut: &'a Lut,
}

/// The repeaters of every net whose dynamic program with the clock cells gives a smaller
/// latency below the net than the program without buffers, per net in parallel, in node
/// order.
///
/// # Errors
/// What the stage model reports.
pub fn split(cx: &Cx<'_>, s: &SplitCx<'_>) -> Result<Vec<Split>, Diagnostic> {
    let sub = subtree_max(cx.tree, cx.meas);
    let nets = cx.tree.nets();
    let mut knobs = s.knobs;
    knobs.full = true;
    let bufs: Vec<BufferCell> = cx
        .cells
        .iter()
        .filter(|c| c.usable)
        .map(|c| c.buf.clone())
        .collect();
    let idx: Vec<u16> = (0..cx.cells.len())
        .filter(|&k| cx.cells[k].usable)
        .filter_map(|k| u16::try_from(k).ok())
        .collect();
    let out = craft_kernel::try_map(&nets, |_, &d| {
        split_net(cx, &sub, d, &knobs, s.lut, &bufs, &idx)
    })?;
    Ok(out.into_iter().flatten().collect())
}

/// The terminal of the child `c`, the `j`-th of its net, for the dynamic program of a split: its
/// required time is the room below its subtree.
fn kid_term(cx: &Cx<'_>, sub: &[[f64; 2]], j: usize, c: u32) -> Term {
    let s = cx.sink(c, None);
    let below = max2(sub[c as usize]) - max2(cx.meas.arr[c as usize]);
    Term {
        src: Src::Buf(u32::try_from(j).unwrap_or(u32::MAX)),
        at: s.at,
        cap_ff: s.cap_ff,
        fanout: 1.0,
        max_trans: cx.lim.max_slew_ps,
        q_ps: if below.is_finite() { -below } else { 0.0 },
        timed: true,
        pts: None,
    }
}

#[allow(clippy::too_many_arguments, reason = "the inputs of one net")]
fn split_net(
    cx: &Cx<'_>,
    sub: &[[f64; 2]],
    d: u32,
    knobs: &BuildKnobs,
    lut: &Lut,
    bufs: &[BufferCell],
    idx: &[u16],
) -> Result<Option<Split>, Diagnostic> {
    let v = &cx.tree.nodes[d as usize];
    let (cell, out_pin, entry, max_cap) = match v.kind {
        Kind::Buffer { cell } => {
            let c = &cx.cells[usize::from(cell)];
            (
                c.buf.cell,
                c.out_pin,
                c.out_at(v.at, v.orient),
                c.buf.out_max_cap,
            )
        }
        Kind::Root(Some((cell, pin))) => (cell, pin, v.at, f64::INFINITY),
        Kind::Fixed {
            cell, out_pin, out, ..
        } => (cell, out_pin, out, f64::INFINITY),
        _ => return Ok(None),
    };
    let kids = cx.tree.kids(d);
    if kids.is_empty() || bufs.is_empty() {
        return Ok(None);
    }
    let terms: Vec<Term> = kids
        .iter()
        .enumerate()
        .map(|(j, &c)| kid_term(cx, sub, j, c))
        .collect();
    let shape = Shape::new(entry, &terms, knobs, lut);
    let source = Source::Driver(DriverIn {
        cell,
        out_pin,
        pin: sc_buffer::NO_DRIVER,
        max_trans: cx.lim.max_slew_ps,
        max_cap,
        max_fanout: f64::INFINITY,
    });
    let run = |b: &[BufferCell]| {
        Vg {
            model: cx.model,
            buffers: b,
            knobs,
            prune_by_cost: true,
            in_slew_ps: None,
        }
        .solve(source, &shape, &terms, &Extra::default())
    };
    let with = run(bufs)?;
    let Some(sol) = with.sol else { return Ok(None) };
    if sol.buffers().is_empty() {
        return Ok(None);
    }
    let without = run(&[])?;
    let gain = without.sol.as_ref().map_or(f64::INFINITY, |w| sol.q - w.q);
    if gain <= GAIN_PS {
        return Ok(None);
    }
    // The buffers and the loads of each, by a walk of the decisions.
    let mut out: Vec<NewBuf> = Vec::new();
    let mut stack: Vec<(u32, Option<u32>)> = vec![(sol.root, None)];
    while let Some((n, parent)) = stack.pop() {
        match sol.arena[n as usize] {
            VgNode::Leaf(t) => {
                if let Some(p) = parent {
                    out[p as usize].loads.push(kids[t as usize]);
                }
            }
            VgNode::Join(a, b) => {
                stack.push((b, parent));
                stack.push((a, parent));
            }
            VgNode::Buf { at, buf, child, .. } => {
                let k = u32::try_from(out.len()).unwrap_or(u32::MAX);
                out.push(NewBuf {
                    cell: idx[buf as usize],
                    at,
                    parent,
                    loads: Vec::new(),
                });
                stack.push((child, Some(k)));
            }
        }
    }
    for b in &mut out {
        b.loads.sort_unstable();
    }
    Ok(Some(Split {
        driver: d,
        bufs: out,
        gain_ps: gain,
    }))
}
