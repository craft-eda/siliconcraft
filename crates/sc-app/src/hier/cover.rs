//! The coverage pyramid of the far levels of the colour layer: for each bin of each of the levels
//! that are rasters, the area of every node's cells in it, as a sparse list sorted by node.
//!
//! The finest of these levels has [`BASE_BINS`] bins on a side over the world square (a tile of level
//! [`BASE_Z`] has [`crate::hier::tile::BINS`] bins on a side); each level above is the one below
//! with 2 by 2 bins merged. The areas are whole DBU squared, so the sums do not depend on the order
//! they are added in. A far tile then costs its bins times the nodes in each bin: no cell is read,
//! and a change of colour or of selection only changes how nodes map to classes. Macros are not in
//! it (they are rectangles in the tile). Memory: one entry (node and area, 16 bytes) per node per
//! base bin it touches, at most one per cell and bin of the cell, and half or less for each level above.
//!
//! Built in parallel by chunks of cells; the chunks are sorted and merged by (bin, node), so the
//! pyramid is the same at any thread count. The sort and the merge of equal keys run in parallel (the merge on ranges cut where the key
//! changes); the serial parts are the concatenation of the sorted parts and the pass that lays a
//! level out as arrays, copies of the entries.

#![allow(
    clippy::many_single_char_names,
    reason = "bins and coordinates of a raster have short names"
)]

use sc_api::diag::Diagnostic;
use sc_tiles::{TileId, World};

use super::index::Cell;

/// The bins on a side of a tile.
pub const TILE_BINS: u32 = 256;
/// The level whose tiles are the finest of the pyramid.
pub const BASE_Z: u8 = 3;
/// The bins on a side of the base level.
pub const BASE_BINS: u32 = TILE_BINS << BASE_Z;
/// Cells per task.
const CHUNK: usize = 16 * 1024;

/// One node's area in a bin, in DBU squared.
pub type Entry = (u32, u64);

#[derive(Debug, Default)]
struct Level {
    /// The bins that have entries, ascending: `y * bins + x`.
    ids: Vec<u32>,
    /// `start[i]..start[i + 1]` are the entries of `ids[i]`.
    start: Vec<u32>,
    entries: Vec<Entry>,
}

/// The pyramid.
#[derive(Debug)]
pub struct Cover {
    /// Level `z` at index `z`, `0..=BASE_Z`.
    levels: Vec<Level>,
}

type Raw = (u32, u32, u64);

/// Entries per task of the merge of equal keys.
const MERGE_RANGE: usize = 64 * 1024;

fn merge_sorted(raw: &[Raw]) -> Vec<Raw> {
    let mut out: Vec<Raw> = Vec::with_capacity(raw.len());
    for &e in raw {
        match out.last_mut() {
            Some(l) if l.0 == e.0 && l.1 == e.1 => l.2 += e.2,
            _ => out.push(e),
        }
    }
    out
}

/// Sorts by (bin, node) and adds the areas of equal keys. The sort is parallel; the merge runs
/// on ranges of the sorted entries that are cut where the key changes, so no key is in two ranges
/// and the ranges join in order: the result is the same at any thread count.
fn merge(mut raw: Vec<Raw>) -> Vec<Raw> {
    sc_kernel::sort_by_key(&mut raw, |e| (e.0, e.1));
    let mut cuts: Vec<usize> = vec![0];
    let mut at = MERGE_RANGE;
    while at < raw.len() {
        while at < raw.len() && raw[at - 1].0 == raw[at].0 && raw[at - 1].1 == raw[at].1 {
            at += 1;
        }
        if at < raw.len() {
            cuts.push(at);
        }
        at += MERGE_RANGE;
    }
    cuts.push(raw.len());
    let ranges: Vec<(usize, usize)> = cuts.windows(2).map(|w| (w[0], w[1])).collect();
    let parts = sc_kernel::map_range(ranges.len(), |i| {
        merge_sorted(&raw[ranges[i].0..ranges[i].1])
    });
    let mut out: Vec<Raw> = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for p in parts {
        out.extend(p);
    }
    out
}

fn level_of(merged: &[Raw]) -> Level {
    let mut l = Level::default();
    for (i, e) in merged.iter().enumerate() {
        if l.ids.last() != Some(&e.0) {
            l.ids.push(e.0);
            l.start.push(u32::try_from(i).unwrap_or(u32::MAX));
        }
        l.entries.push((e.1, e.2));
    }
    l.start
        .push(u32::try_from(merged.len()).unwrap_or(u32::MAX));
    l
}

impl Cover {
    /// Whether tiles of level `z` are served by the pyramid.
    #[must_use]
    pub fn serves(z: u8) -> bool {
        z <= BASE_Z
    }

