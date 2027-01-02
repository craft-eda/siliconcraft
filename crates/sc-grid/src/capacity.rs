//! Routing capacity per tile and layer from tracks and blocking shapes, and the overflow of a
//! demand map over it.
//!
//! The capacity of a tile on a layer is the number of the layer's tracks in the preferred
//! direction that cross the tile, each counted by the fraction of its length in the tile that
//! no shape blocks: the free track length over the tile's length along the tracks, in fixed
//! point of 1/256 track ([`TRACK_FRAC_BITS`]). This is the `GCell` capacity of CUGR (J. Liu et
//! al., "CUGR: Detailed-Routability-Driven 3D Global Routing with Probabilistic Resource
//! Model", DAC 2020, doi 10.1109/DAC18072.2020.9218646): tracks per `GCell`, with blockages
//! taking away what they cover. Free tracks times the tile's length along them is free track
//! length, the unit of a wire demand such as RUDY, so overflow is demand minus that length.
//!
//! A shape blocks a track over the part of the track where a wire on it would come closer to
//! the shape than the layer allows: where the shape, grown by `bloat` on every side, holds the
//! track's line (strictly inside, so a track exactly `bloat` away stays free). The caller sets
//! `bloat`. Overlapping shapes block a part of a track once: the pieces of each track are
//! merged before they are subtracted.
//!
//! A pad (the metal landing pad of a special via, such as the stack of the power grid) blocks
//! differently: a wire cannot cross it and the pad recurs along the track, so the track is dead
//! for through traffic in every tile the pad, grown by `bloat`, reaches. The track counts as
//! blocked over the whole of each such tile, not over the pad's length. This is the supply rule
//! of TritonRoute-WXL (A. B. Kahng, L. Wang, B. Xu, TCAD 2022, section III-A, "Routing
//! resource modeling", the paragraph "Supply", p. 3, Fig. 3): a via with a wide enclosure
//! blocks its neighbouring tracks, so the supply is adjusted by the track-to-via pitch, the
//! spacing between the enclosure and a neighbouring wire. The paper gives no equation for it;
//! `bloat` is that spacing here. The rule is applied per built tile, so it depends on the tile
//! size of the grid it is built on.
//!
//! Work, per layer: one pass over the shapes counts the tracks each one covers, a scan gives
//! the offset of each shape's pieces, and the pieces are written by index in parallel, then
//! sorted by track (stable parallel sort). The tiles are filled one row of tiles across the
//! tracks at a time in parallel chunks: each row reads its own tracks and pieces, merges the
//! pieces of a track and subtracts them from the tiles, the whole tiles a piece covers through a
//! difference array along the row, so a piece costs O(1) whatever its length. All arithmetic is
//! integer, so the map has the same bits at any thread count. Expanding and de-duplicating the
//! track positions and finding the first track of each row of tiles are serial: they are linear
//! in the tracks of one layer and the rows of the grid (the die side over the pitch and over the
//! tile), small next to the shapes and the tiles.
//!
//! Memory: the map is 4 bytes per tile and layer. Building a layer takes the track positions
//! (4 bytes each, at most [`MAX_TRACKS`]), 16 bytes per shape for the covered tracks and 8 for
//! the offsets, 12 bytes per piece (at most [`MAX_PIECES`]), 8 bytes per tile for the free
//! length and, for a layer with vertical tracks, 8 more for the transpose, and one row array
//! of 8 bytes per tile column per task. Layers are built one at a time, so the working memory
//! is that of the largest layer; with T tasks running it grows by T row arrays only.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Rect};
use craft_core::id::LayerId;
use craft_kernel::{GRAIN as REDUCE_GRAIN, for_chunks_mut, sort_by, tree_reduce};

use crate::codes::{BAD_TRACK_PATTERN, TOO_MANY_PIECES, TOO_MANY_TRACKS};
use crate::rank::{TopShare, rank_desc, top_shares};
use crate::tiles::{Axis, Tile, TileGrid};

/// The most tracks of one layer inside the die. It bounds the memory of the track positions and
/// keeps the free tracks of a tile in a `u32` with [`TRACK_FRAC_BITS`] fractional bits.
pub const MAX_TRACKS: usize = 1 << 23;

/// The fractional bits of a track in [`LayerMap::tracks`]: capacity in 1/256 track.
pub const TRACK_FRAC_BITS: u32 = 8;

/// One in the ratios of [`CapacityMap::derate`]: 10 fractional bits.
pub const RATIO_ONE: u32 = 1 << 10;

/// The most blocked track pieces of one layer (one per shape and covered track). It bounds the
/// memory of the pieces at 12 bytes each.
pub const MAX_PIECES: usize = 1 << 28;

/// The shapes per task.
const GRAIN: usize = 4096;

/// The tiles per task of the row passes, rounded to whole rows.
const TILE_GRAIN: usize = 1 << 14;

/// A track pattern, the type of `craft_db::tracks`.
pub use craft_db::tracks::TrackPattern;

