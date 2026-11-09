//! A region index over the items of the check (shapes, maximal rectangles, boundary edges),
//! per layer.
//!
//! One uniform bin grid per layer over the area of the layout. The built items are a counting
//! sort into a compressed layout: one `u64` offset per bin (the bins of all layers in one
//! numbering, row by row) and one `u32` item number per bin an item touches, ascending within a
//! bin. A query reads one contiguous run of entries per bin row. Memory grows with the items and
//! the bins they touch, not with the area, at 4 bytes per entry. The build counts the entries per
//! bin (atomic adds), scans the counts, places every item at a cursor of its bins (atomic
//! decrements) and sorts each bin, in parallel tasks over items and over bins; the layout is the
//! same at any thread count. Items added after the build (edits) are kept in an ordered map from
//! (layer, bin row, bin column, item) keys, so a query reads the added items of its bins only and
//! an edit costs its own items, never the design; [`crate::Engine::compact`] folds them in.
//!
//! The bin side of a layer is a speed choice with no effect on a result: about eight items of
//! the layer per bin, and at least the rule distance of the layer. A common side would put the
//! dense lower layers in bins as wide as the rules of the top layers.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "bin numbers are clamped to the grid and below 2^40; entry and item counts are below 2^32"
)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_kernel::{for_chunks_mut, for_ranges_mut, map_range, try_map};

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ItemKind {
    /// A shape, by its index.
    Shape(u32),
    /// A maximal rectangle: polygon and index in its list.
    MaxRect(u32, u32),
    /// A boundary edge: polygon, loop and index in the loop.
    Edge(u32, u32, u32),
}

/// One item of the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Item {
    /// The layer.
    pub layer: u16,
    /// The bounding rectangle (an edge has no extent across).
    pub rect: Rect,
    /// What it is.
    pub kind: ItemKind,
}

/// The items per task of the build.
const GRAIN: usize = 1 << 14;

/// The bins of one layer.
#[derive(Clone, Copy, Debug)]
struct Grid {
    bin: i64,
    cols: i64,
    rows: i64,
    /// The number of the first bin of the layer.
    base: usize,
}

/// The bins: a uniform grid per layer over the area, and for every bin the numbers of the
/// entries (shapes or items) that touch it, in a compressed layout. It is the layout of the
/// region index ([`Index`]) and of the shape store ([`crate::store::Store`]).
#[derive(Clone, Debug, Default)]
pub struct Bins {
    origin: Point,
    grids: Vec<Grid>,
    /// The first entry of every bin, and the total: bins of all layers in one numbering.
    offsets: Vec<u64>,
    /// The entries of the bins, ascending within a bin.
    keys: Vec<u32>,
}

/// The index.
#[derive(Clone, Debug, Default)]
pub struct Index {
    bins: Bins,
    items: Vec<Item>,
    extra: Vec<Item>,
    /// The added items by key: (key, index into `extra`).
    extra_keys: BTreeSet<(u64, u32)>,
    /// Added items on a layer without a grid.
    extra_loose: Vec<u32>,
}

