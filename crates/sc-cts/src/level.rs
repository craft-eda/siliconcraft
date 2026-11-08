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
//!   level above it. A level that cannot reduce its nodes (they are too far apart for one
//!   stage) gives each node a repeater on the way to their centroid, at most the longest wire
//!   the strongest cell drives within the limits; the same holds for the way to the root pin.
//! - **Gates.** A gate input (a sink with the latency of the tree below it as offset) joins the
//!   level whose latest delay is the closest to its offset. While a single node is left and a
//!   gate still waits for a later level, that node gets a delay buffer (the weakest cell).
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

/// The cells of the clusters of one level: per cluster the cell whose latest sink delay is
/// closest to the latest that the slowest cluster reaches with its fastest cell; `false` where
/// no cell keeps the limits (the strongest is taken).
fn level_cells(cl: &[Cluster], m: &dyn DelayModel, lim: &BuildLimits) -> Vec<(u16, bool)> {
    let n = m.cells().len();
    let opts: Vec<Vec<(usize, f64)>> = cl
        .iter()
        .map(|c| {
            let r = c.nodes[c.root as usize];
            (0..n)
                .filter(|&i| stage_fits(m, lim, i, r.below.cap, r.w))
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
    let (i, load) = (n - 1, m.cells()[n - 1].in_cap_ff);
    let wire = m.wire();
    let fits = |l: i64| stage_fits(m, lim, i, load + wire.cap(l), wire.elmore(l, load));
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

/// Every node of a level gets a repeater on the way to `center`. The repeaters are planned in
/// parallel (`sc_kernel::try_map`, one task per node) and appended in node order.
fn repeaters_toward(
    nodes: &mut Vec<Node>,
    items: &[Item],
    center: Point,
    reach: i64,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    over: &mut u32,
) -> Result<Vec<Item>, Diagnostic> {
    let arena: &[Node] = nodes;
    let planned = sc_kernel::try_map(items, |_, it| {
        Ok(repeater_node(
            &arena[it.node as usize],
            it,
            center,
            reach,
            model,
            lim,
        ))
    })?;
    let mut next = Vec::with_capacity(items.len());
    for (it, (n, fits)) in items.iter().zip(planned) {
        *over += u32::from(!fits);
        let at = n.arc.nearest(it.sink.at);
        next.push(append_chain(nodes, it, vec![n], at, model)?);
    }
    Ok(next)
}

/// Delay buffers of the weakest cell on the nodes of a level that are behind the latest of the
/// level by at least three quarters of the delay of such a stage, so the spread of a level stays
/// below that whatever the wire of its clusters. The share is measured on the design page; half
/// a stage overshoots, because the weaker input also changes the merge above. The chain sits at
/// the point of the node. The first cell that keeps the limits drives each stage (the weakest in
/// practice: the load is one buffer input). The chains are planned in parallel, one task per
/// node, and appended in node order.
fn balance_level(
    nodes: &mut Vec<Node>,
    items: &mut [Item],
    model: &dyn DelayModel,
    lim: &BuildLimits,
    over: &mut u32,
) -> Result<(), Diagnostic> {
    let latest = items
        .iter()
        .map(|x| x.sink.offset_ps)
        .fold(f64::NEG_INFINITY, f64::max);
    let arena: &[Node] = nodes;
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
        loop {
            job.check()?;
            // The gates whose offset is closer to this level than to the next.
            let t = items
                .iter()
                .map(|x| x.sink.offset_ps)
                .fold(f64::NEG_INFINITY, f64::max);
            while let Some(&g) = gates.front() {
                let o = nodes[g as usize].below.tmax;
                if items.is_empty() || o <= t + step / 2.0 {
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
            if items.len() == 1 {
                let only = items[0];
                if gates.is_empty() && nodes[only.node as usize].cell != NO_CELL {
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
            if cl.len() >= items.len()
                && reach > 0
                && lim.cluster_size > 1
                && items.iter().any(|x| manhattan(x.sink.at, center) > 0)
                && (level as usize) < MAX_DELAY_LEVELS
            {
                // No reduction: the nodes are too far apart for one stage. Each gets a
                // repeater on the way to the centre, so all of them stay on one level.
                let mut over = 0;
                items = repeaters_toward(&mut nodes, &items, center, reach, model, lim, &mut over)?;
                out.over_limit += over;
                balance_level(&mut nodes, &mut items, model, lim, &mut out.over_limit)?;
                let t2 = items
                    .iter()
                    .map(|x| x.sink.offset_ps)
                    .fold(f64::NEG_INFINITY, f64::max);
                step = t2 - t.max(0.0);
                level += 1;
                continue;
            }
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
            let before = t;
            let mut next = Vec::with_capacity(cl.len());
            for (c, (cell, fits)) in cl.into_iter().zip(cells) {
                out.over_limit += u32::from(!fits);
                // Local IDs to arena IDs: a leaf is the item it stands for.
                let mut map = vec![NONE; c.nodes.len()];
                let mut pts = Vec::new();
                for (li, v) in c.nodes.iter().enumerate() {
                    if v.kids[0] == NONE {
                        let it = items[v.sink as usize];
                        map[li] = it.node;
                        pts.push(it.sink.at);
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
                } else {
                    nodes[root as usize].cell = cell;
                }
                let at = nodes[root as usize].arc.nearest(centroid(pts.into_iter()));
                next.push(fix(&mut nodes, root, at, model));
            }
            items = next;
            balance_level(&mut nodes, &mut items, model, lim, &mut out.over_limit)?;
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
        while reach > 0 && manhattan(head.sink.at, input.root) > reach && guard < MAX_DELAY_LEVELS {
            let (n, fits) = repeater_node(
                &nodes[head.node as usize],
                &head,
                input.root,
                reach,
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

    /// Cell 0 is `40 + 2 C`, cell 1 is `100 + 0.1 C`. The heavy cluster (100 fF) is fastest with
    /// cell 1 (110 ps), the light one (5 fF) with cell 0 (50 ps). The target is 110 ps, so the
    /// light cluster takes cell 1 (100.5 ps), not its fastest.
    #[test]
    fn the_cells_of_a_level_equalise_its_delays() {
        let m = Linear {
            wire: WireRc { r: 0.0, c: 0.0 },
            cells: vec![cell(40.0, 2.0), cell(100.0, 0.1)],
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
        let cells = level_cells(&[cluster(100.0), cluster(5.0)], &m, &lim);
        assert_eq!(cells, [(1, true), (1, true)]);
    }
}