/// The tracks of one routing layer in its preferred direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackLayer {
    /// True when the tracks run along x (their positions are y), false when they run along y.
    pub horizontal: bool,
    /// The patterns; tracks of several patterns at one position count once.
    pub patterns: Vec<TrackPattern>,
    /// A shape blocks a track whose line lies less than `bloat` from it. At least 0.
    pub bloat: Dbu,
}

/// The positions of the tracks of `patterns` in `[lo, hi]`, sorted, each once.
///
/// # Errors
/// `GRD0004` for a pattern of more than one track with a step below 1; `GRD0005` when more
/// than [`MAX_TRACKS`] tracks lie in the span.
pub fn track_positions(
    lo: Dbu,
    hi: Dbu,
    patterns: &[TrackPattern],
) -> Result<Vec<Dbu>, Diagnostic> {
    let (lo, hi) = (i64::from(lo), i64::from(hi));
    let mut ranges = Vec::with_capacity(patterns.len());
    let mut n = 0_usize;
    for p in patterns {
        if p.count == 0 {
            continue;
        }
        if p.count > 1 && p.step < 1 {
            return Err(Diagnostic::new(
                BAD_TRACK_PATTERN,
                format!(
                    "a pattern of {} tracks from {} has the step {}, not at least 1",
                    p.count, p.start, p.step
                ),
            ));
        }
        let (start, step) = (i64::from(p.start), i64::from(p.step).max(1));
        let last = i64::from(p.count) - 1;
        // The first and last k with lo <= start + k step <= hi.
        let k0 = (lo - start).div_euclid(step) + i64::from((lo - start).rem_euclid(step) != 0);
        let (k0, k1) = (k0.max(0), (hi - start).div_euclid(step).min(last));
        if k0 > k1 {
            continue;
        }
        let m = usize::try_from(k1 - k0 + 1).unwrap_or(usize::MAX);
        n = n.saturating_add(m);
        if n > MAX_TRACKS {
            return Err(Diagnostic::new(
                TOO_MANY_TRACKS,
                format!("more than {MAX_TRACKS} tracks of one layer lie in the die"),
            ));
        }
        ranges.push((start, step, k0, k1));
    }
    let mut out = Vec::with_capacity(n);
    for (start, step, k0, k1) in ranges {
        for k in k0..=k1 {
            // Inside `[lo, hi]`, so it fits a `Dbu`.
            #[allow(clippy::cast_possible_truncation, reason = "inside the span")]
            out.push((start + k * step) as Dbu);
        }
    }
    sort_by(&mut out, Ord::cmp);
    out.dedup();
    Ok(out)
}

/// A blocked piece of a track: the track's index and the span along it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Piece {
    track: u32,
    lo: Dbu,
    hi: Dbu,
}

/// The free track length of one layer, before it is counted in tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerFree {
    /// The free track length of each tile in DBU, in tile order.
    pub free: Vec<i64>,
    /// The tracks inside the area.
    pub tracks: usize,
    /// The track length inside the area before blocking, in DBU.
    pub total: i64,
    /// The blocked track length, in DBU.
    pub blocked: i64,
}

/// Per shape and then per pad: the first covered track and the count, with the span along the
/// tracks (a pad's span is widened to whole tiles).
fn covers(
    layer: &TrackLayer,
    along: &Axis,
    tr: &[Dbu],
    shapes: &[Rect],
    pads: &[Rect],
) -> Vec<(u32, u32, Dbu, Dbu)> {
    let bloat = i64::from(layer.bloat.max(0));
    let mut cover = vec![(0_u32, 0_u32, 0, 0); shapes.len() + pads.len()];
    for_chunks_mut(&mut cover, GRAIN, |start, chunk| {
        for (k, c) in chunk.iter_mut().enumerate() {
            let at = start + k;
            let is_pad = at >= shapes.len();
            let r = if is_pad {
                pads[at - shapes.len()]
            } else {
                shapes[at]
            };
            let (a0, a1, c0, c1) = if layer.horizontal {
                (r.lo.x, r.hi.x, r.lo.y, r.hi.y)
            } else {
                (r.lo.y, r.hi.y, r.lo.x, r.hi.x)
            };
            let mut lo = (i64::from(a0) - bloat).max(along.lo());
            let mut hi = (i64::from(a1) + bloat).min(along.hi());
            if lo >= hi {
                continue;
            }
            if is_pad {
                // The pad takes the track over every tile it reaches, whole.
                lo = along.start(along.at(lo));
                hi = along.start(along.last(hi) + 1);
            }
            let (below, above) = (i64::from(c0) - bloat, i64::from(c1) + bloat);
            let k0 = tr.partition_point(|&t| i64::from(t) <= below);
            let k1 = tr.partition_point(|&t| i64::from(t) < above);
            if k1 > k0 {
                // Track indices are below MAX_TRACKS and the span is inside the area.
                #[allow(clippy::cast_possible_truncation, reason = "bounded above")]
                {
                    *c = (k0 as u32, (k1 - k0) as u32, lo as Dbu, hi as Dbu);
                }
            }
        }
    });
    cover
}

