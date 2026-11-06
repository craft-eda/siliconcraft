//! The level builder: leaf clusters, then clusters of their buffers, level by level up to the
//! root, each cluster a zero-skew DME subtree with one buffer at its root.
//!
//! The method is level-by-level electrically-limited clustering \[@han20\], with each cluster
//! routed by DME under the Elmore delay \[@chao92; @tsay93\] and cut by recursive bisection
//! ([`crate::cluster`]). Every sink sees the same number of buffers, so the skew comes from the
//! delays of the buffers of one level only, which the cell choice balances:
//!
//! - **Cell per level.** The clusters of one level are driven by cells that equalise their
//!   delays: the target is the latest sink delay that the slowest cluster reaches with its
//!   fastest cell that keeps the limits; every cluster takes the cell (among those that keep
//!   the limits) whose latest sink delay is closest to the target. Our rule: with a wire as
//!   weak as that of a 130 nm clock layer, the tapping point of a merge moves the delay by a few
//!   picoseconds only, while two buffers of one level differ by tens.
//! - **Fixed points.** After a level, each buffer is fixed at the point of its merging region
//!   nearest the centroid of what it drives, and is a sink of the next level there.
//! - **Gates.** A gate input (a sink with the latency of the tree below it as offset) joins the
//!   level whose latest delay is the closest to its offset. While a single node is left and a
//!   gate still waits for a later level, that node gets a delay buffer (the weakest cell).
//! - **No progress.** A level whose clusters do not reduce the nodes (every pair breaks a
//!   limit) is merged by greedy DME with buffering per merge ([`crate::dme::greedy`]); the
//!   stages that still break a limit are counted.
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
use crate::geom::Trr;
use crate::model::{BuildLimits, DelayModel, pick_cell, stage_fits};

/// The most delay buffers put on a single node that waits for a gate.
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
            if level == 0 {
                out.clusters = u32::try_from(cl.len()).unwrap_or(u32::MAX);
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
                let root = map[c.root as usize];
                nodes[root as usize].cell = cell;
                let at = nodes[root as usize].arc.nearest(centroid(pts.into_iter()));
                next.push(fix(&mut nodes, root, at, model));
            }
            items = next;
            let t2 = items
                .iter()
                .map(|x| x.sink.offset_ps)
                .fold(f64::NEG_INFINITY, f64::max);
            step = t2 - before.max(0.0);
            level += 1;
        }
        let top = root_buffer(&mut nodes, items[0].node, input.root, model, lim, &mut out)?;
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
