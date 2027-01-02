//! The level builder: leaf clusters, then clusters of their buffers, level by level up to the
//! root, each cluster a zero-skew DME subtree with one buffer at its root.
//!
//! The method is level-by-level electrically-limited clustering \[@han20\], with each cluster
//! routed by DME under the Elmore delay \[@chao92; @tsay93\] and cut by recursive bisection
//! ([`crate::cluster`]). Every sink sees the same number of level buffers, so the error comes
//! from the delays of the buffers of one level, which the cell choice and delay stages balance:
//!
//! - **Cell per level.** The clusters of one level are driven by cells that equalise their
//!   delays: the target is the latest sink delay that the slowest cluster reaches with its
//!   fastest cell that keeps the limits; every cluster takes the cell (among those that keep
//!   the limits) whose latest sink delay is closest to the target. Our rule: with a wire as
//!   weak as that of a 130 nm clock layer, the tapping point of a merge moves the delay by a few
//!   picoseconds only, while two buffers of one level differ by tens.
//! - **Fixed points.** After a level, each buffer is fixed at the point of its merging region
//!   nearest the centroid of what it drives, and is a sink of the next level there.
//! - **Delay buffers of a level.** A node behind the latest of its level by at least three
//!   quarters of a stage of the weakest cell gets that stage at its point, so a stage with much
//!   wire above some nodes does not leave the others behind for good. The share is ours,
//!   measured on the design page.
//! - **Far nodes.** A cluster of one node that already has its buffer gets the buffer of the
//!   level above it. Where the nodes of a level are about as far apart as one stage reaches, its
//!   clusters drive two or three nodes each; such a level gathers instead
//!   (`gather_targets`): the nodes are grouped so that each group meets at its centroid
//!   within `k` stages, and every node gets a repeater toward that centroid, at most the
//!   longest wire the strongest cell drives within the limits, until the next level drives the
//!   whole group from one point. The step with the larger reduction of nodes per level wins. A
//!   level that cannot reduce at all always gathers (a node alone toward the centroid of the
//!   level). The repeaters of a level take the ways (cell, and a delay stage at the node or
//!   not) that equalise their arrivals.
//! - **Gates.** A gate input (a sink with the latency of the tree below it as offset) joins the
//!   first level whose latest delay reaches its offset: with a delay stage of its own (the
//!   weakest cell, so the gate sees a stage's slew) when the level reaches the offset above
//!   that stage, else bare. Before the level is clustered the nodes behind its latest are
//!   padded toward it, never past it: a cluster holds the inputs it gets, and no merge above it
//!   can make up a stage between them. The slowest branch sets the target and takes no delay;
//!   what a padding falls short of is left to the tuning and, below an early gate input, to
//!   the tree under the gate. While a single node is left and a gate still waits, that node is
//!   padded toward the gate's offset and the gate joins it bare on the next pass.
//! - **Fan-out top.** When the last gather leaves its repeaters at one point and the whole level
//!   is one cluster of them, the cluster gets no buffer: the stage above drives their inputs.
//! - **Lone input.** A bare input that is the whole tree (a gate input at the top of a gated
//!   clock) gets no buffer of its own: the chain from the root drives it, so the clock reaches a
//!   far gate in the fewest stages.
//! - **Way to the root.** The top reaches the root pin through a repeated line: equal segments
//!   of the cell and spacing with the least delay per length on the clock wire
//!   (`best_line`), the first segment short enough for the load the top shows. The buffer at
//!   a clock source is the fastest cell for its segment; at a gate output the first that keeps
//!   the limits, so the gate drives the least input.
//! - **No progress.** A level that neither clusters nor moves (no wire within the limits, or
//!   past [`MAX_DELAY_LEVELS`] levels) is merged by greedy DME with buffering per merge
//!   ([`crate::dme::greedy`]); the stages that still break a limit are counted.
//!
//! Each level's clusters are built in parallel and kept in bisection order; the result is the
//! same at any thread count. The arena is sized by the tree's own sinks.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_kernel::Job;

use crate::build::{
    Built, BuiltNode, NodeKind, Sink, Stage, TreeBuilder, TreeInput, embed, root_buffer,
};
use crate::cluster::{Cluster, clusters};
use crate::codes::INTERNAL;
use crate::dme::{Cx, NO_CELL, NONE, Node, greedy};
use crate::geom::Trr;
use crate::model::{BuildLimits, DelayModel, pick_cell, stage_fits};
use craft_core::geom::manhattan;

/// The most delay buffers put on one node of a level, and the most levels of repeaters; the
/// bound of a loop, not a choice of the build.
pub const MAX_DELAY_LEVELS: usize = 64;

/// The level builder.
#[derive(Clone, Copy, Debug, Default)]
pub struct LevelCluster;

/// A node of the current level: its arena ID and its view as a sink of the next level.
#[derive(Clone, Copy)]
struct Item {
    node: u32,
    sink: Sink,
}

fn id(n: usize) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| Diagnostic::new(INTERNAL, "a clock tree has more than 2^32 nodes"))
}

/// Whether cell `i` keeps the limits on a stage of `load_ff` fF behind `wire_ps` of wire delay
/// and is faster there than every smaller cell that keeps them. A wide cell is taken for its
/// drive, never for its delay: at a light load the widest cell is the slowest, and a stage that
/// should arrive later gets delay stages of the smallest cell instead ([`balance_level`]). This
/// is the pruning of inferior options of buffer insertion: an option with more area and no less
/// delay than another is dropped \[@lillis96\]. A wide cell also needs a wide free gap in a row,
/// which a placed design has few of.
fn useful(m: &dyn DelayModel, lim: &BuildLimits, i: usize, load_ff: f64, wire_ps: f64) -> bool {
    if !stage_fits(m, lim, i, load_ff, wire_ps) {
        return false;
    }
    let cells = m.cells();
    let d = m.delay(i, load_ff);
    !(0..cells.len()).any(|j| {
        j != i
            && (cells[j].area_um2, j) < (cells[i].area_um2, i)
            && m.delay(j, load_ff) <= d
            && stage_fits(m, lim, j, load_ff, wire_ps)
    })
}

/// The cells of the clusters of one level: per cluster the cell whose latest sink delay is
/// closest to the latest that the slowest cluster reaches with its fastest cell, among the cells
/// that are [`useful`] for it; `false` where no cell keeps the limits (the strongest is taken).
fn level_cells(cl: &[Cluster], m: &dyn DelayModel, lim: &BuildLimits) -> Vec<(u16, bool)> {
    let n = m.cells().len();
    let opts: Vec<Vec<(usize, f64)>> = cl
        .iter()
        .map(|c| {
            let r = c.nodes[c.root as usize];
            (0..n)
                .filter(|&i| useful(m, lim, i, r.below.cap, r.w))
                .map(|i| (i, r.below.tmax + m.delay(i, r.below.cap)))
                .collect()
        })
        .collect();
    let target = opts
        .iter()
        .filter_map(|o| o.iter().map(|x| x.1).reduce(f64::min))
        .fold(f64::NEG_INFINITY, f64::max);
    cl.iter()
        .zip(&opts)
        .map(|(c, o)| {
            let best = o.iter().min_by(|a, b| {
                (a.1 - target)
                    .abs()
                    .total_cmp(&(b.1 - target).abs())
                    .then(a.0.cmp(&b.0))
            });
            if let Some(&(i, _)) = best {
                (u16::try_from(i).unwrap_or(NO_CELL), true)
            } else {
                let r = c.nodes[c.root as usize];
                let (i, fits) = pick_cell(m, lim, r.below.cap, r.w);
                (u16::try_from(i).unwrap_or(NO_CELL), fits)
            }
        })
        .collect()
}

/// The centroid of `pts`, rounded down.
fn centroid(pts: impl Iterator<Item = Point>) -> Point {
    let (mut x, mut y, mut n) = (0i64, 0i64, 0i64);
    for p in pts {
        x += i64::from(p.x);
        y += i64::from(p.y);
        n += 1;
    }
    if n == 0 {
        return Point::default();
    }
    Point {
        x: i32::try_from(x.div_euclid(n)).unwrap_or(0),
        y: i32::try_from(y.div_euclid(n)).unwrap_or(0),
    }
}

