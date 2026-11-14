//! The raster levels of the colour layer and their coverage pyramid.
//!
//! [`Far`] says, once per content id, which levels are rasters: the levels whose densest tile
//! holds more than [`crate::hier::tile::VECTOR_MAX`] cells, the coarse ones. Every tile of a level
//! is drawn the same way (all bins or all rectangles), so no tile border shows in the colouring.
//! The finest raster level is the base of the pyramid, so every raster level is served by it and
//! no raster tile reads a cell. The cells per tile are counted at the finest level by the tiles a
//! cell meets and added up the levels (a cell that meets two tiles of a parent counts twice, so the
//! count is an upper bound and a vector tile never holds more than the limit).
//!
//! [`Cover`] holds, for each bin of each raster level, the area of every node's cells in it, as a
//! sparse list sorted by node. The base has [`TILE_BINS`] bins on a side per tile; each level
//! above is the one below with 2 by 2 bins merged. The areas are whole DBU squared, so the sums do
//! not depend on the order they are added in. A raster tile then costs its bins times the nodes in
//! each: no cell is read, and a change of colour or of selection only changes how nodes map to
//! classes. Macros are not in it (they are rectangles in the tile).
//!
//! Memory: one entry (node and area, 16 bytes) per node per base bin it touches, at most one per
//! cell and bin of the cell. A level above holds at most the entries of the level below (a merge
//! never adds one), so the total is at most `(base + 1)` times the base entries; the bin numbers
//! add 8 bytes per bin that has entries. The build peaks at about three times the entries of the
//! base (the sorted chunk parts, their concatenation and the merged copy). The counts of
//! [`Far::build`] hold one 8-byte key per cell and tile it meets at the finest level, once.
//!
//! Built in parallel by chunks of cells; the chunks are sorted and merged by (bin, node), so the
//! pyramid is the same at any thread count. The sort and the merge of equal keys run in parallel
//! (the merge on ranges cut where the key changes); the serial parts are the concatenation of the
//! sorted parts and the pass that lays a level out as arrays, copies of the entries, and the walk
//! of the counts up the levels (one pass over the counted tiles per level).

#![allow(
    clippy::many_single_char_names,
    reason = "bins and coordinates of a raster have short names"
)]

use sc_api::diag::Diagnostic;
use sc_tiles::{TileId, World};

use super::index::Cell;

/// The bins on a side of a tile.
pub const TILE_BINS: u32 = 256;
/// Cells per task.
const CHUNK: usize = 16 * 1024;

/// One node's area in a bin, in DBU squared.
pub type Entry = (u32, u64);

#[derive(Debug, Default)]
struct Level {
    /// The bins that have entries, ascending: `y * bins + x`.
    ids: Vec<u64>,
    /// `start[i]..start[i + 1]` are the entries of `ids[i]`.
    start: Vec<u32>,
    entries: Vec<Entry>,
}

/// The pyramid.
#[derive(Debug)]
pub struct Cover {
    /// The finest level.
    base: u8,
    /// Level `z` at index `z`, `0..=base`.
    levels: Vec<Level>,
}

type Raw = (u64, u32, u64);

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
    pub fn serves(&self, z: u8) -> bool {
        z <= self.base
    }

    /// The finest level of the pyramid.
    #[must_use]
    pub fn base(&self) -> u8 {
        self.base
    }

    /// The pyramid of `cells` (macros left out) over `world` with `base` as its finest level; none
    /// when the world is too small for a bin of one DBU at the base.
    ///
    /// # Errors
    /// The error of the parallel map.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bin numbers are clamped to the grid and areas are non-negative"
    )]
    pub fn build(cells: &[Cell], world: &World, base: u8) -> Result<Option<Cover>, Diagnostic> {
        let side = world.side();
        if u32::from(base) + 8 > u32::from(world.log2_side) || base > 23 {
            return Ok(None);
        }
        let bins = i64::from(TILE_BINS) << base;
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
                            raw.push(((by * bins + bxx) as u64, c.node, area));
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
        let mut levels: Vec<Level> = Vec::with_capacity(usize::from(base) + 1);
        levels.push(level_of(&merged));
        let mut w = bins as u64;
        for _ in 0..base {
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
        Ok(Some(Cover { base, levels }))
    }

    /// The entries of every bin of tile `id` that has some: `visit(column, row, entries)` with the
    /// column and row inside the tile, in row order.
    pub fn tile_bins(&self, id: TileId, mut visit: impl FnMut(u32, u32, &[Entry])) {
        let Some(l) = self.levels.get(usize::from(id.z)) else {
            return;
        };
        let w = u64::from(TILE_BINS) << id.z;
        let x0 = u64::from(id.x) * u64::from(TILE_BINS);
        for row in 0..TILE_BINS {
            let y = u64::from(id.y) * u64::from(TILE_BINS) + u64::from(row);
            let lo = y * w + x0;
            let hi = lo + u64::from(TILE_BINS);
            let a = l.ids.partition_point(|&b| b < lo);
            let b = l.ids.partition_point(|&b| b < hi);
            for i in a..b {
                let e = &l.entries[l.start[i] as usize..l.start[i + 1] as usize];
                #[allow(clippy::cast_possible_truncation, reason = "below TILE_BINS")]
                visit((l.ids[i] - lo) as u32, row, e);
            }
        }
    }

    /// The entries held in all.
    #[must_use]
    pub fn entries(&self) -> usize {
        self.levels.iter().map(|l| l.entries.len()).sum()
    }
}