/// True when `a` and `b` meet (closed intervals).
#[must_use]
pub fn meets(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

impl Bins {
    /// The bins of `n` entries, entry `i` on the layer and rectangle `at(i)`, over `area`;
    /// `min_bin` is the smallest bin side per layer (a layer past its end takes 1).
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::too_many_lines,
        reason = "bin counts are bounded below 2^20 per axis; the passes of the counting sort in order"
    )]
    pub fn build(
        n: usize,
        at: impl Fn(usize) -> (u16, Rect) + Sync,
        area: Rect,
        min_bin: &[i64],
    ) -> Result<Bins, Diagnostic> {
        let w = area.width().max(1);
        let h = area.height().max(1);
        let mut ix = Bins {
            origin: area.lo,
            grids: Vec::new(),
            offsets: Vec::new(),
            keys: Vec::new(),
        };
        let chunks: Vec<(usize, usize)> = (0..n)
            .step_by(GRAIN)
            .map(|s| (s, (s + GRAIN).min(n)))
            .collect();
        let counts = try_map(&chunks, |_, &(s, e)| {
            let mut n = vec![0u64; min_bin.len()];
            for i in s..e {
                let l = usize::from(at(i).0);
                if l >= n.len() {
                    n.resize(l + 1, 0);
                }
                n[l] += 1;
            }
            Ok(n)
        })?;
        let layers = counts
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(min_bin.len());
        ix.grids = (0..layers)
            .map(|l| {
                let n: u64 = counts.iter().map(|c| c.get(l).map_or(0, |x| *x)).sum();
                let target = ((w as f64 * h as f64) / (n.max(1) as f64 / 8.0)).sqrt();
                let floor = min_bin.get(l).copied().unwrap_or(1).max(1);
                let mut bin = (target as i64).max(floor);
                while (w / bin + 1) > (1 << 20) || (h / bin + 1) > (1 << 20) {
                    bin *= 2;
                }
                Grid {
                    bin,
                    cols: w / bin + 1,
                    rows: h / bin + 1,
                    base: 0,
                }
            })
            .collect();
        // Bins of all layers in one numbering: layer base, then row-major.
        let mut nbins = 0usize;
        for g in &mut ix.grids {
            g.base = nbins;
            nbins += (g.cols * g.rows) as usize;
        }
        // Counting sort of the (bin, entry) pairs. Pass 1: the entries per bin, by atomic adds
        // (a sum does not depend on the order).
        let counts: Vec<AtomicU32> = map_range(nbins, |_| AtomicU32::new(0));
        try_map(&chunks, |_, &(s, e)| {
            for i in s..e {
                let (layer, rect) = at(i);
                ix.for_bins(layer, rect, |b| {
                    counts[b].fetch_add(1, Ordering::Relaxed);
                });
            }
            Ok(())
        })?;
        // The end of every bin; the cursors of pass 2 start there and count down to the start.
        let ends = ends_of(&counts);
        drop(counts);
        let total = ends.last().copied().unwrap_or(0) as usize;
        let cursor: Vec<AtomicU64> = map_range(nbins + 1, |b| {
            AtomicU64::new(if b < nbins { ends[b] } else { 0 })
        });
        drop(ends);
        let slots: Vec<AtomicU32> = map_range(total, |_| AtomicU32::new(0));
        try_map(&chunks, |_, &(s, e)| {
            for i in s..e {
                let (layer, rect) = at(i);
                ix.for_bins(layer, rect, |b| {
                    let pos = cursor[b].fetch_sub(1, Ordering::Relaxed) - 1;
                    slots[pos as usize].store(i as u32, Ordering::Relaxed);
                });
            }
            Ok(())
        })?;
        // After pass 2 the cursor of a bin is its start; the last entry is the total.
        let mut offsets: Vec<u64> = map_range(nbins + 1, |b| cursor[b].load(Ordering::Relaxed));
        drop(cursor);
        offsets[nbins] = total as u64;
        let mut keys: Vec<u32> = map_range(total, |k| slots[k].load(Ordering::Relaxed));
        drop(slots);
        // Entries arrive in any order within a bin; sort each bin so the layout is the same at
        // any thread count. Tasks of about GRAIN entries, cut at bin edges.
        let cuts = cut_bins(&offsets, GRAIN as u64);
        let bounds: Vec<usize> = cuts.iter().map(|&c| offsets[c] as usize).collect();
        for_ranges_mut(&mut keys, &bounds, |k, slice| {
            let base = bounds[k];
            for b in cuts[k]..cuts[k + 1] {
                slice[offsets[b] as usize - base..offsets[b + 1] as usize - base].sort_unstable();
            }
        });
        ix.keys = keys;
        ix.offsets = offsets;
        Ok(ix)
    }

    /// Calls `f` with the number of every bin a rectangle on `layer` touches, row by row.
    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    fn for_bins(&self, layer: u16, rect: Rect, mut f: impl FnMut(usize)) {
        if let Some((c0, c1, r0, r1)) = self.span(layer, rect) {
            let g = &self.grids[usize::from(layer)];
            for r in r0..=r1 {
                for c in c0..=c1 {
                    f(g.base + (r * g.cols + c) as usize);
                }
            }
        }
    }

    /// Consecutive bin ranges of about `grain` entries each, as (first, end) bin numbers: tasks
    /// of about equal cost.
    #[must_use]
    pub fn ranges(&self, grain: usize) -> Vec<(usize, usize)> {
        let cuts = cut_bins(&self.offsets, grain as u64);
        cuts.windows(2).map(|c| (c[0], c[1])).collect()
    }

    /// The number of layers with a grid.
    #[must_use]
    pub fn layers(&self) -> usize {
        self.grids.len()
    }

    /// The number of bins.
    #[must_use]
    pub fn bins(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// The entries of bin `b`, ascending.
    #[must_use]
    pub fn bin(&self, b: usize) -> &[u32] {
        &self.keys[self.offsets[b] as usize..self.offsets[b + 1] as usize]
    }

    /// The number of (bin, entry) pairs.
    #[must_use]
    pub fn entries(&self) -> usize {
        self.keys.len()
    }

    /// The bytes the entries and offsets take.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.keys.len() * std::mem::size_of::<u32>()
            + self.offsets.len() * std::mem::size_of::<u64>()
    }

    /// The bins of `r` on `layer`; none for a layer without a grid.
    fn span(&self, layer: u16, r: Rect) -> Option<(i64, i64, i64, i64)> {
        let g = self.grids.get(usize::from(layer))?;
        let cx = |x: i32| ((i64::from(x) - i64::from(self.origin.x)) / g.bin).clamp(0, g.cols - 1);
        let cy = |y: i32| ((i64::from(y) - i64::from(self.origin.y)) / g.bin).clamp(0, g.rows - 1);
        Some((cx(r.lo.x), cx(r.hi.x), cy(r.lo.y), cy(r.hi.y)))
    }

    /// The entries of the bins `q` touches on `layer`, ascending and without repeats: every
    /// entry that meets `q` and some that do not.
    #[must_use]
    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    pub fn candidates(&self, layer: u16, q: Rect) -> Vec<u32> {
        let mut ids: Vec<u32> = Vec::new();
        if let Some((c0, c1, r0, r1)) = self.span(layer, q)
            && let Some(g) = self.grids.get(usize::from(layer))
        {
            for r in r0..=r1 {
                let row = g.base + (r * g.cols) as usize;
                let (s, e) = (
                    self.offsets[row + c0 as usize] as usize,
                    self.offsets[row + c1 as usize + 1] as usize,
                );
                ids.extend_from_slice(&self.keys[s..e]);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

impl Index {
    /// An index of `items` over `area`; `min_bin` is the smallest bin side per layer (a layer
    /// past its end takes 1).
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn build(items: Vec<Item>, area: Rect, min_bin: &[i64]) -> Result<Index, Diagnostic> {
        let bins = Bins::build(
            items.len(),
            |i| (items[i].layer, items[i].rect),
            area,
            min_bin,
        )?;
        Ok(Index {
            bins,
            items,
            extra: Vec::new(),
            extra_keys: BTreeSet::new(),
            extra_loose: Vec::new(),
        })
    }

    /// The number of (bin, item) entries of the built items.
    #[must_use]
    pub fn entries(&self) -> usize {
        self.bins.entries()
    }

    /// The bytes the entries take.
    #[must_use]
    pub fn key_bytes(&self) -> usize {
        self.bins.entries() * std::mem::size_of::<u32>()
    }

    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    fn key(layer: u16, r: i64, c: i64) -> u64 {
        (u64::from(layer) << 40) | ((r as u64) << 20) | c as u64
    }

    /// Adds an item after the build.
    #[allow(clippy::cast_possible_truncation, reason = "item counts below 2^32")]
    pub fn add(&mut self, it: Item) {
        let id = self.extra.len() as u32;
        self.extra.push(it);
        match self.bins.span(it.layer, it.rect) {
            Some((c0, c1, r0, r1)) => {
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        self.extra_keys.insert((Self::key(it.layer, r, c), id));
                    }
                }
            }
            None => self.extra_loose.push(id),
        }
    }

    /// The items on `layer` that meet `q` (closed), in a fixed order (by item).
    #[must_use]
    pub fn query(&self, layer: u16, q: Rect) -> Vec<Item> {
        let mut added: Vec<u32> = Vec::new();
        if !self.extra_keys.is_empty()
            && let Some((c0, c1, r0, r1)) = self.bins.span(layer, q)
        {
            for r in r0..=r1 {
                let (a, b) = (Self::key(layer, r, c0), Self::key(layer, r, c1));
                added.extend(self.extra_keys.range((a, 0)..=(b, u32::MAX)).map(|k| k.1));
            }
        }
        added.extend(self.extra_loose.iter().copied());
        added.sort_unstable();
        added.dedup();
        let mut out: Vec<Item> = self
            .bins
            .candidates(layer, q)
            .into_iter()
            .map(|i| self.items[i as usize])
            .filter(|it| meets(it.rect, q))
            .collect();
        out.extend(
            added
                .into_iter()
                .map(|i| self.extra[i as usize])
                .filter(|it| it.layer == layer && meets(it.rect, q)),
        );
        out
    }

    /// Every item, built and added.
    pub fn all(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().chain(self.extra.iter())
    }

    /// The number of items added since the build.
    #[must_use]
    pub fn added(&self) -> usize {
        self.extra.len()
    }
}

/// The inclusive prefix sums of `counts` (the end of every bin), in parallel: block sums, a scan
/// of the block sums (one per `GRAIN` bins) and the blocks filled.
fn ends_of(counts: &[AtomicU32]) -> Vec<u64> {
    const BLOCK: usize = 1 << 16;
    let sums = map_range(counts.len().div_ceil(BLOCK), |k| {
        counts[k * BLOCK..((k + 1) * BLOCK).min(counts.len())]
            .iter()
            .map(|c| u64::from(c.load(Ordering::Relaxed)))
            .sum::<u64>()
    });
    let mut starts = Vec::with_capacity(sums.len());
    let mut acc = 0;
    for s in sums {
        starts.push(acc);
        acc += s;
    }
    let mut out = vec![0u64; counts.len()];
    for_chunks_mut(&mut out, BLOCK, |at, chunk| {
        let mut run = starts[at / BLOCK];
        for (k, v) in chunk.iter_mut().enumerate() {
            run += u64::from(counts[at + k].load(Ordering::Relaxed));
            *v = run;
        }
    });
    out
}

/// Bin numbers `0 = c0 < c1 < ... = bins` so that the entries between two are about `grain`
/// (a bin stays whole).
fn cut_bins(offsets: &[u64], grain: u64) -> Vec<usize> {
    let nbins = offsets.len().saturating_sub(1);
    let mut cuts = vec![0usize];
    while *cuts.last().unwrap_or(&nbins) < nbins {
        let last = cuts[cuts.len() - 1];
        let goal = offsets[last] + grain;
        cuts.push(
            offsets
                .partition_point(|&o| o < goal)
                .clamp(last + 1, nbins),
        );
    }
    cuts
}
