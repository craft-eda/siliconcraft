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
//! an edit costs its own items, never the design; [`crate::Engine::compact`] folds them in. The
//! added items sit in one flat list of links, with the head of the list of every bin (one `u32`
//! per bin, made on the first added item). A query collects the numbers of the items that meet
//! it into a scratch buffer, once each by a generation stamp, sorts that short list and visits
//! the items: no allocation per query. The scratch is owned by the caller
//! ([`Scratch`], [`Index::visit_with`]) or by the thread ([`Index::visit`]).
//!
//! The bin side of a layer is a speed choice with no effect on a result: about eight items of
//! the layer per bin, and at least the rule distance of the layer. A common side would put the
//! dense lower layers in bins as wide as the rules of the top layers.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "bin numbers are clamped to the grid and below 2^40; entry and item counts are below 2^32"
)]

use std::cell::RefCell;
use std::ops::ControlFlow;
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
    /// The first link of the added items of every bin (`NONE` for none); empty until the
    /// first added item.
    extra_head: Vec<u32>,
    /// The added items of a bin as a list: (index into `extra`, next link).
    extra_links: Vec<(u32, u32)>,
    /// Added items on a layer without a grid.
    extra_loose: Vec<u32>,
}

const NONE: u32 = u32::MAX;

/// The buffers of a query: the stamp of every item seen (built items, then added ones) with the
/// generation of the current query, and the numbers of the items that meet it.
#[derive(Debug, Default)]
pub struct Scratch {
    stamp: Vec<u32>,
    generation: u32,
    ids: Vec<u32>,
}

impl Scratch {
    /// A new scratch; it grows to the largest index it serves.
    #[must_use]
    pub fn new() -> Scratch {
        Scratch::default()
    }

    /// Starts a query over `n` item numbers.
    fn begin(&mut self, n: usize) {
        if self.stamp.len() < n {
            self.stamp.resize(n, 0);
        }
        if self.generation == u32::MAX {
            self.stamp.iter_mut().for_each(|x| *x = 0);
            self.generation = 0;
        }
        self.generation += 1;
        self.ids.clear();
    }

    /// True the first time `id` is seen in this query.
    fn first(&mut self, id: u32) -> bool {
        let s = &mut self.stamp[id as usize];
        if *s == self.generation {
            false
        } else {
            *s = self.generation;
            true
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::new());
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

    /// Calls `f` with every run of entries of the bins `q` touches on `layer`: one run per bin
    /// row, ascending within a bin, an entry repeated where it touches several bins.
    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    fn for_runs(&self, layer: u16, q: Rect, mut f: impl FnMut(&[u32])) {
        if let Some((c0, c1, r0, r1)) = self.span(layer, q)
            && let Some(g) = self.grids.get(usize::from(layer))
        {
            for r in r0..=r1 {
                let row = g.base + (r * g.cols) as usize;
                let (s, e) = (
                    self.offsets[row + c0 as usize] as usize,
                    self.offsets[row + c1 as usize + 1] as usize,
                );
                f(&self.keys[s..e]);
            }
        }
    }

    /// The entries of the bins `q` touches on `layer`, ascending and without repeats: every
    /// entry that meets `q` and some that do not.
    #[must_use]
    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    pub fn candidates(&self, layer: u16, q: Rect) -> Vec<u32> {
        let mut ids: Vec<u32> = Vec::new();
        self.for_runs(layer, q, |run| ids.extend_from_slice(run));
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
            extra_head: Vec::new(),
            extra_links: Vec::new(),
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

    /// Adds an item after the build.
    #[allow(clippy::cast_possible_truncation, reason = "item counts below 2^32")]
    pub fn add(&mut self, it: Item) {
        let id = self.extra.len() as u32;
        self.extra.push(it);
        match self.bins.span(it.layer, it.rect) {
            Some((c0, c1, r0, r1)) => {
                if self.extra_head.is_empty() {
                    self.extra_head = vec![NONE; self.bins.bins()];
                }
                let g = self.bins.grids[usize::from(it.layer)];
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        let b = g.base + (r * g.cols + c) as usize;
                        let link = self.extra_links.len() as u32;
                        self.extra_links.push((id, self.extra_head[b]));
                        self.extra_head[b] = link;
                    }
                }
            }
            None => self.extra_loose.push(id),
        }
    }

    /// Visits the items on `layer` that meet `q` (closed), in a fixed order (built items by
    /// item, then added items by item), with the scratch of the thread. A visitor that breaks
    /// stops the query. The visitor must not query the same thread's scratch re-entrantly
    /// through a shared borrow; a nested query takes a fresh one.
    pub fn visit(&self, layer: u16, q: Rect, f: impl FnMut(&Item) -> ControlFlow<()>) {
        let mut scratch = SCRATCH.with(RefCell::take);
        self.visit_with(&mut scratch, layer, q, f);
        SCRATCH.with(|s| {
            let mut s = s.borrow_mut();
            if s.stamp.len() < scratch.stamp.len() {
                *s = scratch;
            }
        });
    }

    /// [`Index::visit`] with the scratch of the caller.
    #[allow(clippy::cast_possible_truncation, reason = "item counts below 2^32")]
    pub fn visit_with(
        &self,
        scratch: &mut Scratch,
        layer: u16,
        q: Rect,
        mut f: impl FnMut(&Item) -> ControlFlow<()>,
    ) {
        let n = self.items.len();
        scratch.begin(n + self.extra.len());
        {
            let Scratch {
                stamp,
                generation,
                ids,
            } = &mut *scratch;
            let mut take = |id: u32, it: &Item| {
                let s = &mut stamp[id as usize];
                if *s != *generation {
                    *s = *generation;
                    if meets(it.rect, q) {
                        ids.push(id);
                    }
                }
            };
            self.bins.for_runs(layer, q, |run| {
                for &i in run {
                    take(i, &self.items[i as usize]);
                }
            });
            // Built items first, in item order; added items follow in theirs.
            ids.sort_unstable();
        }
        let built = scratch.ids.len();
        for k in 0..built {
            if f(&self.items[scratch.ids[k] as usize]).is_break() {
                return;
            }
        }
        if self.extra.is_empty() {
            return;
        }
        scratch.ids.clear();
        if !self.extra_head.is_empty()
            && let Some((c0, c1, r0, r1)) = self.bins.span(layer, q)
        {
            let g = self.bins.grids[usize::from(layer)];
            for r in r0..=r1 {
                for c in c0..=c1 {
                    let mut link = self.extra_head[g.base + (r * g.cols + c) as usize];
                    while link != NONE {
                        let (id, next) = self.extra_links[link as usize];
                        let it = &self.extra[id as usize];
                        if scratch.first(n as u32 + id) && meets(it.rect, q) {
                            scratch.ids.push(id);
                        }
                        link = next;
                    }
                }
            }
        }
        for &id in &self.extra_loose {
            let it = &self.extra[id as usize];
            if it.layer == layer && scratch.first(n as u32 + id) && meets(it.rect, q) {
                scratch.ids.push(id);
            }
        }
        scratch.ids.sort_unstable();
        for k in 0..scratch.ids.len() {
            if f(&self.extra[scratch.ids[k] as usize]).is_break() {
                return;
            }
        }
    }

    /// The items on `layer` that meet `q` (closed), in a fixed order (by item).
    #[must_use]
    pub fn query(&self, layer: u16, q: Rect) -> Vec<Item> {
        let mut out = Vec::new();
        self.visit(layer, q, |it| {
            out.push(*it);
            ControlFlow::Continue(())
        });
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
