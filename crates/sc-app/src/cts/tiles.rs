//! The clock tree layer of the tile pyramid, built on request for a served view.
//!
//! A tile has the edges of every tree that cross it (each edge is the wire from the parent of a
//! node to the node, with the node's arrival) and the sinks inside it. The arrivals are those of
//! the aggregates of the timer (`TreeAgg::arrival`), so the layer shows the numbers of the
//! diagram and of the report. The group is named `ctree-<build>` where `build` is the build of the
//! timer, so a rerun or another knob set is another name, and a tile never stands for two
//! contents.
//!
//! Index. [`NodeGrid`] is the item grid of `sc_grid::items` over the nodes of a tree: the point of a
//! node is its position and its reach the edge to its parent, so an edge is found through the
//! cell of its node and the few long edges (the top of the tree) are a list every tile reads. The
//! grid is made once per timer from the record.
//!
//! A tile. The cells are read in rows in parallel, and the candidates merge in row order, so the
//! bytes do not depend on the thread count. An edge shorter than half a pixel at the level of the
//! tile is left out. A tile with more sinks than [`SINK_CAP`] keeps those whose node number hashes
//! to zero modulo a stride that brings the count under the cap; the edges to the sinks that
//! are dropped go too, and edges longer than 32 pixels always stay. The same rule bounds the other
//! edges at [`EDGE_CAP`]. The caps are those of the tile: one stride per kind comes from the totals
//! over all its trees and applies in each of them, so the thinning is uniform and no tree is
//! dropped for coming late in the record. A blob has at most 2^17 segments of 40 bytes and 2^17
//! points of 32 bytes before the compression, about 9 MB (the route has no cap of its own, the
//! client allows 64 MiB). Memory per request: the candidates of the trees of one tile.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use sc_ctree::ClockTreeRecord;
use sc_ctree::record::{Role, Tree};
use sc_tiles::ctree::{CtreeTile, MAX_FEATURES, Point, Segment};
use sc_tiles::{TileId, World};

use super::cut::TreeAgg;
use crate::served_timing::TimerModel;
use sc_grid::ItemGrid;

/// The most sinks of one tile.
pub const SINK_CAP: usize = 60_000;
/// The most edges (those that are not to sinks) of one tile.
pub const EDGE_CAP: usize = 60_000;
/// Candidates per task of a tile.
const CHUNK: usize = 8192;
/// Edges longer than this many pixels are never thinned.
const KEEP_PX: f64 = 32.0;

/// The nodes of one tree in a grid by their position, with the edge to the parent as the reach
/// (the root, with no edge, is in the bounds only).
#[derive(Debug)]
pub struct NodeGrid(ItemGrid);

fn pos(t: &Tree, i: u32) -> [i64; 2] {
    let p = t.at(i);
    [i64::from(p.x), i64::from(p.y)]
}

impl NodeGrid {
    /// The grid of `t`.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn new(t: &Tree) -> Result<NodeGrid, Diagnostic> {
        ItemGrid::new(
            t.len(),
            1,
            |i| pos(t, i),
            |i| {
                let (a, c) = (pos(t, t.parent(i).unwrap_or(0)), pos(t, i));
                [(a[0] - c[0]).abs(), (a[1] - c[1]).abs()]
            },
        )
        .map(NodeGrid)
    }

    /// The nodes whose edge may cross `b` (`[x0, y0, x1, y1]`).
    fn candidates(&self, b: [i64; 4]) -> Result<Vec<u32>, Diagnostic> {
        self.0.candidates(b)
    }
}

/// A hash of a node number that is the same everywhere.
pub(crate) fn hash(i: u32) -> u32 {
    let mut x = i.wrapping_mul(0x9E37_79B1);
    x ^= x >> 15;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^ (x >> 13)
}

#[must_use]
pub fn thin_stride(count: usize, cap: usize) -> u32 {
    u32::try_from(count.div_ceil(cap).max(1)).unwrap_or(u32::MAX)
}

/// The clock tree tile `id` of the trees of `rec` with the arrivals of `aggs` and the grids
/// `grids` (one each per tree), for `world`.
///
/// # Errors
/// The error of the parallel map.
#[allow(
    clippy::cast_precision_loss,
    reason = "a length in DBU against half a pixel"
)]
pub fn render(
    rec: &ClockTreeRecord,
    aggs: &[Arc<TreeAgg>],
    grids: &[Arc<NodeGrid>],
    nets: &super::network::Networks,
    world: &World,
    id: TileId,
) -> Result<CtreeTile, Diagnostic> {
    render_capped(rec, aggs, grids, nets, world, id, (SINK_CAP, EDGE_CAP))
}

