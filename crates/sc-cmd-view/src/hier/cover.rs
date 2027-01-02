//! The raster levels of the colour layer and their coverage pyramid.
//!
//! [`Far`] says, once per content id, which levels are rasters: the levels whose densest tile
//! holds more than [`crate::hier::tile::VECTOR_MAX`] cells, the coarse ones. Every tile of a level
//! is drawn the same way (all bins or all rectangles), so no tile border shows in the colouring.
//! The base of the pyramid is the finest raster level, made coarser until a bin is as wide as a
//! typical cell, by at most [`WALK_LEVELS`] levels ([`Far::base`]); the raster levels up to the
//! base are served by it and read no cell, a raster level finer than the base adds up its own
//! cells per tile (at most [`WALK_MAX`] times the cells of a vector tile). The cells per tile are
//! counted at the finest level by the tiles a cell meets and added up the levels (a cell that
//! meets two tiles of a parent counts twice, so the count is an upper bound and a vector tile never
//! holds more than the limit).
//!
//! [`Cover`] holds, for each bin of each raster level, the area of every node's cells in it, as a
//! sparse list sorted by node. The base has [`TILE_BINS`] bins on a side per tile; each level
//! above is the one below with 2 by 2 bins merged. The areas are whole DBU squared, so the sums do
//! not depend on the order they are added in. A raster tile then costs its bins times the nodes in
//! each: no cell is read, and a change of colour or of selection only changes how nodes map to
//! classes. Macros are not in it (they are rectangles in the tile).
//!
//! Memory: one entry (node and area, 16 bytes) per node per base bin it touches, at most one per
//! cell and bin of the cell, so about 4 per cell at most at a base whose bin is as wide as a
//! typical cell. A level above holds at most the entries of the level below (a merge
//! never adds one), so the total is at most `(base + 1)` times the base entries; the bin numbers
//! add 8 bytes per bin that has entries. The build peaks at about three times the entries of the
//! base (the sorted chunk parts, their concatenation and the merged copy). The counts of
//! [`Far::build`] hold one 8-byte key per cell and tile it meets at the finest level, once.
//!
//! Built in parallel by chunks of cells; the chunks are sorted and merged by (bin, node), so the
//! pyramid is the same at any thread count. Every pass over sorted entries runs in parallel on
//! ranges cut where the key changes: the merge of equal keys, the counts of [`densest`] and their
//! walk up the levels, the concatenation of parts (each item written once at its place) and the
//! layout of a level as arrays. The serial parts are the bounds of the ranges and of the parts, one
//! number per range or part.

#![allow(
    clippy::many_single_char_names,
    reason = "bins and coordinates of a raster have short names"
)]

use craft_api::diag::Diagnostic;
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

/// Entries per task of the merge of equal keys and of the other passes over sorted lists.
const MERGE_RANGE: usize = 64 * 1024;

/// The bounds of ranges of `0..n` of about [`MERGE_RANGE`] items, cut only where `same(i)` (item
/// `i` has the key of item `i - 1`) is false, so no key is in two ranges. The walk visits one item
/// per range and the items of a run of one key across a cut.
fn cuts(n: usize, same: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut out: Vec<usize> = vec![0];
    let mut at = MERGE_RANGE;
    while at < n {
        while at < n && same(at) {
            at += 1;
        }
        if at < n {
            out.push(at);
        }
        at += MERGE_RANGE;
    }
    out.push(n);
    out
}

/// The parts joined in order. Each item is written once, in parallel, at its place in the result
/// (an indexed parallel collect: no serial fill or copy of the result); an item finds its part by a
/// binary search of the part bounds, one number per part.
pub(crate) fn concat<T: Copy + Send + Sync>(parts: &[Vec<T>]) -> Vec<T> {
    let mut bounds = Vec::with_capacity(parts.len() + 1);
    bounds.push(0usize);
    for p in parts {
        bounds.push(bounds[bounds.len() - 1] + p.len());
    }
    craft_kernel::map_range(bounds[bounds.len() - 1], |i| {
        let k = bounds.partition_point(|&b| b <= i) - 1;
        parts[k][i - bounds[k]]
    })
}