    /// The pyramid of `cells` (macros left out) over `world`; none when the world is too small for
    /// the base bins.
    ///
    /// # Errors
    /// The error of the parallel map.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bin numbers are clamped to the grid and areas are non-negative"
    )]
    pub fn build(cells: &[Cell], world: &World) -> Result<Option<Cover>, Diagnostic> {
        let side = world.side();
        let bins = i64::from(BASE_BINS);
        if side < bins {
            return Ok(None);
        }
        let bin = side / bins;
        let origin = [i64::from(world.origin[0]), i64::from(world.origin[1])];
        let starts: Vec<usize> = (0..cells.len()).step_by(CHUNK).collect();
        let parts = sc_kernel::try_map(&starts, |_, &lo| {
            let mut raw: Vec<Raw> = Vec::new();
            for c in &cells[lo..cells.len().min(lo + CHUNK)] {
                if c.is_macro {
                    continue;
                }
                let r = c.rect.map(i64::from);
                let (x0, x1) = (r[0] - origin[0], r[2] - origin[0]);
                let (y0, y1) = (r[1] - origin[1], r[3] - origin[1]);
                let bx = |v: i64| (v.div_euclid(bin)).clamp(0, bins - 1);
                for by in bx(y0)..=bx((y1 - 1).max(y0)) {
                    let oy = (y1.min((by + 1) * bin) - y0.max(by * bin)).max(0);
                    for bxx in bx(x0)..=bx((x1 - 1).max(x0)) {
                        let ox = (x1.min((bxx + 1) * bin) - x0.max(bxx * bin)).max(0);
                        let area = (ox * oy) as u64;
                        if area > 0 {
                            raw.push(((by * bins + bxx) as u32, c.node, area));
                        }
                    }
                }
            }
            Ok(merge(raw))
        })?;
        let mut all: Vec<Raw> = Vec::with_capacity(parts.iter().map(Vec::len).sum());
        for p in parts {
            all.extend(p);
        }
        let mut merged = merge(all);
        let mut levels: Vec<Level> = Vec::with_capacity(usize::from(BASE_Z) + 1);
        levels.push(level_of(&merged));
        let mut w = BASE_BINS;
        for _ in 0..BASE_Z {
            let up: Vec<Raw> = sc_kernel::map_range(merged.len(), |i| {
                let (id, node, area) = merged[i];
                let (x, y) = (id % w, id / w);
                ((y / 2) * (w / 2) + x / 2, node, area)
            });
            merged = merge(up);
            w /= 2;
            levels.push(level_of(&merged));
        }
        levels.reverse();
        Ok(Some(Cover { levels }))
    }

    /// The entries of every bin of tile `id` that has some: `visit(column, row, entries)` with the
    /// column and row inside the tile, in row order.
    pub fn tile_bins(&self, id: TileId, mut visit: impl FnMut(u32, u32, &[Entry])) {
        let Some(l) = self.levels.get(usize::from(id.z)) else {
            return;
        };
        let w = TILE_BINS << id.z;
        let x0 = id.x * TILE_BINS;
        for row in 0..TILE_BINS {
            let y = id.y * TILE_BINS + row;
            let lo = y * w + x0;
            let hi = lo + TILE_BINS;
            let a = l.ids.partition_point(|&b| b < lo);
            let b = l.ids.partition_point(|&b| b < hi);
            for i in a..b {
                let e = &l.entries[l.start[i] as usize..l.start[i + 1] as usize];
                visit(l.ids[i] - lo, row, e);
            }
        }
    }

    /// The entries held in all.
    #[must_use]
    pub fn entries(&self) -> usize {
        self.levels.iter().map(|l| l.entries.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list with many equal keys that straddle the cuts of the ranges (`MERGE_RANGE` entries
    /// each) merges to what one serial pass gives, at one and at many threads.
    #[test]
    fn the_merge_of_equal_keys_is_the_serial_one_at_any_thread_count() {
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let raw: Vec<Raw> = (0..3 * MERGE_RANGE + 12_345)
            .map(|_| {
                let r = next();
                (
                    (r % 60) as u32,
                    ((r >> 20) % 50) as u32,
                    (r >> 40) % 1000 + 1,
                )
            })
            .collect();
        let mut sorted = raw.clone();
        sorted.sort_by_key(|e| (e.0, e.1));
        let want = merge_sorted(&sorted);
        assert!(want.len() <= 3000, "the fixture has many equal keys");
        for threads in [1, 2, 8] {
            let got = sc_kernel::pool::run_at(threads, || merge(raw.clone())).unwrap();
            assert_eq!(got, want, "{threads} threads");
        }
    }
}