/// [`render`] with the caps `(sinks, edges)` of a tile given, so a test can reach them.
///
/// # Errors
/// The error of the parallel map.
#[allow(
    clippy::cast_precision_loss,
    reason = "a length in DBU against half a pixel"
)]
pub(crate) fn render_capped(
    rec: &ClockTreeRecord,
    aggs: &[Arc<TreeAgg>],
    grids: &[Arc<NodeGrid>],
    nets: &super::network::Networks,
    world: &World,
    id: TileId,
    (sink_cap, edge_cap): (usize, usize),
) -> Result<CtreeTile, Diagnostic> {
    let b = id.bounds(world);
    let ppd = world.px_per_dbu(id.z);
    let mut out = CtreeTile {
        id: Some(id),
        ..CtreeTile::default()
    };
    // The candidates of every tree first: the caps are those of the tile, so one stride per kind
    // is derived from the totals over all trees and applied in each of them. The thinning is
    // uniform, and no tree is dropped whole for being late in the record.
    let mut per: Vec<Vec<u32>> = Vec::with_capacity(rec.trees().len());
    let (mut sinks, mut edges) = (0usize, 0usize);
    for (tree, grid) in rec.trees().iter().zip(grids) {
        let cand = grid.candidates(b)?;
        let hits = |i: u32| -> bool {
            let (a, c) = (pos(tree, tree.parent(i).unwrap_or(0)), pos(tree, i));
            a[0].min(c[0]) < b[2]
                && a[0].max(c[0]) >= b[0]
                && a[1].min(c[1]) < b[3]
                && a[1].max(c[1]) >= b[1]
        };
        let long_px = |i: u32| -> f64 {
            let (a, c) = (pos(tree, tree.parent(i).unwrap_or(0)), pos(tree, i));
            ((a[0] - c[0]).abs() + (a[1] - c[1]).abs()) as f64 * ppd
        };
        // The candidates are filtered, counted and turned into rows in chunks that run in
        // parallel and join in order, so a tile that covers a whole big tree is not a serial
        // pass over it.
        let chunks: Vec<&[u32]> = cand.chunks(CHUNK).collect();
        let kept = craft_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .copied()
                .filter(|&i| hits(i) && (long_px(i) >= 0.5 || tree.role(i) == Role::Sink))
                .collect::<Vec<u32>>())
        })?;
        let mut cand: Vec<u32> = kept.concat();
        craft_kernel::sort_by_key(&mut cand, |&i| i);
        cand.dedup();
        let chunks: Vec<&[u32]> = cand.chunks(CHUNK).collect();
        let counts = craft_kernel::try_map(&chunks, |_, ch| {
            Ok(ch.iter().filter(|&&i| tree.role(i) == Role::Sink).count())
        })?;
        let n: usize = counts.iter().sum();
        sinks += n;
        edges += cand.len() - n;
        per.push(cand);
    }
    let (sink_stride, edge_stride) = (thin_stride(sinks, sink_cap), thin_stride(edges, edge_cap));
    for (k, ((tree, agg), cand)) in rec.trees().iter().zip(aggs).zip(&per).enumerate() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        let long_px = |i: u32| -> f64 {
            let (a, c) = (pos(tree, tree.parent(i).unwrap_or(0)), pos(tree, i));
            ((a[0] - c[0]).abs() + (a[1] - c[1]).abs()) as f64 * ppd
        };
        let inside = |i: u32| -> bool {
            let p = pos(tree, i);
            p[0] >= b[0] && p[0] < b[2] && p[1] >= b[1] && p[1] < b[3]
        };
        let chunks: Vec<&[u32]> = cand.chunks(CHUNK).collect();
        let rows = craft_kernel::try_map(&chunks, |_, ch| {
            let mut segs = Vec::new();
            let mut pts = Vec::new();
            for &i in *ch {
                let sink = tree.role(i) == Role::Sink;
                let stride = if sink { sink_stride } else { edge_stride };
                if stride > 1 && !hash(i).is_multiple_of(stride) && (sink || long_px(i) < KEEP_PX) {
                    continue;
                }
                let (a, c) = (pos(tree, tree.parent(i).unwrap_or(0)), pos(tree, i));
                let arrival = agg.arrival(tree, i);
                let to_i32 = |v: i64| i32::try_from(v).unwrap_or(0);
                segs.push(Segment {
                    tree: nets.root[k as usize],
                    node: nets.offset[k as usize] + i,
                    at: [to_i32(a[0]), to_i32(a[1]), to_i32(c[0]), to_i32(c[1])],
                    arrival,
                });
                if sink && inside(i) {
                    pts.push(Point {
                        tree: nets.root[k as usize],
                        node: nets.offset[k as usize] + i,
                        at: [to_i32(c[0]), to_i32(c[1])],
                        arrival,
                    });
                }
            }
            Ok((segs, pts))
        })?;
        for (segs, pts) in rows {
            out.segments.extend(segs);
            out.points.extend(pts);
        }
    }
    out.segments.truncate(MAX_FEATURES);
    out.points.truncate(MAX_FEATURES);
    Ok(out)
}

/// The compressed clock tree tile `id` of a served view, or `None` when the tile has nothing
/// (the record has no tree there). The aggregates and the grids are made on the first request and
/// kept by the model; making them needs the timer, so a timer that is in use is the error
/// `APP1412`.
///
/// # Errors
/// The errors of the timer, of the parallel map, and `APP1412` for a busy timer.
pub fn tile(
    snap: &craft_db::Snapshot,
    model: &Arc<TimerModel>,
    world: &World,
    id: TileId,
    job: &craft_kernel::Job,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    let Some(rec) = ClockTreeRecord::of(&snap.design).filter(|r| r.is_live()) else {
        return Ok(None);
    };
    let mut aggs = Vec::new();
    let mut grids = Vec::new();
    for (k, tree) in rec.trees().iter().enumerate() {
        aggs.push(model.cached(&format!("ctree-agg-{k}"), || {
            let mut lease = TimerModel::lease(Arc::clone(model)).map_err(|_| {
                Diagnostic::new(
                    craft_cmd_base::codes::SERVED_TIMER_BUSY,
                    "the timer of the served view is in use by another request; ask again",
                )
            })?;
            super::cut::build_agg(&mut lease, tree, job)
        })?);
        grids.push(model.cached(&format!("ctree-grid-{k}"), || NodeGrid::new(tree))?);
    }
    // The nodes of a tile are numbered over the network of their tree, as the cut numbers them,
    // and a piece names the root tree of its network (the clock the layer toggles and selects).
    let nets = model
        .cached("ctree-netcache", || Ok(super::network::NetCache::default()))?
        .networks(rec);
    let t = render(rec, &aggs, &grids, &nets, world, id)?;
    Ok((!t.segments.is_empty() || !t.points.is_empty()).then(|| sc_tiles::ctree::encode(&t)))
}