/// The item of the arena node `i`, fixed at `at`: its region becomes that point.
fn fix(nodes: &mut [Node], i: u32, at: Point, m: &dyn DelayModel) -> Item {
    let v = &mut nodes[i as usize];
    v.arc = Trr::point(at);
    let (s, _) = v.above(m);
    Item {
        node: i,
        sink: Sink {
            at,
            cap_ff: s.cap,
            pin: None,
            offset_ps: s.tmax,
            direct: false,
        },
    }
}

/// The longest wire in database units to the input of the strongest cell that the strongest
/// cell drives within the limits; 0 when there is none.
pub(crate) fn stage_reach(m: &dyn DelayModel, lim: &BuildLimits) -> i64 {
    let n = m.cells().len();
    if n == 0 {
        return 0;
    }
    stage_reach_for(m, lim, m.cells()[n - 1].in_cap_ff, 0.0)
}

/// The longest wire in database units to a load of `load` fF behind `w0` ps of wire delay that
/// the strongest cell drives within the limits; 0 when there is none.
fn stage_reach_for(m: &dyn DelayModel, lim: &BuildLimits, load: f64, w0: f64) -> i64 {
    stage_reach_cell(m, lim, m.cells().len().saturating_sub(1), load, w0)
}

/// Whether the strongest cell drives what `v` holds below it (its inputs, with no buffer of its
/// own on it) within the limits, with a wire of no length.
fn drivable(v: &Node, model: &dyn DelayModel, lim: &BuildLimits) -> bool {
    stage_reach_for(model, lim, v.below.cap, v.w) > 0
}

/// The point on the way from `a` to `b` at most `reach` from `a`, in proportion on both axes.
fn step_toward(a: Point, b: Point, reach: i64) -> Point {
    let dx = i64::from(b.x) - i64::from(a.x);
    let dy = i64::from(b.y) - i64::from(a.y);
    let total = dx.abs() + dy.abs();
    if total <= reach {
        return b;
    }
    let sx = dx * reach / total;
    let sy = dy * reach / total;
    Point {
        x: i32::try_from(i64::from(a.x) + sx).unwrap_or(a.x),
        y: i32::try_from(i64::from(a.y) + sy).unwrap_or(a.y),
    }
}

/// Appends `chain` above the node of `it`, each node driving the one before it, and fixes the
/// last at `at`. Serial: the arena IDs are part of the output, so the appends keep item order;
/// the work is a copy per new node.
fn append_chain(
    nodes: &mut Vec<Node>,
    it: &Item,
    chain: Vec<Node>,
    at: Point,
    model: &dyn DelayModel,
) -> Result<Item, Diagnostic> {
    if chain.is_empty() {
        return Ok(*it);
    }
    let mut below = it.node;
    for mut n in chain {
        n.kids[0] = below;
        below = id(nodes.len())?;
        nodes.push(n);
    }
    Ok(fix(nodes, below, at, model))
}

/// One way to take a node of a level to its repeater: an optional delay stage at the node (the
/// cell index) and the repeater's cell, with the arrival at the repeater's input.
#[derive(Clone, Copy)]
struct Way {
    arrival: f64,
    delay: Option<usize>,
    cell: usize,
}

/// The ways of taking the node `v` to a repeater `d` away from its point that keep the
/// limits: the repeater alone, or a delay stage at the node with the repeater above it.
fn ways(v: &Node, d: i64, m: &dyn DelayModel, lim: &BuildLimits) -> Vec<Way> {
    let (s, w0) = v.above(m);
    let wire = m.wire();
    let n = m.cells().len();
    let mut out = Vec::new();
    for delay in std::iter::once(None).chain((0..n).map(Some)) {
        let (dt, pin, w) = match delay {
            None => (0.0, s.cap, w0 + wire.elmore(d, s.cap)),
            Some(j) => {
                if !useful(m, lim, j, s.cap, w0) {
                    continue;
                }
                let pin = m.cells()[j].in_cap_ff;
                (m.delay(j, s.cap), pin, wire.elmore(d, pin))
            }
        };
        let load = pin + wire.cap(d);
        let base = s.tmax + dt + wire.elmore(d, pin);
        for cell in 0..n {
            if useful(m, lim, cell, load, w) {
                out.push(Way {
                    arrival: base + m.delay(cell, load),
                    delay,
                    cell,
                });
            }
        }
    }
    out
}

/// The chain of a way: the delay stage at the node, if any, and the repeater at `q`, `d` away
/// from it, each driving the one before it.
fn way_chain(v: &Node, at: Point, q: Point, d: i64, way: Way, m: &dyn DelayModel) -> Vec<Node> {
    let (s, w0) = v.above(m);
    let wire = m.wire();
    let mut chain = Vec::with_capacity(2);
    let (below, w) = match way.delay {
        None => (s, w0),
        Some(j) => {
            let dn = Node {
                arc: Trr::point(at),
                below: s,
                w: w0,
                kids: [NONE, NONE],
                e: [0, 0],
                sink: NONE,
                cell: u16::try_from(j).unwrap_or(NO_CELL),
                in_slew: f64::NAN,
                stage: Stage::Delay,
            };
            let (sd, _) = dn.above(m);
            chain.push(dn);
            (sd, 0.0)
        }
    };
    let e = wire.elmore(d, below.cap);
    chain.push(Node {
        arc: Trr::point(q),
        below: crate::merge::Side {
            tmax: below.tmax + e,
            tmin: below.tmin + e,
            cap: below.cap + wire.cap(d),
        },
        w: w + e,
        kids: [NONE, NONE],
        e: [d, 0],
        sink: NONE,
        cell: u16::try_from(way.cell).unwrap_or(NO_CELL),
        in_slew: f64::NAN,
        stage: Stage::Line,
    });
    chain
}

/// Every node of a level gets a repeater on the way to its target, at most `reach` from it.
/// The arrivals at the repeaters are equalised as [`level_cells`] does for clusters, with a
/// delay stage at the node as a further choice: the target is the latest arrival that the
/// slowest node reaches with its fastest way, and each node takes the way closest to it (ties:
/// no delay stage, then the weaker cells). A node with no way within the limits gets the
/// strongest cell alone (counted). The ways are planned in parallel (`craft_kernel::try_map`, one
/// task per node) and appended in node order.
fn repeaters_toward(
    nodes: &mut Vec<Node>,
    items: &[Item],
    targets: &[Point],
    reach: i64,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    over: &mut u32,
) -> Result<Vec<Item>, Diagnostic> {
    let arena: &[Node] = nodes;
    let planned = craft_kernel::try_map(items, |k, it| {
        let q = step_toward(it.sink.at, targets[k], reach);
        let d = manhattan(it.sink.at, q);
        Ok((q, d, ways(&arena[it.node as usize], d, model, lim)))
    })?;
    let target = planned
        .iter()
        .filter_map(|(_, _, w)| w.iter().map(|x| x.arrival).reduce(f64::min))
        .fold(f64::NEG_INFINITY, f64::max);
    let strongest = model.cells().len().saturating_sub(1);
    let mut next = Vec::with_capacity(items.len());
    for (it, (q, d, w)) in items.iter().zip(planned) {
        let best = w.iter().min_by(|a, b| {
            (a.arrival - target)
                .abs()
                .total_cmp(&(b.arrival - target).abs())
                .then(
                    a.delay
                        .map_or(0, |j| j + 1)
                        .cmp(&b.delay.map_or(0, |j| j + 1)),
                )
                .then(a.cell.cmp(&b.cell))
        });
        let way = best.copied().unwrap_or(Way {
            arrival: 0.0,
            delay: None,
            cell: strongest,
        });
        *over += u32::from(best.is_none());
        let chain = way_chain(&nodes[it.node as usize], it.sink.at, q, d, way, model);
        let at = chain[chain.len() - 1].arc.nearest(it.sink.at);
        next.push(append_chain(nodes, it, chain, at, model)?);
    }
    Ok(next)
}

/// The most repeater levels a gather plans before its groups meet ([`gather_targets`]); the
/// bound of a search, not a choice of the build: a group wider than this many stages is no
/// better than the clusters of the levels it spans.
const GATHER_STEPS: i64 = 4;

