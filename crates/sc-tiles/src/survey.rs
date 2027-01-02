//! What one pass over the shapes of a design says about it: the layers with their counts and
//! sizes, the box, the heights of the instances and the notes. The grid and the metadata of the
//! tiles come from it, for the builder of the whole pyramid (`build.rs`) and for the tiles that are
//! built when they are asked for (`on_demand.rs`).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "sizes and corners are database units (i32) and levels are below 41"
)]

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_core::geom::Rect;
use craft_db::Design;
use rayon::prelude::*;

use crate::build::{MAX_ZMAX, content_id, meta_notes, size_level, span};
use crate::container::Meta;
use crate::geometry::{Leaf, Notes, Shapes, tech_table};
use crate::{BuildOptions, Kind, Layer, TILE_PX, World};

const MIN_LOG2_SIDE: u8 = 9;
/// The most parts of a design whose statistics are held at once.
const PARTS: usize = 256;
/// The box of nothing.
const NO_BOX: [i64; 4] = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];

/// Steps of the size histogram per octave.
const SIZE_STEPS: usize = 8;
/// Buckets of the size histogram: 32 octaves of 32-bit sizes.
const SIZE_BUCKETS: usize = 32 * SIZE_STEPS;

/// The histogram bucket of a size (at least 1).
fn size_bucket(v: i64) -> usize {
    let v = v.clamp(1, i64::from(i32::MAX)) as u64;
    let octave = 63 - v.leading_zeros() as usize;
    let into = ((v - (1 << octave)) * SIZE_STEPS as u64) >> octave;
    octave * SIZE_STEPS + into as usize
}

/// The middle of a bucket, in the size unit.
fn size_of_bucket(b: usize) -> u32 {
    let (octave, into) = (b / SIZE_STEPS, (b % SIZE_STEPS) as u64);
    let base = 1u64 << octave;
    let step = (base / SIZE_STEPS as u64).max(1);
    u32::try_from((base + into * base / SIZE_STEPS as u64 + step / 2).min(u64::from(u32::MAX)))
        .unwrap_or(u32::MAX)
}

/// The rectangles of one layer.
struct LayerStats {
    count: u64,
    /// The smallest of their widths and heights.
    min_dim: i64,
    /// The histograms of the width and of the height.
    sizes: Box<[[u64; SIZE_BUCKETS]; 2]>,
}

impl LayerStats {
    fn new() -> Self {
        Self {
            count: 0,
            min_dim: i64::MAX,
            sizes: Box::new([[0; SIZE_BUCKETS]; 2]),
        }
    }

    fn merge(&mut self, o: &LayerStats) {
        self.count += o.count;
        self.min_dim = self.min_dim.min(o.min_dim);
        for (a, b) in self.sizes.iter_mut().zip(o.sizes.iter()) {
            for (x, y) in a.iter_mut().zip(b) {
                *x += y;
            }
        }
    }

    /// The middle size of an axis (the median, from a histogram with eight steps per octave, so
    /// within about 6 percent). Width and height are taken apart, so the pair of a layer with
    /// mixed shapes is not the size of one rectangle.
    fn median(&self, axis: usize) -> u32 {
        let mut seen = 0u64;
        for (b, n) in self.sizes[axis].iter().enumerate() {
            seen += n;
            if self.count > 0 && seen * 2 >= self.count {
                return size_of_bucket(b);
            }
        }
        0
    }
}

/// The statistics of a set of rectangles. They are counts, least and largest values, so two parts
/// add up to the same whole in any order.
///
/// Memory: two histograms of 2 KiB for each layer and a count for each height of an instance; it
/// does not grow with the number of rectangles.
pub(crate) struct Stats {
    layers: BTreeMap<Layer, LayerStats>,
    bbox: [i64; 4],
    heights: BTreeMap<i32, u64>,
}

impl Stats {
    fn new() -> Self {
        Self {
            layers: BTreeMap::new(),
            bbox: NO_BOX,
            heights: BTreeMap::new(),
        }
    }