/// `f` of each chunk of [`MERGE_RANGE`] items of `v`, in parallel, joined in order.
fn map_chunks<T: Sync, R: Copy + Send + Sync>(
    v: &[T],
    f: impl Fn(&[T]) -> Vec<R> + Sync,
) -> Vec<R> {
    let parts = craft_kernel::map_range(v.len().div_ceil(MERGE_RANGE), |c| {
        f(&v[c * MERGE_RANGE..v.len().min((c + 1) * MERGE_RANGE)])
    });
    concat(&parts)
}

/// The counts of a sorted list of `(key, count)` with equal keys added up: in parallel on ranges
/// cut where the key changes, so the result is the same at any thread count.
fn add_runs(sorted: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let bounds = cuts(sorted.len(), |i| sorted[i - 1].0 == sorted[i].0);
    let parts = craft_kernel::map_range(bounds.len() - 1, |r| {
        let mut out: Vec<(u64, u64)> = Vec::new();
        for &(k, c) in &sorted[bounds[r]..bounds[r + 1]] {
            match out.last_mut() {
                Some(l) if l.0 == k => l.1 += c,
                _ => out.push((k, c)),
            }
        }
        out
    });
    concat(&parts)
}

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
    craft_kernel::sort_by_key(&mut raw, |e| (e.0, e.1));
    let bounds = cuts(raw.len(), |i| {
        raw[i - 1].0 == raw[i].0 && raw[i - 1].1 == raw[i].1
    });
    let parts = craft_kernel::map_range(bounds.len() - 1, |i| {
        merge_sorted(&raw[bounds[i]..bounds[i + 1]])
    });
    concat(&parts)
}