/// The targets of a level that clusters poorly, or `None` when its clusters are the better
/// step. A gather puts the nodes in groups ([`crate::cluster::groups`]) of at most the inputs
/// the strongest cell drives at one point (and `cluster_size`), each within `k` stages
/// (`k * reach`) of the centroid of its group; a node of a group of several steps toward that
/// centroid, a node alone toward `center`. After `k` levels of repeaters the nodes of a group
/// meet at one point and the next level drives the group from there: a reduction of the mean
/// group over `k + 1` levels. The clusters reduce by `clustered` this level. The step with the
/// larger reduction per level wins (ties: the clusters, then the smaller `k`). A level whose
/// clusters do not reduce always gathers.
fn gather_targets(
    sinks: &[Sink],
    clustered: usize,
    center: Point,
    reach: i64,
    model: &dyn DelayModel,
    lim: &BuildLimits,
) -> Result<Option<Vec<Point>>, Diagnostic> {
    let n = model.cells().len();
    let pin = model.cells()[n - 1].in_cap_ff;
    let mut most = 1usize;
    while most < lim.cluster_size {
        #[allow(clippy::cast_precision_loss, reason = "a count of pins")]
        let load = (most + 1) as f64 * pin;
        if !stage_fits(model, lim, n - 1, load, 0.0) {
            break;
        }
        most += 1;
    }
    #[allow(clippy::cast_precision_loss, reason = "counts of nodes")]
    let rate = |nodes: usize, after: usize, levels: i64| {
        (nodes as f64 / after.max(1) as f64).ln() / levels as f64
    };
    let stuck = clustered >= sinks.len();
    let by_clusters = rate(sinks.len(), clustered, 1);
    #[allow(clippy::cast_precision_loss, reason = "a count of pins")]
    if !stuck && by_clusters >= (most as f64).ln() / 2.0 {
        // No group can beat the clusters even at one stage.
        return Ok(None);
    }
    let all: Vec<u32> = (0..id(sinks.len())?).collect();
    let mut best: Option<(f64, Vec<Vec<u32>>)> = None;
    for k in 1..=GATHER_STEPS {
        let gs = crate::cluster::groups(sinks, all.clone(), k.saturating_mul(reach), most)?;
        let r = rate(sinks.len(), gs.len(), k + 1);
        if r > best.as_ref().map_or(0.0, |b| b.0) {
            best = Some((r, gs));
        }
    }
    let gs = match best {
        Some((r, gs)) if stuck || r > by_clusters => gs,
        None if stuck => Vec::new(),
        _ => return Ok(None),
    };
    let mut targets = vec![center; sinks.len()];
    for g in gs.iter().filter(|g| g.len() > 1) {
        let c = crate::cluster::part_centroid(sinks, g);
        for &k in g {
            targets[k as usize] = c;
        }
    }
    // A gather in which no node moves (each already at the centre of its group) would only
    // add a stage: the clusters take the level, or, when they cannot reduce, every node goes
    // toward the centre of the level.
    if targets.iter().zip(sinks).all(|(t, s)| *t == s.at) {
        return Ok(stuck.then(|| vec![center; sinks.len()]));
    }
    Ok(Some(targets))
}

/// How close to its target a padded node must arrive, in ps: the resolution of the search for
/// the stem, far below the delay of a database unit of stem on any clock cell.
pub const PAD_TOL_PS: f64 = 0.5;

/// How [`plan_pad`] meets its target: a padding reaches it when it arrives within `tol` ps of
/// it, past it too (`down` false), or never past it (`down` true: it rounds down, so the
/// latest arrival of a tree, which sets the targets, never moves up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PadAim {
    pub tol: f64,
    pub down: bool,
}

impl PadAim {
    /// The aim of the builders: near the target by [`PAD_TOL_PS`], either side.
    pub(crate) const NEAR: PadAim = PadAim {
        tol: PAD_TOL_PS,
        down: false,
    };

    /// How far past the target an arrival may be.
    fn over(self) -> f64 {
        if self.down { 0.0 } else { self.tol }
    }
}

/// The padding of one node toward a target arrival: `k` delay stages of `cell` at the node's
/// point, the lowest moved `stem` database units toward the parent so its output wire adds
/// delay; with `k = 0` the node's own buffer (cell `own`) is moved instead. `arrival` is the
/// arrival above the padding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pad {
    pub(crate) k: usize,
    pub(crate) cell: usize,
    pub(crate) own: u16,
    pub(crate) stem: i64,
    pub(crate) arrival: f64,
}

/// The arrival above node `v` padded by `k` stages of `dc` with a stem of `stem` toward the
/// parent (on the lowest stage, or with `k = 0` on the node's own buffer of cell `own`), with
/// the slews passed down: the top stage sees the assumed slew, each stage below the output
/// slew of the one above, the node the output slew of the lowest stage plus that of the stem.
/// `None` when a stage breaks the limits.
#[allow(clippy::too_many_arguments, reason = "one padding and the model")]
fn pad_arrival(
    v: &Node,
    k: usize,
    dc: usize,
    own: u16,
    stem: i64,
    top: f64,
    m: &dyn DelayModel,
    lim: &BuildLimits,
) -> Option<f64> {
    let wire = m.wire();
    if k == 0 {
        if own == NO_CELL {
            return (stem == 0).then_some(v.above(m).0.tmax);
        }
        let i = usize::from(own);
        let cap = v.below.cap + wire.cap(stem);
        let w = v.w + wire.elmore(stem, v.below.cap);
        if !stage_fits(m, lim, i, cap, w) {
            return None;
        }
        return Some(
            v.below.tmax + wire.elmore(stem, v.below.cap) + m.delay_at(i, cap, v.slew_in(m)),
        );
    }
    // The input pin the lowest stage drives: the node's buffer (of cell `own`), or the node
    // itself (a sink).
    let cell = if v.cell == NO_CELL { NO_CELL } else { own };
    if cell != NO_CELL && !stage_fits(m, lim, usize::from(cell), v.below.cap, v.w) {
        return None;
    }
    let pin = if cell == NO_CELL {
        v.below.cap
    } else {
        m.cells()[usize::from(cell)].in_cap_ff
    };
    let (link_load, link_w) = link(m, dc);
    let low_load = pin + wire.cap(stem);
    let low_w = wire.elmore(stem, pin);
    if !stage_fits(m, lim, dc, low_load, low_w)
        || (k > 1 && !stage_fits(m, lim, dc, link_load, link_w))
    {
        return None;
    }
    // Slews top-down through the chain, then the delays.
    let mut slew = top;
    let mut t = 0.0;
    for _ in 1..k {
        t += m.delay_at(dc, link_load, slew) + link_w;
        slew = m.slew_at(dc, link_load, slew) + m.wire_slew(link_w);
    }
    t += m.delay_at(dc, low_load, slew) + low_w;
    let node_in = m.slew_at(dc, low_load, slew) + m.wire_slew(low_w);
    let below = if cell == NO_CELL {
        v.below.tmax
    } else {
        v.below.tmax + m.delay_at(usize::from(cell), v.below.cap, node_in)
    };
    Some(below + t)
}

/// The load and the Elmore delay of the link from a delay stage of cell `dc` to the next one:
/// the input pin of that stage and the wire of the width of `dc`, since the stages of a chain
/// stand side by side along the stem (two cells cannot share a point).
fn link(m: &dyn DelayModel, dc: usize) -> (f64, f64) {
    let c = &m.cells()[dc];
    let wire = m.wire();
    (
        c.in_cap_ff + wire.cap(c.width_dbu),
        wire.elmore(c.width_dbu, c.in_cap_ff),
    )
}

/// The direction of a chain of stages at `q` whose node is at `at` and whose stem points to
/// `toward`: from `at` to `toward`, else from `q` to `toward`, else along x. It is taken once per
/// chain, so the stages go one way (a direction from each stage to `toward` turns back once a
/// stage is past it).
fn chain_dir(at: Point, q: Point, toward: Point) -> (i64, i64) {
    let far = |a: Point, b: Point| {
        let dx = i64::from(b.x) - i64::from(a.x);
        let dy = i64::from(b.y) - i64::from(a.y);
        (dx != 0 || dy != 0).then_some((dx, dy))
    };
    far(at, toward).or_else(|| far(q, toward)).unwrap_or((1, 0))
}

/// The point `d` from `p` in the direction `(dx, dy)` (not both 0): where the next stage of a
/// chain stands.
fn beside(p: Point, (dx, dy): (i64, i64), d: i64) -> Point {
    // A target past `p` along the direction, so the step is a whole `d`.
    let total = dx.abs() + dy.abs();
    let k = d / total + 1;
    let target = Point {
        x: i32::try_from(i64::from(p.x) + dx * k).unwrap_or(p.x),
        y: i32::try_from(i64::from(p.y) + dy * k).unwrap_or(p.y),
    };
    step_toward(p, target, d)
}

