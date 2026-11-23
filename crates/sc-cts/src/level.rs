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
//!   level); the way to the root pin gets repeaters the same way. The repeaters of a level take
//!   the ways (cell, and a delay stage at the node or not) that equalise their arrivals.
//! - **Gates.** A gate input (a sink with the latency of the tree below it as offset) joins the
//!   level whose latest delay is the closest to its offset. With
//!   [`BuildLimits::gate_stages`] it joins the first level whose latest delay reaches its
//!   offset and gets the delay stages of that level before the level is clustered: a cluster
//!   holds the inputs it gets, and no merge above it can make up a stage between them. While a
//!   single node is left and a gate still waits for a later level, that node gets a delay
//!   buffer (the weakest cell).
//! - **Fan-out top.** When the last gather leaves its repeaters at one point and the whole level
//!   is one cluster of them, the cluster gets no buffer: the stage above drives their inputs.
//! - **Lone input.** A bare input that is the whole tree (a gate input at the top of a gated
//!   clock) gets no buffer of its own: the chain from the root drives it, so the clock reaches a
//!   far gate in the fewest stages.
//! - **No progress.** A level that neither clusters nor moves (no wire within the limits, or
//!   past [`MAX_DELAY_LEVELS`] levels) is merged by greedy DME with buffering per merge
//!   ([`crate::dme::greedy`]); the stages that still break a limit are counted.
//!
//! Each level's clusters are built in parallel and kept in bisection order; the result is the
//! same at any thread count. The arena is sized by the tree's own sinks.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_kernel::Job;

use crate::build::{Built, BuiltNode, NodeKind, Sink, TreeBuilder, TreeInput, embed, root_buffer};
use crate::cluster::{Cluster, clusters};
use crate::codes::INTERNAL;
use crate::dme::{Cx, NO_CELL, NONE, Node, greedy};
use crate::geom::{Trr, manhattan};
use crate::model::{BuildLimits, DelayModel, pick_cell, stage_fits};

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
/// and, with `useful_cells` of the limits, is faster there than every smaller cell that keeps
/// them. A wide cell is taken for its
/// drive, never for its delay: at a light load the widest cell is the slowest, and a stage that
/// should arrive later gets delay stages of the smallest cell instead ([`balance_level`]). This
/// is the pruning of inferior options of buffer insertion: an option with more area and no less
/// delay than another is dropped \[@lillis96\]. A wide cell also needs a wide free gap in a row,
/// which a placed design has few of.
fn useful(m: &dyn DelayModel, lim: &BuildLimits, i: usize, load_ff: f64, wire_ps: f64) -> bool {
    if !stage_fits(m, lim, i, load_ff, wire_ps) {
        return false;
    }
    if !lim.useful_cells {
        return true;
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
            offset_ps: s.tmax,
            direct: false,
        },
    }
}

/// The longest wire in database units to the input of the strongest cell that the strongest
/// cell drives within the limits; 0 when there is none.
fn stage_reach(m: &dyn DelayModel, lim: &BuildLimits) -> i64 {
    let n = m.cells().len();
    if n == 0 {
        return 0;
    }
    stage_reach_for(m, lim, m.cells()[n - 1].in_cap_ff, 0.0)
}

/// The longest wire in database units to a load of `load` fF behind `w0` ps of wire delay that
/// the strongest cell drives within the limits; 0 when there is none.
fn stage_reach_for(m: &dyn DelayModel, lim: &BuildLimits, load: f64, w0: f64) -> i64 {
    let n = m.cells().len();
    if n == 0 {
        return 0;
    }
    let i = n - 1;
    let wire = m.wire();
    let fits = |l: i64| stage_fits(m, lim, i, load + wire.cap(l), w0 + wire.elmore(l, load));
    if !fits(0) {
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

/// The repeater for the node `v` of `it` at most `reach` from it on the way to `center`,
/// driving its wire; its child is set when it is appended. The flag is whether its cell keeps the
/// limits.
fn repeater_node(
    v: &Node,
    it: &Item,
    center: Point,
    reach: i64,
    model: &dyn DelayModel,
    lim: &BuildLimits,
) -> (Node, bool) {
    let (s, w0) = v.above(model);
    let at = step_toward(it.sink.at, center, reach);
    let d = manhattan(it.sink.at, at);
    let wire = model.wire();
    let e = wire.elmore(d, s.cap);
    let load = s.cap + wire.cap(d);
    let wel = w0 + e;
    let (c, fits) = pick_cell(model, lim, load, wel);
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
        },
        fits,
    )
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
    });
    chain
}