/// The free track length of one layer on `grid`: its tracks minus what `shapes` block, exact in
/// DBU per tile, and minus the whole tiles of every track a pad in `pads` blocks (see the module
/// documentation).
#[allow(
    clippy::many_single_char_names,
    reason = "spans and coordinates of the tracks: s, e, t, k, r, n"
)]
///
/// # Errors
/// `GRD0004` and `GRD0005` from [`track_positions`]; `GRD0006` when the shapes cover more than
/// [`MAX_PIECES`] track pieces.
pub fn layer_free(
    grid: &TileGrid,
    layer: &TrackLayer,
    shapes: &[Rect],
    pads: &[Rect],
) -> Result<LayerFree, Diagnostic> {
    let [ax, ay] = grid.axis();
    let (along, cross) = if layer.horizontal { (ax, ay) } else { (ay, ax) };
    #[allow(clippy::cast_possible_truncation, reason = "the area is in Dbu")]
    let tracks = track_positions(cross.lo() as Dbu, cross.hi() as Dbu, &layer.patterns)?;
    let cover = covers(layer, along, &tracks, shapes, pads);
    let tr = &tracks;
    let pieces = pieces(&cover)?;
    drop(cover);
    let rows = row_starts(tr, cross);
    let (na, nc) = (along.n(), cross.n());
    let mut frame = vec![0_i64; na * nc];
    for_chunks_mut(&mut frame, na * (TILE_GRAIN / na).max(1), |start, chunk| {
        // Whole tiles covered per tile of the row, as a difference array.
        let mut diff = vec![0_i64; na + 1];
        for (q, out) in chunk.chunks_mut(na).enumerate() {
            let r = start / na + q;
            let (t0, t1) = (rows[r], rows[r + 1]);
            let n = i64::try_from(t1 - t0).unwrap_or(i64::MAX);
            for (a, v) in out.iter_mut().enumerate() {
                *v = n * along.len(a);
            }
            diff.fill(0);
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TRACKS")]
            let p0 = pieces.partition_point(|p| (p.track as usize) < t0);
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TRACKS")]
            let p1 = pieces.partition_point(|p| (p.track as usize) < t1);
            let mut it = pieces[p0..p1].iter().peekable();
            while let Some(first) = it.next() {
                let (mut s, mut e) = (i64::from(first.lo), i64::from(first.hi));
                loop {
                    match it.peek() {
                        Some(p) if p.track == first.track && i64::from(p.lo) <= e => {
                            e = e.max(i64::from(p.hi));
                            it.next();
                        }
                        _ => {
                            subtract(out, &mut diff, along, s, e);
                            match it.peek() {
                                Some(p) if p.track == first.track => {
                                    (s, e) = (i64::from(p.lo), i64::from(p.hi));
                                    it.next();
                                }
                                _ => break,
                            }
                        }
                    }
                }
            }
            let mut run = 0_i64;
            for (a, v) in out.iter_mut().enumerate() {
                run += diff[a];
                *v -= run * along.len(a);
            }
        }
    });
    drop(pieces);
    let free = if layer.horizontal {
        frame
    } else {
        transpose(grid, &frame)
    };
    let left = sum(&free);
    let total =
        i128::try_from(tracks.len()).unwrap_or(i128::MAX) * i128::from(along.hi() - along.lo());
    Ok(LayerFree {
        free,
        tracks: tracks.len(),
        total: i64::try_from(total).unwrap_or(i64::MAX),
        blocked: i64::try_from(total - left).unwrap_or(i64::MAX),
    })
}

/// Subtracts the merged piece `[s, e)` along the tracks from the tiles of one row: the partial
/// first and last tiles directly, the whole tiles between them as a count through `diff`.
fn subtract(out: &mut [i64], diff: &mut [i64], along: &Axis, s: i64, e: i64) {
    let (c0, c1) = (along.at(s), along.last(e));
    if c0 >= c1 {
        out[c0] -= e - s;
        return;
    }
    out[c0] -= along.start(c0 + 1) - s;
    out[c1] -= e - along.start(c1);
    if c1 > c0 + 1 {
        diff[c0 + 1] += 1;
        diff[c1] -= 1;
    }
}

/// The first track of each row of tiles across the tracks, and the track count at the end. The
/// tracks lie in the area, so the first row starts at track 0.
fn row_starts(tracks: &[Dbu], cross: &Axis) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..cross.n())
        .map(|r| {
            let s = cross.start(r);
            tracks.partition_point(|&t| i64::from(t) < s)
        })
        .collect();
    rows.push(tracks.len());
    rows
}