    fn add(&mut self, leaves: &[Leaf]) {
        for run in leaves.chunk_by(|a, b| a.layer == b.layer) {
            let layer = run[0].layer;
            let of = self.layers.entry(layer).or_insert_with(LayerStats::new);
            for l in run {
                let r = l.rect.map(i64::from);
                let (w, h) = (r[2] - r[0], r[3] - r[1]);
                of.count += 1;
                of.min_dim = of.min_dim.min(w.min(h));
                of.sizes[0][size_bucket(w)] += 1;
                of.sizes[1][size_bucket(h)] += 1;
                self.bbox = join(self.bbox, r);
                if layer == Layer::INSTANCES {
                    *self.heights.entry(l.rect[3] - l.rect[1]).or_insert(0) += 1;
                }
            }
        }
    }

    fn merge(mut self, o: Stats) -> Stats {
        for (layer, stats) in o.layers {
            self.layers
                .entry(layer)
                .or_insert_with(LayerStats::new)
                .merge(&stats);
        }
        self.bbox = join(self.bbox, o.bbox);
        for (h, n) in o.heights {
            *self.heights.entry(h).or_insert(0) += n;
        }
        self
    }

    /// The statistics of `leaves`. They are cut into at most one slice per worker thread, which
    /// bounds the histograms that are alive.
    pub(crate) fn of_leaves(leaves: &[Leaf]) -> Stats {
        let workers = craft_kernel::pool::threads().max(1);
        let part = |slice: &[Leaf]| {
            let mut s = Stats::new();
            s.add(slice);
            s
        };
        craft_kernel::reduce::tree_reduce(
            leaves,
            leaves.len().div_ceil(workers).max(1),
            part,
            Stats::merge,
        )
        .unwrap_or_else(Stats::new)
    }

    /// The statistics and the notes of the shapes of `d`, with no rectangle kept.
    fn of_design(d: &Design) -> (Stats, Notes) {
        let shapes = Shapes::of(d);
        let (stats, notes) = craft_kernel::reduce::tree_reduce(
            &shapes.jobs,
            shapes.jobs.len().div_ceil(PARTS).max(1),
            |jobs| {
                let (mut stats, mut notes) = (Stats::new(), Notes::default());
                for job in jobs {
                    notes = notes.merge(shapes.each(*job, |leaves| stats.add(leaves)));
                }
                (stats, notes)
            },
            |a, b| (a.0.merge(b.0), a.1.merge(b.1)),
        )
        .unwrap_or_else(|| (Stats::new(), Notes::default()));
        (stats, Notes::of(d).merge(notes))
    }

    /// The layers with rectangles, in order.
    pub(crate) fn layers(&self) -> Vec<Layer> {
        self.layers.keys().copied().collect()
    }

    /// The number of rectangles of each layer, parallel to [`Stats::layers`].
    pub(crate) fn counts(&self) -> Vec<u64> {
        self.layers.values().map(|l| l.count).collect()
    }

    /// The typical width and height of each layer, parallel to [`Stats::layers`].
    pub(crate) fn sizes(&self) -> Vec<[u32; 2]> {
        self.layers
            .values()
            .map(|l| [l.median(0), l.median(1)])
            .collect()
    }

    /// The smallest width or height of each layer, parallel to [`Stats::layers`].
    pub(crate) fn min_dims(&self) -> Vec<i64> {
        self.layers.values().map(|l| l.min_dim).collect()
    }

    /// The number of rectangles of each kind that has any.
    pub(crate) fn kinds(&self) -> Vec<(Kind, u64)> {
        let mut by: BTreeMap<Kind, u64> = BTreeMap::new();
        for (layer, l) in &self.layers {
            *by.entry(layer.kind).or_insert(0) += l.count;
        }
        by.into_iter().collect()
    }

    /// The technology layers the rectangles refer to: one more than the largest index.
    pub(crate) fn tech_len(&self) -> usize {
        self.layers
            .keys()
            .filter(|l| l.kind.has_tech() && l.tech != Layer::NONE)
            .map(|l| usize::from(l.tech) + 1)
            .max()
            .unwrap_or(0)
    }