/// Which levels of the colour layer are rasters, and the pyramid that serves them.
#[derive(Debug)]
pub struct Far {
    /// The first level whose tiles are rectangles; the levels above it are rasters.
    pub vector_from: u8,
    /// The pyramid of the raster levels; none when there is no raster level or the world is too
    /// small for its bins (the raster tiles then add up their own cells).
    pub cover: Option<Cover>,
}

/// Interleaves the bits of `x` and `y` (x in the even bits): the key of a tile in Morton order,
/// so the key of its parent is the key shifted right by two.
fn morton(x: u32, y: u32) -> u64 {
    fn spread(v: u32) -> u64 {
        let mut v = u64::from(v);
        v = (v | (v << 16)) & 0x0000_ffff_0000_ffff;
        v = (v | (v << 8)) & 0x00ff_00ff_00ff_00ff;
        v = (v | (v << 4)) & 0x0f0f_0f0f_0f0f_0f0f;
        v = (v | (v << 2)) & 0x3333_3333_3333_3333;
        v = (v | (v << 1)) & 0x5555_5555_5555_5555;
        v
    }
    spread(x) | (spread(y) << 1)
}

/// The most cells (macros counted) that one tile of each level `0..=zmax` holds, as an upper
/// bound: a cell counts once for every tile of the finest level it meets, and a parent adds its
/// children.
///
/// # Errors
/// The error of the parallel map.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "tile numbers are clamped to the grid of the finest level"
)]
pub fn densest(cells: &[Cell], world: &World) -> Result<Vec<u64>, Diagnostic> {
    let zmax = world.zmax.min(31);
    let n = 1i64 << zmax;
    let ts = world.tile_side(zmax).max(1);
    let origin = [i64::from(world.origin[0]), i64::from(world.origin[1])];
    let starts: Vec<usize> = (0..cells.len()).step_by(CHUNK).collect();
    let parts = sc_kernel::try_map(&starts, |_, &lo| {
        let mut keys: Vec<u64> = Vec::new();
        for c in &cells[lo..cells.len().min(lo + CHUNK)] {
            let r = c.rect.map(i64::from);
            let t = |v: i64, o: i64| ((v - o).div_euclid(ts)).clamp(0, n - 1);
            for ty in t(r[1], origin[1])..=t((r[3] - 1).max(r[1]), origin[1]) {
                for tx in t(r[0], origin[0])..=t((r[2] - 1).max(r[0]), origin[0]) {
                    keys.push(morton(tx as u32, ty as u32));
                }
            }
        }
        Ok(keys)
    })?;
    let mut keys: Vec<u64> = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for p in parts {
        keys.extend(p);
    }
    sc_kernel::sort_by_key(&mut keys, |k| *k);
    let mut counts: Vec<(u64, u64)> = Vec::new();
    for k in keys {
        match counts.last_mut() {
            Some(l) if l.0 == k => l.1 += 1,
            _ => counts.push((k, 1)),
        }
    }
    let mut most = vec![0u64; usize::from(zmax) + 1];
    for z in (0..=zmax).rev() {
        most[usize::from(z)] = counts.iter().map(|c| c.1).max().unwrap_or(0);
        if z > 0 {
            let mut up: Vec<(u64, u64)> = Vec::with_capacity(counts.len() / 2 + 1);
            for (k, c) in counts {
                match up.last_mut() {
                    Some(l) if l.0 == k >> 2 => l.1 += c,
                    _ => up.push((k >> 2, c)),
                }
            }
            counts = up;
        }
    }
    Ok(most)
}

impl Far {
    /// The raster levels of `cells` over `world` for tiles of at most `vector_max` cells, and the
    /// pyramid with the finest of them as its base.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn build(cells: &[Cell], world: &World, vector_max: usize) -> Result<Far, Diagnostic> {
        let most = densest(cells, world)?;
        let limit = u64::try_from(vector_max).unwrap_or(u64::MAX);
        let vector_from = most
            .iter()
            .position(|m| *m <= limit)
            .map_or(world.zmax.saturating_add(1), |z| {
                u8::try_from(z).unwrap_or(u8::MAX)
            });
        let cover = match vector_from.checked_sub(1) {
            Some(base) => Cover::build(cells, world, base)?,
            None => None,
        };
        Ok(Far { vector_from, cover })
    }

    /// Whether the tiles of level `z` are rasters.
    #[must_use]
    pub fn raster(&self, z: u8) -> bool {
        z < self.vector_from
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
                (r % 60, ((r >> 20) % 50) as u32, (r >> 40) % 1000 + 1)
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