/// The pieces of every shape, sorted by track and span: `cover` holds per shape the first
/// track, the count and the span along the tracks.
fn pieces(cover: &[(u32, u32, Dbu, Dbu)]) -> Result<Vec<Piece>, Diagnostic> {
    let n = tree_reduce(
        cover,
        REDUCE_GRAIN,
        |s| s.iter().map(|c| u64::from(c.1)).sum::<u64>(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    if n > MAX_PIECES {
        return Err(Diagnostic::new(
            TOO_MANY_PIECES,
            format!(
                "the blocking shapes of one layer cover {n} track pieces, more than {MAX_PIECES}"
            ),
        ));
    }
    // The offset of each shape's pieces: a sum per chunk, a scan over the chunks (one entry
    // per GRAIN shapes) and a parallel fill.
    let mut chunk_start = vec![0_usize; cover.len().div_ceil(GRAIN)];
    for_chunks_mut(&mut chunk_start, 1, |c, out| {
        let s = &cover[c * GRAIN..((c + 1) * GRAIN).min(cover.len())];
        out[0] = s.iter().map(|x| x.1 as usize).sum();
    });
    let mut acc = 0_usize;
    for s in &mut chunk_start {
        (*s, acc) = (acc, acc + *s);
    }
    let mut offsets = vec![0_usize; cover.len()];
    for_chunks_mut(&mut offsets, GRAIN, |start, chunk| {
        let mut acc = chunk_start[start / GRAIN];
        for (k, o) in chunk.iter_mut().enumerate() {
            *o = acc;
            acc += cover[start + k].1 as usize;
        }
    });
    let mut out = vec![Piece::default(); n];
    for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
        // The shape of the first piece of the chunk, then onwards.
        let mut s = offsets.partition_point(|&o| o <= start).saturating_sub(1);
        for (k, p) in chunk.iter_mut().enumerate() {
            let e = start + k;
            while s + 1 < offsets.len() && offsets[s + 1] <= e {
                s += 1;
            }
            let (t0, _, lo, hi) = cover[s];
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TRACKS")]
            let track = t0 + (e - offsets[s]) as u32;
            *p = Piece { track, lo, hi };
        }
    });
    sort_by(&mut out, |a, b| {
        (a.track, a.lo, a.hi).cmp(&(b.track, b.lo, b.hi))
    });
    Ok(out)
}

/// A frame of rows of tiles across vertical tracks (one row per tile column, along y) in tile
/// order.
fn transpose<T: Copy + Default + Send + Sync>(grid: &TileGrid, frame: &[T]) -> Vec<T> {
    let (nx, ny) = (grid.nx(), grid.ny());
    let mut out = vec![T::default(); nx * ny];
    for_chunks_mut(&mut out, nx * (TILE_GRAIN / nx).max(1), |start, chunk| {
        for (r, row) in chunk.chunks_mut(nx).enumerate() {
            let j = start / nx + r;
            for (i, v) in row.iter_mut().enumerate() {
                *v = frame[i * ny + j];
            }
        }
    });
    out
}

fn sum(v: &[i64]) -> i128 {
    tree_reduce(
        v,
        REDUCE_GRAIN,
        |s| s.iter().map(|&x| i128::from(x)).sum::<i128>(),
        |a, b| a + b,
    )
    .unwrap_or(0)
}

/// One layer to build the capacity of.
#[derive(Clone, Copy, Debug)]
pub struct LayerInput<'a> {
    /// The layer.
    pub id: LayerId,
    /// Its tracks.
    pub tracks: &'a TrackLayer,
    /// The shapes that block them, by the free-length fraction.
    pub shapes: &'a [Rect],
    /// The pads that block them whole: the metal of special vias (see the module documentation).
    pub pads: &'a [Rect],
}

/// The capacity of one layer: free tracks per tile in fixed point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerMap {
    /// The layer.
    pub id: LayerId,
    /// True when the tracks run along x.
    pub horizontal: bool,
    /// The free tracks of each tile in tile order, with [`TRACK_FRAC_BITS`] fractional bits:
    /// the free track length over the tile's length along the tracks, rounded down.
    pub tracks: Vec<u32>,
    /// The tracks inside the area.
    pub track_count: usize,
    /// The track length inside the area before blocking, in DBU.
    pub total_dbu: i64,
    /// The blocked track length, in DBU, exact.
    pub blocked_dbu: i64,
}

/// The routing capacity of a grid: one [`LayerMap`] per routing layer, lowest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapacityMap {
    grid: TileGrid,
    layers: Vec<LayerMap>,
}

/// The free tracks of a tile in fixed point: `free` DBU over `len` DBU, rounded down.
fn to_tracks(free: i64, len: i64) -> u32 {
    let v = (i128::from(free.max(0)) << TRACK_FRAC_BITS) / i128::from(len.max(1));
    // At most the tracks of the layer, below 2^(32 - TRACK_FRAC_BITS).
    u32::try_from(v).unwrap_or(u32::MAX)
}

