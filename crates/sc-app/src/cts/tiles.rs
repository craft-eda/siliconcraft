//! The clock tree layer of the tile pyramid, built on request for a served view.
//!
//! A tile has the edges of every tree that cross it (each edge is the wire from the parent of a
//! node to the node, with the node's arrival) and the sinks inside it. The arrivals are those of
//! the aggregates of the timer (`TreeAgg::arrival`), so the layer shows the numbers of the
//! diagram and of the report. The group is named `ctree-<build>` where `build` is the build of the
//! timer, so a rerun or another knob set is another name, and a tile never stands for two
//! contents.
//!
//! Index. [`NodeGrid`] sorts the nodes of a tree by the cell of their position on a grid of about
//! 32 nodes per cell (at most 256 cells on a side). An edge shorter than SHORT (8) cells is found
//! through the cell of its node: a tile reads the cells that overlap it widened by that many
//! cells. The few longer edges (the top of the tree) are a list every tile reads. The grid is made
//! once per timer from the record: the cells of the nodes in units of 1024 nodes in parallel, one
//! stable sort, and the starts by binary search per cell in parallel.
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

use sc_api::diag::Diagnostic;
use sc_ctree::ClockTreeRecord;
use sc_ctree::record::{Role, Tree};
use sc_tiles::ctree::{CtreeTile, MAX_FEATURES, Point, Segment};
use sc_tiles::{TileId, World};

use super::cut::TreeAgg;
use crate::served_timing::TimerModel;

/// The cells an edge may span and still be found through its node's cell.
const SHORT: i64 = 8;
/// The most sinks of one tile.
pub const SINK_CAP: usize = 60_000;
/// The most edges (those that are not to sinks) of one tile.
pub const EDGE_CAP: usize = 60_000;
/// Nodes per task.
const UNIT: u32 = 1024;
/// Candidates per task of a tile.
const CHUNK: usize = 8192;
/// Edges longer than this many pixels are never thinned.
const KEEP_PX: f64 = 32.0;

/// The nodes of one tree sorted by the cell of their position.
#[derive(Debug)]
pub struct NodeGrid {
    origin: [i64; 2],
    cell: i64,
    nx: usize,
    ny: usize,
    /// `start[c]..start[c + 1]` are the entries of cell `c` in `ids`.
    start: Vec<u32>,
    /// The nodes of the cells, short edges only: ascending node number within a cell.
    ids: Vec<u32>,
    /// The nodes whose edge is longer than `SHORT` cells, ascending.
    long: Vec<u32>,
}

fn pos(t: &Tree, i: u32) -> [i64; 2] {
    let p = t.at(i);
    [i64::from(p.x), i64::from(p.y)]
}