    /// The world that holds the rectangles and the die, with the level at which the instances are
    /// legible as its finest, and the median height of an instance.
    pub(crate) fn world(&self, die: Option<Rect>) -> (World, i64) {
        let mut bbox = self.bbox;
        if let Some(die) = die {
            bbox = join(
                bbox,
                [die.lo.x, die.lo.y, die.hi.x, die.hi.y].map(i64::from),
            );
        }
        if bbox[0] == i64::MAX {
            return (
                World {
                    origin: [0, 0],
                    log2_side: MIN_LOG2_SIDE,
                    zmax: 0,
                },
                1,
            );
        }
        let extent = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]).max(1);
        let mut log2_side = MIN_LOG2_SIDE;
        while (1i64 << log2_side) < extent {
            log2_side += 1;
        }
        let cap = MAX_ZMAX.min(log2_side);
        let median = self.median_height();
        let zmax = median.map_or(cap.min(6), |median| {
            let side = 1i64 << log2_side;
            // smallest z with median * TILE_PX * 2^z / side >= 16
            let mut z = 0u8;
            while z < cap && (median * TILE_PX) << z < 16 * side {
                z += 1;
            }
            z
        });
        (
            World {
                // The box minimum fits i32 because every rectangle and the die do.
                origin: [bbox[0] as i32, bbox[1] as i32],
                log2_side,
                zmax,
            },
            median.unwrap_or(1),
        )
    }

    /// The median height of the instances, at least 1; the upper one of an even number.
    fn median_height(&self) -> Option<i64> {
        let mid = self.heights.values().sum::<u64>() / 2;
        let mut seen = 0u64;
        for (h, n) in &self.heights {
            seen += n;
            if seen > mid {
                return Some(i64::from(*h).max(1));
            }
        }
        None
    }
}