impl CapacityMap {
    /// The capacity of `layers` on `grid`. The layers are built one after the other, each in
    /// parallel by rows of tiles, so the working memory is that of one layer.
    ///
    /// # Errors
    /// The errors of [`layer_free`].
    pub fn build(grid: &TileGrid, layers: &[LayerInput<'_>]) -> Result<CapacityMap, Diagnostic> {
        let mut out = Vec::with_capacity(layers.len());
        for l in layers {
            let f = layer_free(grid, l.tracks, l.shapes, l.pads)?;
            let [ax, ay] = grid.axis();
            let mut tracks = vec![0_u32; grid.len()];
            for_chunks_mut(&mut tracks, TILE_GRAIN, |start, chunk| {
                for (k, v) in chunk.iter_mut().enumerate() {
                    let (i, j) = grid.coords(start + k);
                    let len = if l.tracks.horizontal {
                        ax.len(i)
                    } else {
                        ay.len(j)
                    };
                    *v = to_tracks(f.free[start + k], len);
                }
            });
            out.push(LayerMap {
                id: l.id,
                horizontal: l.tracks.horizontal,
                tracks,
                track_count: f.tracks,
                total_dbu: f.total,
                blocked_dbu: f.blocked,
            });
        }
        Ok(CapacityMap {
            grid: grid.clone(),
            layers: out,
        })
    }

    /// A capacity map from free tracks that the caller counted itself, for example a benchmark
    /// that gives its capacities per tile. `layers` are lowest first, each with one value per
    /// tile of `grid`.
    ///
    /// # Errors
    /// `GRD0007` when a layer does not have one value per tile.
    pub fn from_layers(grid: TileGrid, layers: Vec<LayerMap>) -> Result<CapacityMap, Diagnostic> {
        if let Some(l) = layers.iter().find(|l| l.tracks.len() != grid.len()) {
            return Err(Diagnostic::new(
                crate::codes::LAYER_SIZE,
                format!(
                    "a layer has {} values for a grid of {} tiles",
                    l.tracks.len(),
                    grid.len()
                ),
            ));
        }
        Ok(CapacityMap { grid, layers })
    }

    /// The grid.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }

    /// The layers, lowest first.
    #[must_use]
    pub fn layers(&self) -> &[LayerMap] {
        &self.layers
    }

    /// The free tracks of layer `layer` (an index into [`CapacityMap::layers`]) in tile `tile`,
    /// with [`TRACK_FRAC_BITS`] fractional bits.
    #[must_use]
    pub fn tracks(&self, layer: usize, tile: Tile) -> u32 {
        self.layers[layer].tracks[tile as usize]
    }

    /// The length along its tracks of tile `tile` on layer `layer`, in DBU.
    #[must_use]
    pub fn along(&self, layer: usize, tile: Tile) -> i64 {
        let (i, j) = self.grid.coords(tile as usize);
        let [ax, ay] = self.grid.axis();
        if self.layers[layer].horizontal {
            ax.len(i)
        } else {
            ay.len(j)
        }
    }

    /// The free track length of tile `tile` on layer `layer`, in DBU with
    /// [`TRACK_FRAC_BITS`] fractional bits.
    #[must_use]
    pub fn length(&self, layer: usize, tile: Tile) -> i64 {
        i64::from(self.tracks(layer, tile)) * self.along(layer, tile)
    }

    /// The free track length of layer `layer` over all tiles, in DBU with [`TRACK_FRAC_BITS`]
    /// fractional bits.
    #[must_use]
    pub fn free_total(&self, layer: usize) -> i128 {
        let lm = &self.layers[layer];
        let idx: Vec<usize> = (0..lm.tracks.len().div_ceil(TILE_GRAIN)).collect();
        tree_reduce(
            &idx,
            1,
            |c| {
                c.iter()
                    .flat_map(|&c| c * TILE_GRAIN..((c + 1) * TILE_GRAIN).min(lm.tracks.len()))
                    .map(|t| {
                        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                        let t = t as Tile;
                        i128::from(self.length(layer, t))
                    })
                    .sum::<i128>()
            },
            |a, b| a + b,
        )
        .unwrap_or(0)
    }

    /// The free track length of every tile over all layers, in DBU with [`TRACK_FRAC_BITS`]
    /// fractional bits, in tile order.
    #[must_use]
    pub fn lengths(&self) -> Vec<i64> {
        let mut out = vec![0_i64; self.grid.len()];
        for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
            for (k, v) in chunk.iter_mut().enumerate() {
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let t = (start + k) as Tile;
                *v = (0..self.layers.len()).map(|l| self.length(l, t)).sum();
            }
        });
        out
    }

    /// Keeps the share `ratios[t] / RATIO_ONE` of the free tracks of every tile `t` of layer
    /// `layer`, rounded down; a ratio above [`RATIO_ONE`] counts as one, so the capacity never
    /// grows. This is the soft capacity of `SPRoute` 2.0 (ratio times hard capacity): the
    /// caller decides the ratio of each tile. The track count and the blocked length are the
    /// hard capacity's and stay as they are.
    ///
    /// # Panics
    /// Panics when `ratios` has another length than the grid or `layer` is not a layer.
    pub fn derate(&mut self, layer: usize, ratios: &[u32]) {
        assert_eq!(ratios.len(), self.grid.len(), "one ratio per tile");
        for_chunks_mut(
            &mut self.layers[layer].tracks,
            TILE_GRAIN,
            |start, chunk| {
                for (k, v) in chunk.iter_mut().enumerate() {
                    let r = u64::from(ratios[start + k].min(RATIO_ONE));
                    // The product is below 2^42 and the quotient is at most the old value.
                    *v = u32::try_from((u64::from(*v) * r) >> RATIO_ONE.trailing_zeros())
                        .unwrap_or(u32::MAX);
                }
            },
        );
    }

    /// Takes static demand out of layer `layer`: `count[t] * unit` free tracks (with
    /// [`TRACK_FRAC_BITS`] fractional bits) of every tile `t`, down to none; the capacity never
    /// wraps. This is the static demand of the unified resource model of TritonRoute-WXL: the
    /// demand of fixed objects and pin accesses sits in the tile and counts against its
    /// supply. The track count and the blocked length of the hard capacity stay as they are.
    ///
    /// # Panics
    /// Panics when `count` has another length than the grid or `layer` is not a layer.
    pub fn charge(&mut self, layer: usize, count: &[u32], unit: u32) {
        assert_eq!(count.len(), self.grid.len(), "one count per tile");
        for_chunks_mut(
            &mut self.layers[layer].tracks,
            TILE_GRAIN,
            |start, chunk| {
                for (k, v) in chunk.iter_mut().enumerate() {
                    let d = u64::from(count[start + k]) * u64::from(unit);
                    *v = u32::try_from(u64::from(*v).saturating_sub(d)).unwrap_or(u32::MAX);
                }
            },
        );
    }

    /// [`derate`](Self::derate) with the same `ratio` in every tile, without a ratio array.
    ///
    /// # Panics
    /// Panics when `layer` is not a layer.
    pub fn derate_uniform(&mut self, layer: usize, ratio: u32) {
        let r = u64::from(ratio.min(RATIO_ONE));
        for_chunks_mut(&mut self.layers[layer].tracks, TILE_GRAIN, |_, chunk| {
            for v in chunk.iter_mut() {
                *v = u32::try_from((u64::from(*v) * r) >> RATIO_ONE.trailing_zeros())
                    .unwrap_or(u32::MAX);
            }
        });
    }

    /// The edge view: tile `t` of each layer holds the capacity of the edge between the
    /// centre of the previous tile along the layer's tracks and the centre of `t`, the smaller
    /// of the free tracks of the two tiles (exact where blockage is uniform along a tile,
    /// never above the true count otherwise); the first tile of a row or column has no edge
    /// and holds 0. One value per edge and layer, so the memory is that of the tile map. This
    /// is the resource of NTHU-Route 2.0, NCTU-GR 2.0, `FastRoute` and CUGR: the edge between
    /// two neighbouring `GCell`s. Rows (columns) are independent and run in parallel.
    #[must_use]
    pub fn edges(&self) -> CapacityMap {
        let nx = self.grid.nx();
        let layers = self
            .layers
            .iter()
            .map(|lm| {
                let mut tracks = vec![0_u32; lm.tracks.len()];
                for_chunks_mut(&mut tracks, TILE_GRAIN, |start, chunk| {
                    for (k, v) in chunk.iter_mut().enumerate() {
                        let t = start + k;
                        let (i, j) = (t % nx, t / nx);
                        let prev = if lm.horizontal {
                            (i > 0).then(|| t - 1)
                        } else {
                            (j > 0).then(|| t - nx)
                        };
                        *v = prev.map_or(0, |p| lm.tracks[p].min(lm.tracks[t]));
                    }
                });
                LayerMap {
                    id: lm.id,
                    horizontal: lm.horizontal,
                    tracks,
                    track_count: lm.track_count,
                    total_dbu: lm.total_dbu,
                    blocked_dbu: lm.blocked_dbu,
                }
            })
            .collect();
        CapacityMap {
            grid: self.grid.clone(),
            layers,
        }
    }

    /// The capacity on [`TileGrid::coarsen`] of `fx` by `fy`: a coarse tile holds the free
    /// length of its fine tiles, counted again in tracks of its own length along them.
    #[must_use]
    pub fn coarsen(&self, fx: usize, fy: usize) -> CapacityMap {
        let coarse = self.grid.coarsen(fx, fy);
        let (fx, fy) = (fx.max(1), fy.max(1));
        let (nx, ny) = (self.grid.nx(), self.grid.ny());
        let layers = (0..self.layers.len())
            .map(|l| {
                let lm = &self.layers[l];
                let mut tracks = vec![0_u32; coarse.len()];
                let [cx, cy] = coarse.axis();
                for_chunks_mut(&mut tracks, TILE_GRAIN, |start, chunk| {
                    for (k, v) in chunk.iter_mut().enumerate() {
                        let (ci, cj) = coarse.coords(start + k);
                        let mut free = 0_i64;
                        for j in cj * fy..((cj + 1) * fy).min(ny) {
                            for i in ci * fx..((ci + 1) * fx).min(nx) {
                                #[allow(clippy::cast_possible_truncation, reason = "a tile")]
                                let t = self.grid.index(i, j) as Tile;
                                free += self.length(l, t);
                            }
                        }
                        let len = if lm.horizontal {
                            cx.len(ci)
                        } else {
                            cy.len(cj)
                        };
                        // `free` already has the fractional bits.
                        *v = u32::try_from(free / len.max(1)).unwrap_or(u32::MAX);
                    }
                });
                LayerMap {
                    id: lm.id,
                    horizontal: lm.horizontal,
                    tracks,
                    track_count: lm.track_count,
                    total_dbu: lm.total_dbu,
                    blocked_dbu: lm.blocked_dbu,
                }
            })
            .collect();
        CapacityMap {
            grid: coarse,
            layers,
        }
    }
}