impl NodeGrid {
    /// The grid of `t`.
    ///
    /// # Errors
    /// The error of the parallel map.
    #[allow(
        clippy::many_single_char_names,
        reason = "t the tree, n its nodes, b its box, i a node"
    )]
    pub fn new(t: &Tree) -> Result<NodeGrid, Diagnostic> {
        let n = t.len();
        let starts: Vec<u32> = (0..n).step_by(UNIT as usize).collect();
        let boxes = sc_kernel::try_map(&starts, |_, &lo| {
            let mut b = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
            for i in lo..n.min(lo + UNIT) {
                let p = pos(t, i);
                b = [
                    b[0].min(p[0]),
                    b[1].min(p[1]),
                    b[2].max(p[0]),
                    b[3].max(p[1]),
                ];
            }
            Ok(b)
        })?;
        let b = boxes
            .iter()
            .fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            });
        let b = if n == 0 { [0, 0, 1, 1] } else { b };
        let side = (b[2] - b[0]).max(b[3] - b[1]).max(1);
        let per_side = (usize::try_from(n / 32).unwrap_or(1).isqrt()).clamp(1, 256);
        let cell = (side / i64::try_from(per_side).unwrap_or(1) + 1).max(1);
        let nx = usize::try_from((b[2] - b[0]) / cell).unwrap_or(0) + 1;
        let ny = usize::try_from((b[3] - b[1]) / cell).unwrap_or(0) + 1;
        let origin = [b[0], b[1]];
        let cell_of = |i: u32| -> usize {
            let p = pos(t, i);
            let cx = usize::try_from((p[0] - origin[0]) / cell)
                .unwrap_or(0)
                .min(nx - 1);
            let cy = usize::try_from((p[1] - origin[1]) / cell)
                .unwrap_or(0)
                .min(ny - 1);
            cy * nx + cx
        };
        let parts = sc_kernel::try_map(&starts, |_, &lo| {
            let mut short = Vec::new();
            let mut long = Vec::new();
            for i in lo.max(1)..n.min(lo + UNIT) {
                let (a, c) = (pos(t, t.parent(i).unwrap_or(0)), pos(t, i));
                if (a[0] - c[0]).abs() <= SHORT * cell && (a[1] - c[1]).abs() <= SHORT * cell {
                    short.push((cell_of(i), i));
                } else {
                    long.push(i);
                }
            }
            Ok((short, long))
        })?;
        let mut keyed: Vec<(usize, u32)> = Vec::new();
        let mut long = Vec::new();
        for (s, l) in parts {
            keyed.extend(s);
            long.extend(l);
        }
        sc_kernel::sort_by_key(&mut keyed, |&(c, i)| (c, i));
        let cells = nx * ny;
        let cell_ids: Vec<usize> = (0..=cells).collect();
        let chunks: Vec<&[usize]> = cell_ids.chunks(4096).collect();
        let starts_v = sc_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .map(|&c| u32::try_from(keyed.partition_point(|e| e.0 < c)).unwrap_or(u32::MAX))
                .collect::<Vec<_>>())
        })?;
        Ok(NodeGrid {
            origin,
            cell,
            nx,
            ny,
            start: starts_v.concat(),
            ids: keyed.into_iter().map(|e| e.1).collect(),
            long,
        })
    }

    /// The nodes whose edge may cross `b` (`[x0, y0, x1, y1]`): those of the cells that overlap
    /// `b` widened by [`SHORT`] cells, then the long edges. Rows of cells run in parallel and
    /// merge in row order.
    fn candidates(&self, b: [i64; 4]) -> Result<Vec<u32>, Diagnostic> {
        let pad = SHORT * self.cell;
        let cell_range = |lo: i64, hi: i64, o: i64, n: usize| -> (usize, usize) {
            let last = i64::try_from(n).unwrap_or(i64::MAX) - 1;
            let at = |v: i64| usize::try_from(v.div_euclid(self.cell).clamp(0, last)).unwrap_or(0);
            (at(lo - pad - o), at(hi + pad - o))
        };
        let (x0, x1) = cell_range(b[0], b[2], self.origin[0], self.nx);
        let (y0, y1) = cell_range(b[1], b[3], self.origin[1], self.ny);
        // A tile that lies outside the nodes by more than the pad reads nothing.
        let outside = b[2] + pad < self.origin[0]
            || b[3] + pad < self.origin[1]
            || b[0] - pad > self.origin[0] + i64::try_from(self.nx).unwrap_or(i64::MAX) * self.cell
            || b[1] - pad > self.origin[1] + i64::try_from(self.ny).unwrap_or(i64::MAX) * self.cell;
        let rows: Vec<usize> = if outside {
            Vec::new()
        } else {
            (y0..=y1).collect()
        };
        let parts = sc_kernel::try_map(&rows, |_, &y| {
            let a = self.start[y * self.nx + x0] as usize;
            let z = self.start[y * self.nx + x1 + 1] as usize;
            Ok(self.ids[a..z].to_vec())
        })?;
        let mut out: Vec<u32> = parts.concat();
        out.extend_from_slice(&self.long);
        Ok(out)
    }
}

/// A hash of a node number that is the same everywhere.
pub(super) fn hash(i: u32) -> u32 {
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
        let kept = sc_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .copied()
                .filter(|&i| hits(i) && (long_px(i) >= 0.5 || tree.role(i) == Role::Sink))
                .collect::<Vec<u32>>())
        })?;
        let mut cand: Vec<u32> = kept.concat();
        sc_kernel::sort_by_key(&mut cand, |&i| i);
        cand.dedup();
        let chunks: Vec<&[u32]> = cand.chunks(CHUNK).collect();
        let counts = sc_kernel::try_map(&chunks, |_, ch| {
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
        let rows = sc_kernel::try_map(&chunks, |_, ch| {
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
    snap: &sc_db::Snapshot,
    model: &Arc<TimerModel>,
    world: &World,
    id: TileId,
    job: &sc_kernel::Job,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    let Some(rec) = ClockTreeRecord::of(&snap.design).filter(|r| r.is_live()) else {
        return Ok(None);
    };
    let mut aggs = Vec::new();
    let mut grids = Vec::new();
    for (k, tree) in rec.trees().iter().enumerate() {
        aggs.push(model.cached(&format!("ctree-agg/{k}"), || {
            let mut lease = TimerModel::lease(Arc::clone(model)).map_err(|_| {
                Diagnostic::new(
                    crate::codes::SERVED_TIMER_BUSY,
                    "the timer of the served view is in use by another request; ask again",
                )
            })?;
            super::cut::build_agg(&mut lease, tree, job)
        })?);
        grids.push(model.cached(&format!("ctree-grid/{k}"), || NodeGrid::new(tree))?);
    }
    // The nodes of a tile are numbered over the network of their tree, as the cut numbers them,
    // and a piece names the root tree of its network (the clock the layer toggles and selects).
    let nets = model
        .cached("ctree-netcache", || Ok(super::network::NetCache::default()))?
        .networks(rec);
    let t = render(rec, &aggs, &grids, &nets, world, id)?;
    Ok((!t.segments.is_empty() || !t.points.is_empty()).then(|| sc_tiles::ctree::encode(&t)))
}