/// A level laid out as arrays from its merged entries, in parallel chunks: the bins where the bin
/// changes and their starts, and the entries.
fn level_of(merged: &[Raw]) -> Level {
    let parts = craft_kernel::map_range(merged.len().div_ceil(MERGE_RANGE), |c| {
        let lo = c * MERGE_RANGE;
        (lo..merged.len().min(lo + MERGE_RANGE))
            .filter(|&i| i == 0 || merged[i - 1].0 != merged[i].0)
            .map(|i| (merged[i].0, u32::try_from(i).unwrap_or(u32::MAX)))
            .collect::<Vec<_>>()
    });
    let heads: Vec<(u64, u32)> = concat(&parts);
    let mut start: Vec<u32> = heads.iter().map(|h| h.1).collect();
    start.push(u32::try_from(merged.len()).unwrap_or(u32::MAX));
    Level {
        ids: heads.iter().map(|h| h.0).collect(),
        start,
        entries: map_chunks(merged, |s| s.iter().map(|e| (e.1, e.2)).collect()),
    }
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
    pub fn build(cells: &[Cell], world: &World, base: u8) -> Result<Option<Cover>, Diagnostic> {
        Ok(Cover::build_until(cells, world, base, &|| false)?.flatten())
    }

    /// [`Cover::build`] that gives up when `stop` turns true: it is asked before each task of
    /// cells and between the passes, so a stopped build ends within one pass. `None` when it
    /// stopped.
    ///
    /// # Errors
    /// The error of the parallel map.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::option_option,
        reason = "bin numbers are clamped to the grid and areas are non-negative; stopped or built"
    )]
    pub fn build_until(
        cells: &[Cell],
        world: &World,
        base: u8,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Option<Cover>>, Diagnostic> {
        let side = world.side();
        if u32::from(base) + 8 > u32::from(world.log2_side) || base > 23 {
            return Ok(Some(None));
        }
        let bins = i64::from(TILE_BINS) << base;
        let bin = side / bins;
        let origin = [i64::from(world.origin[0]), i64::from(world.origin[1])];
        let starts: Vec<usize> = (0..cells.len()).step_by(CHUNK).collect();
        let parts = craft_kernel::try_map(&starts, |_, &lo| {
            let mut raw: Vec<Raw> = Vec::new();
            if stop() {
                return Ok(raw);
            }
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
        if stop() {
            return Ok(None);
        }
        let mut merged = merge(concat(&parts));
        drop(parts);
        let mut levels: Vec<Level> = Vec::with_capacity(usize::from(base) + 1);
        levels.push(level_of(&merged));
        let mut w = bins as u64;
        for _ in 0..base {
            if stop() {
                return Ok(None);
            }
            let up: Vec<Raw> = map_chunks(&merged, |s| {
                s.iter()
                    .map(|&(id, node, area)| {
                        let (x, y) = (id % w, id / w);
                        ((y / 2) * (w / 2) + x / 2, node, area)
                    })
                    .collect()
            });
            merged = merge(up);
            w /= 2;
            levels.push(level_of(&merged));
        }
        levels.reverse();
        Ok(Some(Some(Cover { base, levels })))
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

    /// The bytes the pyramid holds: its entries, and the numbers and starts of its bins.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.levels
            .iter()
            .map(|l| {
                l.entries.len() * std::mem::size_of::<Entry>()
                    + l.ids.len() * std::mem::size_of::<u64>()
                    + l.start.len() * std::mem::size_of::<u32>()
            })
            .sum()
    }
}

/// Which levels of the colour layer are rasters, and the pyramid that serves them.
#[derive(Debug)]
pub struct Far {
    /// The first level whose tiles are rectangles; the levels above it are rasters.
    pub vector_from: u8,
    /// The pyramid of the raster levels; none when there is no raster level or the world is too
    /// small for its bins (the raster tiles then add up their own cells).
    pub cover: Option<std::sync::Arc<Cover>>,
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
    let parts = craft_kernel::try_map(&starts, |_, &lo| {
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
    let mut keys: Vec<u64> = concat(&parts);
    drop(parts);
    craft_kernel::sort_by_key(&mut keys, |k| *k);
    // The counts per tile of the finest level, then of each level above: a key of a parent is the
    // key of a child shifted right by two, so the list stays sorted and equal keys are neighbours.
    let bounds = cuts(keys.len(), |i| keys[i - 1] == keys[i]);
    let runs = craft_kernel::map_range(bounds.len() - 1, |r| {
        let mut out: Vec<(u64, u64)> = Vec::new();
        for &k in &keys[bounds[r]..bounds[r + 1]] {
            match out.last_mut() {
                Some(l) if l.0 == k => l.1 += 1,
                _ => out.push((k, 1)),
            }
        }
        out
    });
    let mut counts = concat(&runs);
    drop(runs);
    drop(keys);
    let mut most = vec![0u64; usize::from(zmax) + 1];
    for z in (0..=zmax).rev() {
        most[usize::from(z)] = craft_kernel::map_range(counts.len().div_ceil(MERGE_RANGE), |c| {
            counts[c * MERGE_RANGE..counts.len().min((c + 1) * MERGE_RANGE)]
                .iter()
                .map(|x| x.1)
                .max()
                .unwrap_or(0)
        })
        .into_iter()
        .max()
        .unwrap_or(0);
        if z > 0 {
            let up = map_chunks(&counts, |s| s.iter().map(|&(k, c)| (k >> 2, c)).collect());
            counts = add_runs(&up);
        }
    }
    Ok(most)
}

/// The most raster levels finer than the base of the pyramid: such a level adds up its own cells
/// per tile.
pub const WALK_LEVELS: u8 = 2;
/// The most cells a raster tile finer than the base adds up, in multiples of
/// [`crate::hier::tile::VECTOR_MAX`]: `4^WALK_LEVELS`.
pub const WALK_MAX: u64 = 1 << (2 * WALK_LEVELS);

/// Cells of the sample whose median gives the typical size of a cell.
const SAMPLE: usize = 64 * 1024;

impl Far {
    /// The first level whose tiles hold at most `vector_max` cells (the densest tile of each level,
    /// [`densest`]); the levels above it are rasters.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn vector_from(cells: &[Cell], world: &World, vector_max: usize) -> Result<u8, Diagnostic> {
        let most = densest(cells, world)?;
        let limit = u64::try_from(vector_max).unwrap_or(u64::MAX);
        Ok(most
            .iter()
            .position(|m| *m <= limit)
            .map_or(world.zmax.saturating_add(1), |z| {
                u8::try_from(z).unwrap_or(u8::MAX)
            }))
    }

    /// The base of the pyramid for the raster levels `0..=finest`: the finest level whose bin is at
    /// least as wide as a typical cell (the median of the larger side of every cell of an evenly
    /// spaced sample of at most 65 536 cells), so a typical cell meets at most 2 by 2 bins of
    /// the base and the base holds at most about 4 entries per cell; but never more than
    /// [`WALK_LEVELS`] levels above `finest`. A raster level finer than the base adds up its own
    /// cells per tile: the densest tile of level `finest - k` holds at most `4^(k + 1)` times
    /// [`crate::hier::tile::VECTOR_MAX`] cells (a parent adds up its 4 children, and the vector
    /// level below `finest` holds at most the limit), so with the clamp a raster request walks at
    /// most [`WALK_MAX`] times `VECTOR_MAX` cells. When the clamp makes the base finer than a
    /// typical cell, a cell meets more bins: a cell `s` bins wide on its larger side gives at most
    /// `(s + 1)^2` entries at the base.
    #[must_use]
    pub fn base(cells: &[Cell], world: &World, finest: u8) -> u8 {
        let step = cells.len().div_ceil(SAMPLE).max(1);
        let mut sides: Vec<i64> = cells
            .iter()
            .step_by(step)
            .map(|c| {
                (i64::from(c.rect[2]) - i64::from(c.rect[0]))
                    .max(i64::from(c.rect[3]) - i64::from(c.rect[1]))
            })
            .collect();
        if sides.is_empty() {
            return finest;
        }
        let mid = sides.len() / 2;
        let typical = *sides.select_nth_unstable(mid).1;
        let bin = |z: u8| world.side() / (i64::from(TILE_BINS) << z);
        let wide = (0..=finest).rev().find(|&z| bin(z) >= typical).unwrap_or(0);
        wide.max(finest.saturating_sub(WALK_LEVELS))
    }

    /// The raster levels of `cells` over `world` for tiles of at most `vector_max` cells, and the
    /// pyramid with its base from [`Far::base`].
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn build(cells: &[Cell], world: &World, vector_max: usize) -> Result<Far, Diagnostic> {
        let vector_from = Far::vector_from(cells, world, vector_max)?;
        let cover = match vector_from.checked_sub(1) {
            Some(finest) => Cover::build(cells, world, Far::base(cells, world, finest))?
                .map(std::sync::Arc::new),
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

    /// I3: cells as large as a bin of level 0 would put the base at level 0, far under the finest
    /// raster level; the base is clamped to [`WALK_LEVELS`] levels under it, so the densest tile
    /// of every raster level finer than the base holds at most [`WALK_MAX`] times the cells of a
    /// vector tile.
    #[test]
    fn a_raster_level_finer_than_the_base_walks_a_bounded_number_of_cells() {
        // A world of 2^20 DBU and levels 0 to 6; 256 by 256 cells of 4096 DBU side by side, so
        // a tile of level 6 holds 4 by 4 cells and a cell is as wide as a bin of level 0.
        let w = World {
            origin: [0, 0],
            log2_side: 20,
            zmax: 6,
        };
        let side = 4096;
        let cells: Vec<Cell> = (0..256 * 256)
            .map(|k| {
                let (x, y) = (k % 256 * side, k / 256 * side);
                Cell {
                    rect: [x, y, x + side, y + side],
                    node: 1,
                    is_macro: false,
                }
            })
            .collect();
        let vector_max = 16;
        let vector_from = Far::vector_from(&cells, &w, vector_max).unwrap();
        assert_eq!(vector_from, 6, "level 6 holds 16 cells a tile");
        let finest = vector_from - 1;
        let base = Far::base(&cells, &w, finest);
        assert_eq!(base, finest - WALK_LEVELS, "clamped, not level 0");
        let most = densest(&cells, &w).unwrap();
        let limit = WALK_MAX * u64::try_from(vector_max).unwrap();
        for z in base + 1..=finest {
            assert!(
                most[usize::from(z)] <= limit,
                "level {z}: {} cells in a tile, more than {limit}",
                most[usize::from(z)]
            );
        }
        // The bound is tight: the level under the base would walk more.
        assert!(most[usize::from(base)] > limit);
        // Cells smaller than a bin of the finest raster level keep the base there.
        let small: Vec<Cell> = cells
            .iter()
            .map(|c| Cell {
                rect: [c.rect[0], c.rect[1], c.rect[0] + 16, c.rect[1] + 16],
                ..*c
            })
            .collect();
        assert_eq!(Far::base(&small, &w, finest), finest);
    }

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
            let got = craft_kernel::pool::run_at(threads, || merge(raw.clone())).unwrap();
            assert_eq!(got, want, "{threads} threads");
        }
    }
}