/// A per-tile map of `grid` summed onto [`TileGrid::coarsen`] of `fx` by `fy`, for maps whose
/// values add (demand, overflow).
///
/// # Panics
/// Panics when `values` has another length than the grid.
#[must_use]
pub fn coarsen_sum(grid: &TileGrid, values: &[i64], fx: usize, fy: usize) -> Vec<i64> {
    assert_eq!(values.len(), grid.len(), "one value per tile");
    let coarse = grid.coarsen(fx, fy);
    let (fx, fy) = (fx.max(1), fy.max(1));
    let (nx, ny) = (grid.nx(), grid.ny());
    let mut out = vec![0_i64; coarse.len()];
    for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let (ci, cj) = coarse.coords(start + k);
            *v = (cj * fy..((cj + 1) * fy).min(ny))
                .flat_map(|j| (ci * fx..((ci + 1) * fx).min(nx)).map(move |i| (i, j)))
                .map(|(i, j)| values[grid.index(i, j)])
                .sum();
        }
    });
    out
}

/// A demand map: one fixed-point value per tile of a grid, in tile order, in DBU of wire with
/// `frac_bits` fractional bits.
#[derive(Clone, Copy, Debug)]
pub struct Demand<'a> {
    /// The values.
    pub values: &'a [i64],
    /// The fractional bits of a DBU, below 32.
    pub frac_bits: u32,
}