/// The longest stem in database units up to `reach` for which `f` holds (`f` holds up to some
/// length and not beyond); 0 when it does not hold at 0.
fn longest(reach: i64, f: impl Fn(i64) -> bool) -> i64 {
    let reach = reach.max(0);
    if !f(0) {
        return 0;
    }
    if f(reach) {
        return reach;
    }
    let (mut lo, mut hi) = (0i64, reach);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if f(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// The padding that brings node `v` to `target` (ps, above it): delay stages of the weakest
/// cell and a stem (a real wire, so the timer and the router see it) that makes up the rest
/// continuously, as wire elongation does in zero-skew merging \[@tsay93\], here on the output
/// of a delay stage or of the node's own buffer, where a picosecond costs the least wire. A
/// smaller cell for the node's own buffer is tried before a stem on it. Among the paddings that
/// reach the target within [`PAD_TOL_PS`] the one with the least stem wins, then the fewest
/// stages; when none reaches it, the latest arrival that does not pass it. A stem is at most
/// `reach`, the longest wire the strongest cell drives within the limits, and keeps the limits.
/// The second value is the earliest arrival past the target that a padding with no stem gives
/// (infinite when the target is reached): the least target this node can meet.
pub(crate) fn plan_pad(
    v: &Node,
    target: f64,
    reach: i64,
    top: f64,
    m: &dyn DelayModel,
    lim: &BuildLimits,
    aim: PadAim,
) -> (Pad, f64) {
    let (tol, over_tol) = (aim.tol, aim.over());
    let none = Pad {
        k: 0,
        cell: 0,
        own: v.cell,
        stem: 0,
        arrival: v.above(m).0.tmax,
    };
    if target - none.arrival <= tol {
        return (none, f64::INFINITY);
    }
    let n = m.cells().len();
    let mut over = f64::INFINITY;
    let mut best: Option<Pad> = None;
    let mut fallback = none;
    let mut consider = |k: usize, dc: usize, own: u16| -> bool {
        let Some(a0) = pad_arrival(v, k, dc, own, 0, top, m, lim) else {
            return false;
        };
        // This many stages already pass the target: more cannot help.
        if a0 > target + over_tol {
            over = over.min(a0);
            return true;
        }
        let lmax = longest(reach, |l| {
            pad_arrival(v, k, dc, own, l, top, m, lim).is_some()
        });
        let stem = longest(lmax, |l| {
            pad_arrival(v, k, dc, own, l, top, m, lim).is_some_and(|a| a <= target + over_tol)
        });
        let arrival = pad_arrival(v, k, dc, own, stem, top, m, lim).unwrap_or(a0);
        let p = Pad {
            k,
            cell: dc,
            own,
            stem,
            arrival,
        };
        if (target - arrival).abs() <= tol && arrival <= target + over_tol {
            if best.is_none_or(|b| (p.stem, p.k, p.own) < (b.stem, b.k, b.own)) {
                best = Some(p);
            }
            // Reached with no stem: more stages cannot do better.
            return stem == 0;
        }
        if arrival > fallback.arrival {
            fallback = p;
        }
        false
    };
    // The node's own buffer: each cell that serves its load, then a stem on it.
    let owns: Vec<u16> = if v.cell == NO_CELL {
        vec![NO_CELL]
    } else {
        (0..n)
            .filter_map(|own| {
                let own16 = u16::try_from(own).unwrap_or(NO_CELL);
                (own16 == v.cell || useful(m, lim, own, v.below.cap, v.w)).then_some(own16)
            })
            .collect()
    };
    if v.cell != NO_CELL {
        for &own in &owns {
            consider(0, 0, own);
        }
    }
    // Delay stages of the weakest cell that drives one buffer input within the limits, with
    // each own cell: a faster own cell below a stage fills the gap between the longest stem
    // and a whole stage.
    let (dc, _) = pick_cell(m, lim, m.cells()[n - 1].in_cap_ff, 0.0);
    for k in 1..=MAX_DELAY_LEVELS {
        let mut done = true;
        for &own in &owns {
            done &= consider(k, dc, own);
        }
        if done {
            break;
        }
    }
    match best {
        Some(b) => (b, f64::INFINITY),
        None => (fallback, over),
    }
}

/// The nodes of the padding `pad` above node `v` at `at`, lowest first (each driving the one
/// before it), and node `v` as it then is (its input slew known, or its buffer moved up the
/// stem, the node itself a merge point). `toward` is where the stem points.
pub(crate) fn pad_chain(
    v: &Node,
    at: Point,
    toward: Point,
    pad: Pad,
    top: f64,
    m: &dyn DelayModel,
) -> (Node, Vec<Node>) {
    let wire = m.wire();
    let q = step_toward(at, toward, pad.stem);
    let stem = manhattan(at, q);
    let mut base = *v;
    let mut chain = Vec::new();
    if pad.k == 0 {
        base.cell = pad.own;
        if stem == 0 {
            return (base, chain);
        }
        chain.push(Node {
            arc: Trr::point(q),
            below: crate::merge::Side {
                tmax: v.below.tmax + wire.elmore(stem, v.below.cap),
                tmin: v.below.tmin + wire.elmore(stem, v.below.cap),
                cap: v.below.cap + wire.cap(stem),
            },
            w: v.w + wire.elmore(stem, v.below.cap),
            kids: [NONE, NONE],
            e: [stem, 0],
            sink: NONE,
            cell: pad.own,
            in_slew: v.in_slew,
            stage: v.stage,
        });
        base.cell = NO_CELL;
        return (base, chain);
    }
    let (link_load, link_w) = link(m, pad.cell);
    // Slews top-down, as `pad_arrival` reads them: `slews[j]` is the input of stage `j`, the
    // lowest first.
    let mut slews = vec![top; pad.k];
    for j in (0..pad.k - 1).rev() {
        slews[j] = m.slew_at(pad.cell, link_load, slews[j + 1]) + m.wire_slew(link_w);
    }
    if v.cell != NO_CELL {
        base.cell = pad.own;
    }
    let low_pin = if base.cell == NO_CELL {
        v.below.cap
    } else {
        m.cells()[usize::from(base.cell)].in_cap_ff
    };
    let low_load = low_pin + wire.cap(stem);
    let low_w = wire.elmore(stem, low_pin);
    if v.cell != NO_CELL {
        base.in_slew = m.slew_at(pad.cell, low_load, slews[0]) + m.wire_slew(low_w);
    }
    let known = |j: usize| if j + 1 == pad.k { f64::NAN } else { slews[j] };
    let s = base.above(m).0;
    chain.push(Node {
        arc: Trr::point(q),
        below: crate::merge::Side {
            tmax: s.tmax + low_w,
            tmin: s.tmin + low_w,
            cap: low_load,
        },
        w: low_w,
        kids: [NONE, NONE],
        e: [stem, 0],
        sink: NONE,
        cell: u16::try_from(pad.cell).unwrap_or(NO_CELL),
        in_slew: known(0),
        stage: Stage::Delay,
    });
    // Each stage stands the width of the cell beyond the one it drives, away from the node.
    let width = m.cells()[pad.cell].width_dbu;
    let dir = chain_dir(at, q, toward);
    let mut p = q;
    for j in 1..pad.k {
        let a = chain[j - 1].above(m).0;
        let next = if width > 0 { beside(p, dir, width) } else { p };
        let len = manhattan(p, next);
        p = next;
        let e = wire.elmore(len, a.cap);
        chain.push(Node {
            arc: Trr::point(p),
            below: crate::merge::Side {
                tmax: a.tmax + e,
                tmin: a.tmin + e,
                cap: a.cap + wire.cap(len),
            },
            w: e,
            kids: [NONE, NONE],
            e: [len, 0],
            sink: NONE,
            cell: u16::try_from(pad.cell).unwrap_or(NO_CELL),
            in_slew: known(j),
            stage: Stage::Delay,
        });
    }
    (base, chain)
}

/// Pads the nodes of a level from index `from` on to `target`, else the latest arrival of the
/// whole level (each node's offset is its latest sink delay with the offsets of its sinks), so
/// the level leaves no spread for the merges above, which cannot make up a stage between their
/// inputs ([`plan_pad`]). The stems point at the centroid of the level, where the next level is
/// likely to merge; `stems` adds up their wire. The paddings are planned in parallel, one task
/// per node, and appended in node order.
#[allow(
    clippy::too_many_arguments,
    reason = "the level, the target and the model"
)]
fn balance_level(
    nodes: &mut Vec<Node>,
    items: &mut [Item],
    from: usize,
    target: Option<f64>,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    stems: &mut i64,
) -> Result<(), Diagnostic> {
    let latest = target.unwrap_or_else(|| {
        items
            .iter()
            .map(|x| x.sink.offset_ps)
            .fold(f64::NEG_INFINITY, f64::max)
    });
    let toward = centroid(items.iter().map(|x| x.sink.at));
    let reach = stage_reach(model, lim);
    let arena: &[Node] = nodes;
    let start = from.min(items.len());
    let items = &mut items[start..];
    let top = model.assumed_slew();
    // A stem ends at the point it runs to: the budget of each node is its distance to it.
    let planned = craft_kernel::try_map(items, |_, it| {
        let budget = manhattan(it.sink.at, toward).min(reach);
        Ok(plan_pad(
            &arena[it.node as usize],
            latest,
            budget,
            top,
            model,
            lim,
            PadAim::NEAR,
        ))
    })?;
    let planned = craft_kernel::try_map(items, |k, it| {
        let v = arena[it.node as usize];
        Ok(pad_chain(
            &v,
            it.sink.at,
            toward,
            planned[k].0,
            model.assumed_slew(),
            model,
        ))
    })?;
    for (it, (base, chain)) in items.iter_mut().zip(planned) {
        let changed = nodes[it.node as usize] != base;
        nodes[it.node as usize] = base;
        *stems += chain.first().map_or(0, |c| c.e[0]);
        *it = if !chain.is_empty() {
            let at = chain[chain.len() - 1].arc.nearest(it.sink.at);
            append_chain(nodes, it, chain, at, model)?
        } else if changed {
            fix(nodes, it.node, it.sink.at, model)
        } else {
            *it
        };
    }
    Ok(())
}