/// Every node of a level gets a repeater on the way to its target, at most `reach` from it.
/// The arrivals at the repeaters are equalised as [`level_cells`] does for clusters, with a
/// delay stage at the node as a further choice: the target is the latest arrival that the
/// slowest node reaches with its fastest way, and each node takes the way closest to it (ties:
/// no delay stage, then the weaker cells). A node with no way within the limits gets the
/// strongest cell alone (counted). The ways are planned in parallel (`sc_kernel::try_map`, one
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
    let planned = sc_kernel::try_map(items, |k, it| {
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

/// Delay buffers of the weakest cell on the nodes of a level from index `from` on that are
/// behind the latest of the whole level by at least three quarters of the delay of such a
/// stage, so the spread of a level stays below that whatever the wire of its clusters. The
/// share is measured on the design page; half a stage overshoots, because the weaker input also
/// changes the merge above. The chain sits at the point of the node. The first cell that keeps
/// the limits drives each stage (the weakest in practice: the load is one buffer input). The
/// chains are planned in parallel, one task per node, and appended in node order.
fn balance_level(
    nodes: &mut Vec<Node>,
    items: &mut [Item],
    from: usize,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    over: &mut u32,
) -> Result<(), Diagnostic> {
    let latest = items
        .iter()
        .map(|x| x.sink.offset_ps)
        .fold(f64::NEG_INFINITY, f64::max);
    let arena: &[Node] = nodes;
    let start = from.min(items.len());
    let items = &mut items[start..];
    // The chain of each node, planned in parallel: each stage drives the one below it.
    let planned = sc_kernel::try_map(items, |_, it| {
        let mut chain: Vec<Node> = Vec::new();
        let mut misses = 0u32;
        let mut v = arena[it.node as usize];
        for _ in 0..MAX_DELAY_LEVELS {
            let (s, _) = v.above(model);
            let (c, fits) = pick_cell(model, lim, s.cap, 0.0);
            let added = model.delay(c, s.cap);
            // A model without a positive delay has nothing to add.
            if added <= 0.0 || latest - s.tmax < 0.75 * added {
                break;
            }
            misses += u32::from(!fits);
            v = Node {
                arc: v.arc,
                below: s,
                w: 0.0,
                kids: [NONE, NONE],
                e: [0, 0],
                sink: NONE,
                cell: u16::try_from(c).unwrap_or(NO_CELL),
            };
            chain.push(v);
        }
        Ok((chain, misses))
    })?;
    for (it, (chain, misses)) in items.iter_mut().zip(planned) {
        *over += misses;
        let at = it.sink.at;
        *it = append_chain(nodes, it, chain, at, model)?;
    }
    Ok(())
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
            }],
            ..Built::default()
        };
        if input.sinks.is_empty() || model.cells().is_empty() {
            return Ok(out);
        }
        let cx = Cx { model, lim, job };
        let mut nodes: Vec<Node> = Vec::with_capacity(2 * input.sinks.len());
        let mut items: Vec<Item> = Vec::new();
        // Gates wait for their level, by offset (ties by index).
        let mut gates: Vec<u32> = Vec::new();
        for (s, k) in input.sinks.iter().enumerate() {
            let s = id(s)?;
            let i = id(nodes.len())?;
            nodes.push(Node::leaf(s, Trr::point(k.at), k.cap_ff, k.offset_ps));
            if k.direct {
                gates.push(i);
            } else {
                items.push(Item { node: i, sink: *k });
            }
        }
        gates.sort_by(|&a, &b| {
            nodes[a as usize]
                .below
                .tmax
                .total_cmp(&nodes[b as usize].below.tmax)
                .then(a.cmp(&b))
        });
        let mut gates = std::collections::VecDeque::from(gates);
        let mut level = 0u32;
        let mut step = 0.0f64;
        // The last level gathered its nodes with repeaters, and the top is the one cluster of
        // them with no buffer of its own.
        let mut gathered = false;
        let mut fan_out_top = false;
        loop {
            job.check()?;
            // The gates whose offset this level reaches (with gate stages) or is closest to.
            let t = items
                .iter()
                .map(|x| x.sink.offset_ps)
                .fold(f64::NEG_INFINITY, f64::max);
            let joined = items.len();
            while let Some(&g) = gates.front() {
                let o = nodes[g as usize].below.tmax;
                // With gate stages a gate waits for the first level that reaches its offset:
                // joined earlier, it would be the latest of the level and leave the other
                // nodes behind it.
                let reach = if lim.gate_stages { t } else { t + step / 2.0 };
                if items.is_empty() || o <= reach {
                    let v = nodes[g as usize];
                    items.push(Item {
                        node: g,
                        sink: Sink {
                            at: input.sinks[v.sink as usize].at,
                            cap_ff: v.below.cap,
                            offset_ps: o,
                            direct: true,
                        },
                    });
                    gates.pop_front();
                } else {
                    break;
                }
            }
            // The gates that joined behind the level get its delay stages before it is
            // clustered: a cluster holds what it gets, and no merge above can make up a stage
            // between two of its inputs.
            if lim.gate_stages && joined > 0 && joined < items.len() {
                balance_level(
                    &mut nodes,
                    &mut items,
                    joined,
                    model,
                    lim,
                    &mut out.over_limit,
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
                    });
                    w
                };
                let at = only.sink.at;
                let before = only.sink.offset_ps;
                items[0] = fix(&mut nodes, wrapped, at, model);
                step = items[0].sink.offset_ps - before;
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
            let cl = clusters(&sinks, all, &cxl)?;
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
                balance_level(&mut nodes, &mut items, 0, model, lim, &mut out.over_limit)?;
                let t2 = items
                    .iter()
                    .map(|x| x.sink.offset_ps)
                    .fold(f64::NEG_INFINITY, f64::max);
                step = t2 - t.max(0.0);
                level += 1;
                gathered = true;
                continue;
            }
            let after_gather = std::mem::take(&mut gathered);
            if cl.len() >= items.len() {
                // No reduction: the rest is merged pair by pair with buffers per merge.
                let mut active: Vec<u32> = items.iter().map(|x| x.node).collect();
                active.sort_unstable();
                for g in gates.drain(..) {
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
                        offset_ps: 0.0,
                        direct: false,
                    },
                }];
                break;
            }
            let cells = level_cells(&cl, model, lim);
            let last = cl.len() == 1 && gates.is_empty();
            let before = t;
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
            balance_level(&mut nodes, &mut items, 0, model, lim, &mut out.over_limit)?;
            let t2 = items
                .iter()
                .map(|x| x.sink.offset_ps)
                .fold(f64::NEG_INFINITY, f64::max);
            step = t2 - before.max(0.0);
            level += 1;
        }
        // A top far from the root pin: repeaters on the way, so the buffer at the pin keeps the
        // limits.
        let mut head = items[0];
        head.sink.at = nodes[head.node as usize].arc.nearest(input.root);
        let reach = stage_reach(model, lim);
        let mut over = 0;
        let mut guard = 0;
        // The first stage above the head drives the inputs it holds, not one buffer input: its
        // reach is shorter, and the test of the loop and the first hop use it.
        let first = {
            let (s, w0) = nodes[head.node as usize].above(model);
            reach.min(stage_reach_for(model, lim, s.cap, w0))
        };
        while reach > 0
            && manhattan(head.sink.at, input.root) > if guard == 0 { first } else { reach }
            && guard < MAX_DELAY_LEVELS
        {
            let (n, fits) = repeater_node(
                &nodes[head.node as usize],
                &head,
                input.root,
                if guard == 0 { first } else { reach },
                model,
                lim,
            );
            over += u32::from(!fits);
            let at = n.arc.nearest(head.sink.at);
            head = append_chain(&mut nodes, &head, vec![n], at, model)?;
            guard += 1;
        }
        out.over_limit += over;
        let top = root_buffer(&mut nodes, head.node, input.root, model, lim, &mut out)?;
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
            d0_ps: d0,
            r_kohm: r,
            s0_ps: 0.0,
            rs_kohm: 0.0,
            max_cap_ff: 1.0e6,
            area_um2: 1.0,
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
            useful_cells: true,
            gate_stages: false,
        };
        (m, lim)
    }

    /// Cell 0 is `40 + 2 C` (area 1), cell 1 is `100 + 0.1 C` (area 4). The heavy cluster
    /// (100 fF) is fastest with cell 1 (110 ps against 240 ps), the light one (5 fF) with cell 0
    /// (50 ps against 100.5 ps). The target is 110 ps; the light cluster is closer to it with
    /// cell 1, but cell 1 is wider and slower there, so it keeps cell 0 and arrives at 50 ps.
    #[test]
    fn the_cells_of_a_level_equalise_its_delays_with_useful_cells_only() {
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
}