/// The box around two boxes.
fn join(a: [i64; 4], b: [i64; 4]) -> [i64; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// What the tiles of a design are built from when they are asked for: the grid and what decides
/// how a layer is drawn, with the metadata that a client reads. It comes from passes that keep no
/// rectangle.
pub struct Survey {
    pub(crate) meta: Meta,
    /// For each layer of the metadata, the first level that is a list in every tile.
    pub(crate) vector_from: Vec<u8>,
    /// An instance taller than this is drawn as a vector over a raster.
    pub(crate) macro_h: i64,
    pub(crate) feature_cap: usize,
}

impl Survey {
    /// The survey of `design`. The content id is made from `source`, which names the design (the
    /// hash of its checkpoint), since no tile exists that it could be made from. Runs on the
    /// current rayon pool.
    #[must_use]
    pub fn of(design: &Design, source: &[u8], opts: &BuildOptions) -> Survey {
        let (stats, notes) = Stats::of_design(design);
        let (world, median_h) = stats.world(design.die);
        let layers = stats.layers();
        let mut groups: Vec<u16> = layers.iter().map(|l| l.group()).collect();
        groups.sort_unstable();
        groups.dedup();
        let mut meta = Meta {
            content_id: [0; 32],
            world,
            die: design.die.map(|d| [d.lo.x, d.lo.y, d.hi.x, d.hi.y]),
            dbu_per_micron: design
                .libs
                .as_deref()
                .map_or(0, craft_db::LibSet::dbu_per_micron),
            groups,
            layers,
            layer_sizes: stats.sizes(),
            layer_counts: stats.counts(),
            // Not known before the tiles are built.
            group_bytes: Vec::new(),
            tech: tech_table(design, stats.tech_len()),
            tile_count: 0,
            notes: meta_notes(&notes.list(), opts.feature_cap),
        };
        let mut h = blake3::Hasher::new();
        h.update(b"sctiles-on-demand-v1");
        h.update(&crate::BUILDER_VERSION.to_le_bytes());
        h.update(&(opts.feature_cap as u64).to_le_bytes());
        h.update(&content_id(&meta, &[]));
        h.update(source);
        meta.content_id = *h.finalize().as_bytes();
        let vector_from = vector_from(design, &meta, &stats.min_dims(), opts.feature_cap);
        Survey {
            meta,
            vector_from,
            macro_h: 4 * median_h,
            feature_cap: opts.feature_cap,
        }
    }

    /// The metadata: that of the archive of the design, but for a content id of its own, a finest
    /// level that dense tiles do not deepen, and no sizes and number of the tiles.
    #[must_use]
    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    /// About the most bytes one tile takes while it is built: a raster for each layer. A layer
    /// that is still a list holds at most twice the feature cap of rectangles, which at the
    /// default cap is of about the same size.
    #[must_use]
    pub fn build_bytes_per_tile(&self) -> usize {
        self.meta.layers.len() * crate::RASTER_LEN
    }
}

/// Tiles along a side of a block of counters.
const BLOCK: u32 = 32;

/// The rectangles in each tile of one level, for one layer. The counters exist where there is
/// something to count.
struct Tally {
    z: u8,
    blocks: Vec<OnceLock<Box<[AtomicU32]>>>,
}

impl Tally {
    fn new(z: u8) -> Self {
        let side = (1usize << z).div_ceil(BLOCK as usize);
        Self {
            z,
            blocks: (0..side * side).map(|_| OnceLock::new()).collect(),
        }
    }

    /// Counts a rectangle over the tiles `[x0, y0, x1, y1]`, inclusive.
    fn add(&self, [x0, y0, x1, y1]: [u32; 4]) {
        let side = (1u32 << self.z).div_ceil(BLOCK);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let block = (y / BLOCK * side + x / BLOCK) as usize;
                let counts = self.blocks[block]
                    .get_or_init(|| (0..BLOCK * BLOCK).map(|_| AtomicU32::new(0)).collect());
                counts[(y % BLOCK * BLOCK + x % BLOCK) as usize].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn most(&self) -> u32 {
        let counts = self.blocks.iter().filter_map(OnceLock::get);
        let all = counts.flat_map(|b| b.iter().map(|n| n.load(Ordering::Relaxed)));
        all.max().unwrap_or(0)
    }
}

/// For each layer, the first level that is a list in every tile, as the builder of the pyramid
/// decides it (`decide` in `build.rs`): the shapes are large enough there and no tile holds more
/// than `cap` of them. Only the layers that can hold as many are counted, which takes a second
/// pass over the shapes. A rectangle that an object has twice in a tile counts twice here and once in
/// the pyramid.
fn vector_from(d: &Design, meta: &Meta, min_dims: &[i64], cap: usize) -> Vec<u8> {
    let world = &meta.world;
    let by_size: Vec<u8> = min_dims.iter().map(|m| size_level(world, *m)).collect();
    let tallies: Vec<Vec<Tally>> = by_size
        .iter()
        .zip(&meta.layer_counts)
        .map(|(from, count)| {
            let levels = if *count > cap as u64 {
                *from..world.zmax
            } else {
                0..0
            };
            levels.map(Tally::new).collect()
        })
        .collect();
    if tallies.iter().any(|t| !t.is_empty()) {
        let shapes = Shapes::of(d);
        shapes.jobs.par_iter().for_each(|job| {
            // The notes are those of the first pass.
            let _ = shapes.each(*job, |leaves| {
                for run in leaves.chunk_by(|a, b| a.layer == b.layer) {
                    let Ok(slot) = meta.layers.binary_search(&run[0].layer) else {
                        continue;
                    };
                    for tally in &tallies[slot] {
                        for leaf in run {
                            tally.add(span(world, tally.z, leaf.rect));
                        }
                    }
                }
            });
        });
    }
    let over = |t: &&Tally| t.most() as usize > cap;
    by_size
        .iter()
        .zip(&tallies)
        .map(|(from, levels)| levels.iter().rev().find(over).map_or(*from, |t| t.z + 1))
        .collect()
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn size_buckets_round_trip_within_a_step() {
        for v in [
            1i64,
            2,
            3,
            7,
            8,
            9,
            100,
            460,
            2720,
            65_536,
            1_000_003,
            i64::from(i32::MAX),
        ] {
            let m = i64::from(size_of_bucket(size_bucket(v)));
            // Within one step of the octave (an eighth) of the value.
            assert!((m - v).abs() <= (v / 8).max(1), "{v} -> {m}");
        }
        // Buckets are ordered like the sizes.
        assert!(size_bucket(100) < size_bucket(101 + 100 / 8));
        assert_eq!(size_bucket(0), size_bucket(1));
    }
}