/// The overflow of a demand map over a capacity map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverflowStats {
    /// The number of tiles.
    pub tiles: usize,
    /// The capacity of all tiles in um of track.
    pub capacity_um: f64,
    /// The demand of all tiles in um of wire.
    pub demand_um: f64,
    /// The sum over tiles of the demand above the capacity, in um.
    pub overflow_um: f64,
    /// The tiles whose demand is above their capacity.
    pub overflow_tiles: usize,
    /// The largest overflow of one tile in um.
    pub peak_overflow_um: f64,
    /// Its column and row, the first in tile order on a tie.
    pub peak_overflow_tile: (usize, usize),
    /// The largest demand over capacity of a tile with capacity.
    pub peak_utilisation: f64,
    /// Its column and row, the first in tile order on a tie.
    pub peak_utilisation_tile: (usize, usize),
    /// The mean utilisation of the 0.5, 1, 2 and 5 percent of the tiles with capacity that
    /// have the highest utilisation ([`crate::rank::TOP_PER_MILLE`]).
    pub top: [TopShare; 4],
    /// The tiles with demand and no capacity, left out of the utilisation.
    pub blocked_with_demand: usize,
}

/// The overflow of each tile: the demand above the capacity `lengths` (DBU with
/// [`TRACK_FRAC_BITS`] fractional bits, [`CapacityMap::lengths`]), in the fixed point of the
/// demand, in tile order.
///
/// # Panics
/// Panics when `lengths` has another length than the demand.
#[must_use]
pub fn overflow_map(demand: Demand<'_>, lengths: &[i64]) -> Vec<i64> {
    assert_eq!(lengths.len(), demand.values.len(), "one capacity per tile");
    let mut out = vec![0_i64; lengths.len()];
    for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let t = start + k;
            let d = i128::from(demand.values[t]) << TRACK_FRAC_BITS;
            let c = i128::from(lengths[t]) << demand.frac_bits;
            // At most the demand, which is an `i64`.
            #[allow(clippy::cast_possible_truncation, reason = "at most the demand")]
            {
                *v = ((d - c).max(0) >> TRACK_FRAC_BITS) as i64;
            }
        }
    });
    out
}

/// The utilisation of the tiles: demand over capacity; a tile without capacity is infinite with
/// demand and NaN without.
fn utilisation(demand: Demand<'_>, lengths: &[i64]) -> Vec<(f64, usize)> {
    let mut util: Vec<(f64, usize)> = vec![(0.0, 0); lengths.len()];
    for_chunks_mut(&mut util, TILE_GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let t = start + k;
            let num = i128::from(demand.values[t]) << TRACK_FRAC_BITS;
            #[allow(clippy::cast_precision_loss, reason = "a ratio for reporting")]
            let u = if lengths[t] > 0 {
                num as f64 / (i128::from(lengths[t]) << demand.frac_bits) as f64
            } else if num > 0 {
                f64::INFINITY
            } else {
                f64::NAN
            };
            *v = (u, t);
        }
    });
    util
}