/// The longest wire in database units from cell `i` to a load of `load` fF behind `w0` ps of
/// wire delay that `i` drives within the limits; 0 when there is none.
fn stage_reach_cell(m: &dyn DelayModel, lim: &BuildLimits, i: usize, load: f64, w0: f64) -> i64 {
    let wire = m.wire();
    let fits = |l: i64| stage_fits(m, lim, i, load + wire.cap(l), w0 + wire.elmore(l, load));
    if i >= m.cells().len() || !fits(0) {
        return 0;
    }
    let (mut lo, mut hi) = (0i64, 1i64 << 40);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// The points of the search for the spacing of a repeated line; the resolution of a search,
/// not a choice of the build.
const LINE_POINTS: i64 = 64;

/// The delay of one stage of a long line of cell `i` at spacing `l` (database units): the
/// stage drives `l` of wire and the input of the next stage of the line, at the input slew the
/// line settles to (the output slew of a stage is the input slew of the next).
fn line_stage(m: &dyn DelayModel, i: usize, l: i64) -> f64 {
    let wire = m.wire();
    let pin = m.cells()[i].in_cap_ff;
    let load = pin + wire.cap(l);
    let e = wire.elmore(l, pin);
    let mut slew = m.assumed_slew();
    for _ in 0..16 {
        slew = m.slew_at(i, load, slew) + m.wire_slew(e);
    }
    m.delay_at(i, load, slew) + e
}

/// The repeated line with the least delay per length: per cell, the spacings up to the longest
/// wire it drives to its own input within the limits, read at [`LINE_POINTS`] points; the cell
/// and spacing of the least delay per database unit (ties: the smaller cell, the shorter
/// spacing). Repeater insertion on a long wire spaces equal stages of one cell so \[@bakoglu90\];
/// here the stage delay is read from the cell tables at the slew the line settles to. `None`
/// when no cell drives any wire within the limits.
pub(crate) fn best_line(m: &dyn DelayModel, lim: &BuildLimits) -> Option<(usize, i64)> {
    let mut best: Option<(f64, usize, i64)> = None;
    for i in 0..m.cells().len() {
        let r = stage_reach_cell(m, lim, i, m.cells()[i].in_cap_ff, 0.0);
        if r <= 0 {
            continue;
        }
        for k in 1..=LINE_POINTS {
            let l = (r * k / LINE_POINTS).max(1);
            #[allow(clippy::cast_precision_loss, reason = "a length in database units")]
            let per = line_stage(m, i, l) / l as f64;
            if best.is_none_or(|b| per < b.0) {
                best = Some((per, i, l));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// The repeater of cell `c` (the fastest that keeps the limits when `c` does not) at `at`
/// driving the wire to the node `v` of `it`; its child is set when it is appended. The flag is
/// whether its cell keeps the limits.
fn line_node(
    v: &Node,
    it: &Item,
    at: Point,
    c: usize,
    model: &dyn DelayModel,
    lim: &BuildLimits,
) -> (Node, bool) {
    let (s, w0) = v.above(model);
    let d = manhattan(it.sink.at, at);
    let wire = model.wire();
    let e = wire.elmore(d, s.cap);
    let load = s.cap + wire.cap(d);
    let wel = w0 + e;
    let (c, fits) = if stage_fits(model, lim, c, load, wel) {
        (c, true)
    } else {
        fastest_cell(model, lim, load, wel)
    };
    (
        Node {
            arc: Trr::point(at),
            below: crate::merge::Side {
                tmax: s.tmax + e,
                tmin: s.tmin + e,
                cap: load,
            },
            w: wel,
            kids: [NONE, NONE],
            e: [d, 0],
            sink: NONE,
            cell: u16::try_from(c).unwrap_or(NO_CELL),
            in_slew: f64::NAN,
            stage: Stage::Line,
        },
        fits,
    )
}

/// The cell with the least delay at `load_ff` among those that keep the limits (ties: the
/// smaller), else the strongest; the flag says whether it keeps them.
pub(crate) fn fastest_cell(
    m: &dyn DelayModel,
    lim: &BuildLimits,
    load_ff: f64,
    wire_ps: f64,
) -> (usize, bool) {
    let n = m.cells().len();
    (0..n)
        .filter(|&i| stage_fits(m, lim, i, load_ff, wire_ps))
        .map(|i| (m.delay(i, load_ff), i))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map_or((n.saturating_sub(1), false), |(_, i)| (i, true))
}

impl TreeBuilder for LevelCluster {
    fn name(&self) -> &'static str {
        "level_cluster"
    }

    #[allow(clippy::too_many_lines, reason = "the steps of one level, in order")]
    fn build(
        &self,
        input: &TreeInput<'_>,
        model: &dyn DelayModel,
        lim: &BuildLimits,
        job: &Job,
    ) -> Result<Built, Diagnostic> {
        let mut out = Built {
            nodes: vec![BuiltNode {
                kind: NodeKind::Root,
                parent: NONE,
                at: input.root,
                wire_dbu: 0,
                detour_dbu: 0,
                stage: Stage::Cluster,
            }],
            ..Built::default()
        };
        if input.sinks.is_empty() || model.cells().is_empty() {
            return Ok(out);
        }
        let cx = Cx { model, lim, job };
        let mut nodes: Vec<Node> = Vec::with_capacity(2 * input.sinks.len());
        let mut items: Vec<Item> = Vec::new();
        // Gates wait for their level, by offset (ties by index). A gate input that joins a
        // level behind its latest gets a delay stage of its own, the weakest cell that drives a
        // buffer input: the gate's delay is read at the slew of such a stage (a gate input in
        // a cluster would see the cluster's slew, up to the limit, and a slower gate), and a
        // stage with a buffer of its own takes the parts of a stage that balance its level
        // (a smaller or larger cell, a stem). Its offset is then that above the stage. A gate
        // input that is the slowest branch (the single node at the top was padded toward it)
        // joins bare: a stage there would add to the latency.
        let top = model.assumed_slew();
        let (dc, _) = pick_cell(
            model,
            lim,
            model.cells()[model.cells().len() - 1].in_cap_ff,
            0.0,
        );
        let own_stage = input.sinks.len() > 1;
        let mut gates: Vec<(f64, f64, u32)> = Vec::new();
        for (s, k) in input.sinks.iter().enumerate() {
            let s = id(s)?;
            let i = id(nodes.len())?;
            nodes.push(Node::leaf(s, Trr::point(k.at), k.cap_ff, k.offset_ps));
            if k.direct {
                let v = &nodes[i as usize];
                let o = if own_stage {
                    pad_arrival(v, 1, dc, NO_CELL, 0, top, model, lim).unwrap_or(k.offset_ps)
                } else {
                    k.offset_ps
                };
                gates.push((o, k.offset_ps, i));
            } else {
                items.push(Item { node: i, sink: *k });
            }
        }
        gates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
        let mut gates = std::collections::VecDeque::from(gates);
        let mut level = 0u32;
        // The last level gathered its nodes with repeaters, and the top is the one cluster of
        // them with no buffer of its own.
        let mut gathered = false;
        let mut fan_out_top = false;
        // The offset of a gate that the single node at the top was padded toward: that gate
        // joins on the next pass, even where the padding falls short of it.
        let mut join_to = f64::NEG_INFINITY;
        loop {
            job.check()?;
            // The gates whose offset this level reaches (with gate stages) or is closest to.
            let t = items
                .iter()
                .map(|x| x.sink.offset_ps)
                .fold(f64::NEG_INFINITY, f64::max);
            let joined = items.len();
            while let Some(&(o, o_bare, g)) = gates.front() {
                // A gate waits for the first level that reaches its offset: joined earlier, it
                // would be the latest of the level and leave the other nodes behind it.
                let staged = o <= t + PAD_TOL_PS;
                if items.is_empty() || staged || o_bare <= t.max(join_to) + PAD_TOL_PS {
                    let v = nodes[g as usize];
                    let at = input.sinks[v.sink as usize].at;
                    let bare = Item {
                        node: g,
                        sink: Sink {
                            at,
                            cap_ff: v.below.cap,
                            pin: None,
                            offset_ps: v.below.tmax,
                            direct: true,
                        },
                    };
                    let item = match pad_arrival(&v, 1, dc, NO_CELL, 0, top, model, lim) {
                        Some(arrival) if own_stage && staged => {
                            let pad = Pad {
                                k: 1,
                                cell: dc,
                                own: NO_CELL,
                                stem: 0,
                                arrival,
                            };
                            let (_, chain) = pad_chain(&v, at, at, pad, top, model);
                            append_chain(&mut nodes, &bare, chain, at, model)?
                        }
                        _ => bare,
                    };
                    items.push(item);
                    gates.pop_front();
                } else {
                    break;
                }
            }
            // The gates that joined behind the level get its delay stages before it is
            // clustered: a cluster holds what it gets, and no merge above can make up a stage
            // between two of its inputs.
            if joined > 0 && joined < items.len() {
                balance_level(
                    &mut nodes,
                    &mut items,
                    0,
                    None,
                    model,
                    lim,
                    &mut out.stem_dbu,
                )?;
            }
            if items.len() == 1 {
                let only = items[0];
                if gates.is_empty() && (nodes[only.node as usize].cell != NO_CELL || fan_out_top) {
                    break;
                }
                // A gate input alone at the top of a gated clock needs no buffer of its own:
                // the repeaters and the root buffer drive the wire to its pin, where the
                // strongest cell drives its load at all. A lone flop or macro pin keeps its
                // buffer.
                if gates.is_empty()
                    && only.sink.direct
                    && nodes[only.node as usize].kids[0] == NONE
                    && drivable(&nodes[only.node as usize], model, lim)
                {
                    break;
                }
                // A single node with its buffer that waits for a gate is padded toward the
                // offset of the gate in one go and the gate joins it on the next pass. The
                // gate is the slowest branch and takes no delay; what the padding falls short
                // of is left to the tuning, which slows the faster branch.
                if let Some(&(_, o, _)) = gates.front()
                    && nodes[only.node as usize].cell != NO_CELL
                {
                    balance_level(
                        &mut nodes,
                        &mut items,
                        0,
                        Some(o),
                        model,
                        lim,
                        &mut out.stem_dbu,
                    )?;
                    join_to = o;
                    level += 1;
                    if level as usize > MAX_DELAY_LEVELS + 64 {
                        return Err(Diagnostic::new(INTERNAL, "the level builder does not end"));
                    }
                    continue;
                }
                // A single node waits for a gate, or needs its root buffer: it gets a buffer.
                let v = nodes[only.node as usize];
                let (cell, fits) = if v.cell == NO_CELL {
                    pick_cell(model, lim, v.below.cap, v.w)
                } else {
                    (0, true)
                };
                out.over_limit += u32::from(!fits);
                let cell = u16::try_from(cell).unwrap_or(NO_CELL);
                let wrapped = if v.cell == NO_CELL {
                    nodes[only.node as usize].cell = cell;
                    nodes[only.node as usize].stage = Stage::Delay;
                    only.node
                } else {
                    let (s, _) = v.above(model);
                    let w = id(nodes.len())?;
                    nodes.push(Node {
                        arc: v.arc,
                        below: s,
                        w: 0.0,
                        kids: [only.node, NONE],
                        e: [0, 0],
                        sink: NONE,
                        cell,
                        in_slew: f64::NAN,
                        stage: Stage::Delay,
                    });
                    w
                };
                let at = only.sink.at;
                items[0] = fix(&mut nodes, wrapped, at, model);
                level += 1;
                if level as usize > MAX_DELAY_LEVELS + 64 {
                    return Err(Diagnostic::new(INTERNAL, "the level builder does not end"));
                }
                continue;
            }
            let sinks: Vec<Sink> = items.iter().map(|x| x.sink).collect();
            let all: Vec<u32> = (0..id(sinks.len())?).collect();
            // The diameter bounds the leaf clusters only: the buffers of a level above are as
            // far apart as their clusters.
            let upper = BuildLimits {
                cluster_diameter_dbu: i64::MAX,
                ..*lim
            };
            let cxl = Cx {
                model,
                lim: if level == 0 { lim } else { &upper },
                job,
            };
            let mut cl = clusters(&sinks, all.clone(), &cxl)?;
            // Sinks farther apart than the diameter leave clusters of one sink, each with a
            // buffer that only adds a stage. When the diameter leaves fewer than two sinks per
            // cluster, the leaf level is cut by the electrical limits alone, as the levels
            // above it are.
            if level == 0 && 2 * cl.len() > items.len() && lim.cluster_diameter_dbu < i64::MAX {
                cl = clusters(
                    &sinks,
                    all,
                    &Cx {
                        model,
                        lim: &upper,
                        job,
                    },
                )?;
            }
            if level == 0 {
                out.clusters = u32::try_from(cl.len()).unwrap_or(u32::MAX);
            }
            let center = centroid(items.iter().map(|x| x.sink.at));
            let reach = stage_reach(model, lim);
            let targets = if (level > 0 || cl.len() >= items.len())
                && reach > 0
                && lim.cluster_size > 1
                && items.iter().any(|x| manhattan(x.sink.at, center) > 0)
                && (level as usize) < MAX_DELAY_LEVELS
            {
                gather_targets(&sinks, cl.len(), center, reach, model, lim)?
            } else {
                None
            };
            if let Some(targets) = targets {
                // Little or no reduction: the nodes are too far apart for one stage to drive
                // many of them. Each gets a repeater toward the centre of its group, so the
                // next level drives the group from one point, and all of them stay on one
                // level.
                let mut over = 0;
                items =
                    repeaters_toward(&mut nodes, &items, &targets, reach, model, lim, &mut over)?;
                out.over_limit += over;
                balance_level(
                    &mut nodes,
                    &mut items,
                    0,
                    None,
                    model,
                    lim,
                    &mut out.stem_dbu,
                )?;
                level += 1;
                gathered = true;
                continue;
            }
            let after_gather = std::mem::take(&mut gathered);
            if cl.len() >= items.len() {
                // No reduction: the rest is merged pair by pair with buffers per merge.
                let mut active: Vec<u32> = items.iter().map(|x| x.node).collect();
                active.sort_unstable();
                for (_, _, g) in gates.drain(..) {
                    active.push(g);
                }
                active.sort_unstable();
                let mut over = 0;
                let top = greedy(&mut nodes, active, &cx, true, &mut over)?;
                out.over_limit += over;
                let v = nodes[top as usize];
                if v.cell == NO_CELL {
                    let (c, fits) = pick_cell(model, lim, v.below.cap, v.w);
                    out.over_limit += u32::from(!fits);
                    nodes[top as usize].cell = u16::try_from(c).unwrap_or(NO_CELL);
                }
                items = vec![Item {
                    node: top,
                    sink: Sink {
                        at: input.root,
                        cap_ff: 0.0,
                        pin: None,
                        offset_ps: 0.0,
                        direct: false,
                    },
                }];
                break;
            }
            let cells = level_cells(&cl, model, lim);
            let last = cl.len() == 1 && gates.is_empty();
            let mut next = Vec::with_capacity(cl.len());
            for (c, (cell, fits)) in cl.into_iter().zip(cells) {
                out.over_limit += u32::from(!fits);
                // Local IDs to arena IDs: a leaf is the item it stands for.
                let mut map = vec![NONE; c.nodes.len()];
                let mut pts = Vec::new();
                let mut members = Vec::new();
                for (li, v) in c.nodes.iter().enumerate() {
                    if v.kids[0] == NONE {
                        let it = items[v.sink as usize];
                        map[li] = it.node;
                        pts.push(it.sink.at);
                        members.push(it.node);
                    } else {
                        let mut g = *v;
                        for k in &mut g.kids {
                            if *k != NONE {
                                *k = map[*k as usize];
                            }
                        }
                        map[li] = id(nodes.len())?;
                        nodes.push(g);
                    }
                }
                let mut root = map[c.root as usize];
                // A cluster of one item that already has its buffer gets a buffer of this
                // level above it, so every sink sees the same number of buffers.
                if c.nodes.len() == 1 && nodes[root as usize].cell != NO_CELL {
                    // The node's buffer sees the output slew of the new one.
                    let pin = model.cells()[usize::from(nodes[root as usize].cell)].in_cap_ff;
                    let c16 = usize::from(cell);
                    if c16 < model.cells().len() {
                        nodes[root as usize].in_slew =
                            model.slew_at(c16, pin, model.assumed_slew());
                    }
                    let v = nodes[root as usize];
                    let (s, _) = v.above(model);
                    let w = id(nodes.len())?;
                    nodes.push(Node {
                        arc: v.arc,
                        below: s,
                        w: 0.0,
                        kids: [root, NONE],
                        e: [0, 0],
                        sink: NONE,
                        cell,
                        in_slew: f64::NAN,
                        stage: Stage::Delay,
                    });
                    root = w;
                } else if after_gather
                    && last
                    && c.nodes.len() > 1
                    && drivable(&nodes[root as usize], model, lim)
                    && pts.windows(2).all(|w| w[0] == w[1])
                    && members.iter().all(|&m| nodes[m as usize].cell != NO_CELL)
                {
                    // The repeaters of a gather meet at one point and the whole level is this
                    // one cluster: the stage above (a repeater of the way to the root, or the
                    // root buffer) drives their inputs, so the cluster needs no buffer of its
                    // own, which would only fan out to them.
                    nodes[root as usize].cell = NO_CELL;
                    fan_out_top = true;
                } else {
                    nodes[root as usize].cell = cell;
                }
                let at = nodes[root as usize].arc.nearest(centroid(pts.into_iter()));
                next.push(fix(&mut nodes, root, at, model));
            }
            items = next;
            balance_level(
                &mut nodes,
                &mut items,
                0,
                None,
                model,
                lim,
                &mut out.stem_dbu,
            )?;
            level += 1;
        }
        // The way from the top to the root pin is a repeated line: the stages of the cell and
        // spacing with the least delay per length (`best_line`), in equal segments, the first
        // short enough for the load the top shows; the buffer at a clock source is the fastest
        // cell that drives its segment within the limits (at a gate output the first, so the
        // gate drives the least input).
        let mut head = items[0];
        head.sink.at = nodes[head.node as usize].arc.nearest(input.root);
        let mut over = 0;
        let d = manhattan(head.sink.at, input.root);
        let line = best_line(model, lim);
        let (s0, w0) = nodes[head.node as usize].above(model);
        let segments = line.and_then(|(c, spacing)| {
            let first = stage_reach_cell(model, lim, c, s0.cap, w0);
            if spacing <= 0 || first <= 0 {
                return None;
            }
            let mut n = (d + spacing - 1) / spacing;
            n = n.max(1);
            let most = i64::try_from(MAX_DELAY_LEVELS).unwrap_or(i64::MAX);
            while d.div_euclid(n) > first && n < most {
                n += 1;
            }
            Some((c, n))
        });
        if let Some((c, n)) = segments {
            let from = head.sink.at;
            for k in 1..n {
                let at = step_toward(from, input.root, d * k / n);
                let (n0, fits) = line_node(&nodes[head.node as usize], &head, at, c, model, lim);
                over += u32::from(!fits);
                head = append_chain(&mut nodes, &head, vec![n0], at, model)?;
                nodes[head.node as usize].stage = Stage::Line;
            }
        }
        out.over_limit += over;
        let top = root_buffer(
            &mut nodes,
            head.node,
            input.root,
            model,
            lim,
            !input.gate_root,
            &mut out,
        )?;
        embed(&nodes, top, input.root, &mut out.nodes);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::Side;
    use crate::model::{CellModel, Linear, WireRc};

    fn cell(d0: f64, r: f64) -> CellModel {
        CellModel {
            name: String::new(),
            in_cap_ff: 1.0,
            in_pin: None,
            d0_ps: d0,
            r_kohm: r,
            s0_ps: 0.0,
            rs_kohm: 0.0,
            max_cap_ff: 1.0e6,
            area_um2: 1.0,
            width_dbu: 0,
        }
    }

    fn cluster(cap: f64) -> Cluster {
        let mut n = Node::leaf(0, Trr::point(Point::default()), cap, 0.0);
        n.below = Side {
            tmax: 0.0,
            tmin: 0.0,
            cap,
        };
        Cluster {
            nodes: vec![n],
            root: 0,
            fits: true,
        }
    }

    fn two_cells() -> (Linear, BuildLimits) {
        let mut wide = cell(100.0, 0.1);
        wide.area_um2 = 4.0;
        let m = Linear {
            wire: WireRc { r: 0.0, c: 0.0 },
            cells: vec![cell(40.0, 2.0), wide],
            slew_k: 1.0,
        };
        let lim = BuildLimits {
            max_slew_ps: 1.0e9,
            share: 1.0,
            skew_bound_ps: 0.0,
            cluster_size: 32,
            cluster_diameter_dbu: 1,
            max_detour_dbu: 0,
        };
        (m, lim)
    }

    /// Cell 0 is `40 + 2 C` (area 1), cell 1 is `100 + 0.1 C` (area 4). The heavy cluster
    /// (100 fF) is fastest with cell 1 (110 ps against 240 ps), the light one (5 fF) with cell 0
    /// (50 ps against 100.5 ps). The target is 110 ps; the light cluster is closer to it with
    /// cell 1, but cell 1 is wider and slower there, so it keeps cell 0 and arrives at 50 ps.
    #[test]
    fn the_cells_of_a_level_equalise_its_delays_with_useful_cells() {
        let (m, lim) = two_cells();
        assert!(useful(&m, &lim, 1, 100.0, 0.0));
        assert!(!useful(&m, &lim, 1, 5.0, 0.0));
        assert!(useful(&m, &lim, 0, 5.0, 0.0));
        let cells = level_cells(&[cluster(100.0), cluster(5.0)], &m, &lim);
        assert_eq!(cells, [(1, true), (0, true)]);
        assert!((m.delay(0, 5.0) - 50.0).abs() < 1e-9);
    }

    /// The ways of a node of 1 fF to a repeater at its own point: the small cell drives 1 fF in
    /// 42 ps and the wide one in 100.1 ps, so neither the delay stage nor the repeater takes the
    /// wide cell; a later arrival comes from a delay stage of the small cell (84 ps).
    #[test]
    fn a_delay_stage_takes_the_small_cell() {
        let (m, lim) = two_cells();
        let v = Node::leaf(0, Trr::point(Point::default()), 1.0, 0.0);
        let got: Vec<(Option<usize>, usize, f64)> = ways(&v, 0, &m, &lim)
            .iter()
            .map(|w| (w.delay, w.cell, w.arrival))
            .collect();
        assert_eq!(got, [(None, 0, 42.0), (Some(0), 0, 84.0)]);
    }

    /// Three delay stages of the small cell (1000 units wide) in front of a sink of 1 fF, with
    /// 0.001 fF of wire per unit: the stages stand side by side along the stem, each the width
    /// of the cell beyond the one it drives, and each link carries that wire. The lowest stage
    /// drives the sink at its own point in 42 ps, each other one a pin and 1000 units of wire
    /// (2 fF) in 44 ps: 130 ps, where stages at one point would give 126 ps.
    #[test]
    fn stacked_delay_stages_stand_a_cell_width_apart_with_its_wire() {
        let (mut m, lim) = two_cells();
        m.wire = WireRc { r: 0.0, c: 0.001 };
        m.cells[0].width_dbu = 1000;
        let v = Node::leaf(0, Trr::point(Point::default()), 1.0, 0.0);
        let (pad, _) = plan_pad(&v, 130.0, 0, 0.0, &m, &lim, PadAim::NEAR);
        assert_eq!((pad.k, pad.cell, pad.stem), (3, 0, 0));
        assert!((pad.arrival - 130.0).abs() < 1e-9, "{}", pad.arrival);
        let toward = Point { x: 10_000, y: 0 };
        let (_, chain) = pad_chain(&v, Point::default(), toward, pad, 0.0, &m);
        let at: Vec<(i32, i32)> = chain
            .iter()
            .map(|n| {
                let p = n.arc.nearest(Point::default());
                (p.x, p.y)
            })
            .collect();
        assert_eq!(at, [(0, 0), (1000, 0), (2000, 0)]);
        assert_eq!(chain[1].e, [1000, 0]);
        assert!(
            (chain[1].below.cap - 2.0).abs() < 1e-9,
            "{}",
            chain[1].below.cap
        );
        assert!(
            (chain[2].below.cap - 2.0).abs() < 1e-9,
            "{}",
            chain[2].below.cap
        );
    }

    /// A padding that rounds down never arrives past its target: with no stem a node of 1 fF
    /// arrives at 42 ps bare and at 84 ps behind one delay stage, so a target of 83.7 ps is met
    /// by the stage where the aim of the builders (0.5 ps either side) takes it and passes the
    /// target by 0.3 ps, and by nothing but the bare node where the padding rounds down. A
    /// target past the stage is met by it either way.
    #[test]
    fn a_padding_that_rounds_down_never_passes_its_target() {
        let (m, lim) = two_cells();
        let v = Node::leaf(0, Trr::point(Point::default()), 1.0, 0.0);
        let down = PadAim {
            tol: 0.5,
            down: true,
        };
        let (near, _) = plan_pad(&v, 83.7, 0, 0.0, &m, &lim, PadAim::NEAR);
        assert_eq!(near.arrival, 84.0);
        let (low, _) = plan_pad(&v, 83.7, 0, 0.0, &m, &lim, down);
        assert_eq!(low.arrival, 42.0);
        for target in [84.0, 90.0, 120.0] {
            let (pad, _) = plan_pad(&v, target, 0, 0.0, &m, &lim, down);
            assert!(
                pad.arrival <= target && pad.arrival >= 84.0,
                "{target}: {pad:?}"
            );
        }
    }

    /// A chain whose stem has no direction (the node at the point it points to) goes along x one
    /// way: three stages 1000 units wide at 0, 1000 and 2000, not back and forth over two points.
    #[test]
    fn a_chain_without_a_direction_goes_one_way() {
        let (mut m, lim) = two_cells();
        m.wire = WireRc { r: 0.0, c: 0.001 };
        m.cells[0].width_dbu = 1000;
        let v = Node::leaf(0, Trr::point(Point::default()), 1.0, 0.0);
        let (pad, _) = plan_pad(&v, 130.0, 0, 0.0, &m, &lim, PadAim::NEAR);
        assert_eq!(pad.k, 3);
        let (_, chain) = pad_chain(&v, Point::default(), Point::default(), pad, 0.0, &m);
        let at: Vec<(i32, i32)> = chain
            .iter()
            .map(|n| {
                let p = n.arc.nearest(Point::default());
                (p.x, p.y)
            })
            .collect();
        assert_eq!(at, [(0, 0), (1000, 0), (2000, 0)]);
    }

    /// Two cells on a wire of 0.01 fF per unit and no resistance, slew limit 200 ps: the small
    /// cell (`40 + 2 C`, slew `2 C`) drives up to 9 900 units and gets 240 ps there, 0.024 ps
    /// per unit; the wide one (`100 + 0.1 C`, slew `0.1 C`) drives 199 900 units in 300 ps,
    /// 0.0015 ps per unit. The line takes the wide cell at its longest spacing.
    fn line_cells() -> (Linear, BuildLimits) {
        let mut small = cell(40.0, 2.0);
        small.rs_kohm = 2.0;
        let mut wide = cell(100.0, 0.1);
        wide.rs_kohm = 0.1;
        wide.area_um2 = 4.0;
        let m = Linear {
            wire: WireRc { r: 0.0, c: 0.01 },
            cells: vec![small, wide],
            slew_k: 1.0,
        };
        let lim = BuildLimits {
            max_slew_ps: 200.0,
            share: 1.0,
            skew_bound_ps: 0.0,
            cluster_size: 32,
            cluster_diameter_dbu: i64::MAX,
            max_detour_dbu: 0,
        };
        (m, lim)
    }

    #[test]
    fn the_line_takes_the_least_delay_per_length() {
        let (m, lim) = line_cells();
        assert_eq!(best_line(&m, &lim), Some((1, 199_900)));
    }

    /// One flop 500 000 units from the root: its buffer, then the line in three equal
    /// segments of the wide cell (two repeaters and the buffer at the pin), not two hops of the
    /// longest reach and a short third one.
    #[test]
    fn the_way_to_the_root_is_a_line_of_equal_segments() {
        let (m, lim) = line_cells();
        let sinks = [Sink {
            at: Point::default(),
            cap_ff: 1.0,
            pin: None,
            offset_ps: 0.0,
            direct: false,
        }];
        let b = LevelCluster
            .build(
                &TreeInput {
                    root: Point { x: 500_000, y: 0 },
                    sinks: &sinks,
                    gate_root: false,
                },
                &m,
                &lim,
                &Job::new(None),
            )
            .unwrap();
        // From the root down: the buffer at the pin and the two repeaters, each a third of the
        // way, all of the wide cell.
        let line: Vec<(NodeKind, i64)> =
            b.nodes[1..4].iter().map(|v| (v.kind, v.wire_dbu)).collect();
        assert_eq!(
            line,
            [
                (NodeKind::Buffer(1), 0),
                (NodeKind::Buffer(1), 166_667),
                (NodeKind::Buffer(1), 166_667),
            ]
        );
        assert_eq!(b.over_limit, 0);
    }

    /// A flop and a gate input whose tree below is 500 ps late: the gate input is the slowest
    /// branch, so the flop waits for it and the gate input takes no delay stage: every buffer
    /// above it also drives the flop.
    #[test]
    fn the_slowest_gate_input_takes_no_delay_stage() {
        let (m, mut lim) = two_cells();
        lim.cluster_diameter_dbu = i64::MAX;
        let sinks = [
            Sink {
                at: Point::default(),
                cap_ff: 1.0,
                pin: None,
                offset_ps: 0.0,
                direct: false,
            },
            Sink {
                at: Point { x: 1_000, y: 0 },
                cap_ff: 1.0,
                pin: None,
                offset_ps: 500.0,
                direct: true,
            },
        ];
        let b = LevelCluster
            .build(
                &TreeInput {
                    root: Point { x: 500, y: 0 },
                    sinks: &sinks,
                    gate_root: false,
                },
                &m,
                &lim,
                &Job::new(None),
            )
            .unwrap();
        let below = |i: usize, k: u32| {
            let mut at = b
                .nodes
                .iter()
                .position(|n| n.kind == NodeKind::Sink(k))
                .unwrap();
            while at != 0 {
                if at == i {
                    return true;
                }
                at = b.nodes[at].parent as usize;
            }
            false
        };
        let gate = b
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Sink(1))
            .unwrap();
        let mut at = b.nodes[gate].parent as usize;
        while at != 0 {
            if matches!(b.nodes[at].kind, NodeKind::Buffer(_)) {
                assert!(below(at, 0), "buffer {at} drives the gate input alone");
            }
            at = b.nodes[at].parent as usize;
        }
    }
}