/// The use of one layer: demand over free track length of the tiles that have capacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerUse {
    /// The tiles with capacity on the layer.
    pub tiles: usize,
    /// The 95th percentile of the use over those tiles: the smallest value that at least 95
    /// percent of them do not exceed. 0 without such a tile.
    pub p95: f64,
    /// The largest use. 0 without such a tile.
    pub peak: f64,
}

/// The use of layer `layer` by `demand`, one value per tile in DBU of wire (an edge demand as the
/// router keeps it). A tile without capacity is left out. Parallel per chunk of tiles, ranked
/// with [`rank_desc`], so the result does not depend on the thread count.
///
/// # Panics
/// Panics when `demand` has another length than the grid or `layer` is not a layer.
#[must_use]
pub fn layer_use(cap: &CapacityMap, layer: usize, demand: &[u32]) -> LayerUse {
    assert_eq!(demand.len(), cap.grid().len(), "one demand per tile");
    assert!(layer < cap.layers().len(), "a layer of the map");
    let mut util: Vec<(f64, usize)> = vec![(f64::NEG_INFINITY, 0); demand.len()];
    for_chunks_mut(&mut util, TILE_GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let t = start + k;
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let len = cap.length(layer, t as Tile);
            #[allow(clippy::cast_precision_loss, reason = "a ratio for reporting")]
            let u = if len > 0 {
                ((i128::from(demand[t]) << TRACK_FRAC_BITS) as f64) / len as f64
            } else {
                f64::NEG_INFINITY
            };
            *v = (u, t);
        }
    });
    rank_desc(&mut util);
    // Descending, so the tiles without capacity are last.
    let n = util.partition_point(|v| v.0.is_finite());
    if n == 0 {
        return LayerUse {
            tiles: 0,
            p95: 0.0,
            peak: 0.0,
        };
    }
    LayerUse {
        tiles: n,
        p95: util[n - (n * 95).div_ceil(100)].0,
        peak: util[0].0,
    }
}

/// The overflow statistics of `demand` over the capacity `cap` with `dbu_per_um` database units
/// per micron.
///
/// Sums are integer; the utilisations are ranked with [`rank_desc`] and the shares averaged
/// with [`top_shares`], so the result does not depend on the thread count.
///
/// # Panics
/// Panics when the demand has another length than the grid.
#[must_use]
pub fn overflow_stats(cap: &CapacityMap, demand: Demand<'_>, dbu_per_um: u32) -> OverflowStats {
    let grid = cap.grid();
    let lengths = cap.lengths();
    let over = overflow_map(demand, &lengths);
    let overflow_tiles = tree_reduce(
        &over,
        REDUCE_GRAIN,
        |s| s.iter().filter(|&&x| x > 0).count(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    // The largest overflow, the first tile on a tie: per chunk, then over the chunks in order.
    let mut best = vec![(0_i64, 0_usize); over.len().div_ceil(TILE_GRAIN)];
    for_chunks_mut(&mut best, 1, |c, out| {
        let lo = c * TILE_GRAIN;
        let s = &over[lo..(lo + TILE_GRAIN).min(over.len())];
        out[0] = s.iter().enumerate().fold(
            (i64::MIN, lo),
            |b, (k, &v)| if v > b.0 { (v, lo + k) } else { b },
        );
    });
    let (peak_v, peak_t) = best.iter().fold(
        (0_i64, 0_usize),
        |b, &(v, t)| if v > b.0 { (v, t) } else { b },
    );
    let mut util = utilisation(demand, &lengths);
    let blocked_with_demand = tree_reduce(
        &util,
        REDUCE_GRAIN,
        |s| s.iter().filter(|v| v.0.is_infinite()).count(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    // Tiles without capacity carry no utilisation: they rank last and are cut off.
    for_chunks_mut(&mut util, TILE_GRAIN, |_, chunk| {
        for v in chunk {
            if !v.0.is_finite() {
                v.0 = f64::NEG_INFINITY;
            }
        }
    });
    rank_desc(&mut util);
    let finite = tree_reduce(
        &util,
        REDUCE_GRAIN,
        |s| s.iter().filter(|v| v.0.is_finite()).count(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    util.truncate(finite);
    let (pu, pt) = util.first().map_or((0.0, 0), |v| (v.0, v.1));
    let dbu = f64::from(dbu_per_um);
    #[allow(clippy::cast_precision_loss, reason = "lengths for reporting")]
    let um = |v: i128, frac: u32| v as f64 / f64::from(1_u32 << frac) / dbu;
    OverflowStats {
        tiles: grid.len(),
        capacity_um: um(sum(&lengths), TRACK_FRAC_BITS),
        demand_um: um(sum(demand.values), demand.frac_bits),
        overflow_um: um(sum(&over), demand.frac_bits),
        overflow_tiles,
        peak_overflow_um: um(i128::from(peak_v), demand.frac_bits),
        peak_overflow_tile: grid.coords(peak_t),
        peak_utilisation: pu,
        peak_utilisation_tile: grid.coords(pt),
        top: top_shares(&util),
        blocked_with_demand,
    }
}
