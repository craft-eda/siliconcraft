//! A region index over the items of the check (shapes, maximal rectangles, boundary edges),
//! per layer.
//!
//! One uniform bin grid per layer over the area of the layout, stored as a sorted list of
//! (layer, bin row, bin column, item) keys, one per bin an item touches: memory grows with the
//! items and the bins they touch, not with the area, and a query is one binary search per bin
//! row. The list
//! is built in parallel (keys per chunk of items, then the stable parallel sort), so it is the
//! same at any thread count. Items added after the build (edits) are kept in an ordered map from
//! the same keys, so a query reads the added items of its bins only and an edit costs its own
//! items, never the design; [`crate::Engine::compact`] folds them in.
//!
//! The bin side of a layer is a speed choice with no effect on a result: about eight items of
//! the layer per bin, and at least the rule distance of the layer. A common side would put the
//! dense lower layers in bins as wide as the rules of the top layers.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_kernel::{sort_by_key, try_map};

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
}

/// The index.
#[derive(Clone, Debug, Default)]
pub struct Index {
    origin: Point,
    grids: Vec<Grid>,
    keys: Vec<(u64, u32)>,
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

impl Index {
    /// An index of `items` over `area`; `min_bin` is the smallest bin side per layer (a layer
    /// past its end takes 1).
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "bin counts are bounded below 2^20 per axis"
    )]
    pub fn build(items: Vec<Item>, area: Rect, min_bin: &[i64]) -> Result<Index, Diagnostic> {
        let w = area.width().max(1);
        let h = area.height().max(1);
        let mut ix = Index {
            origin: area.lo,
            grids: Vec::new(),
            keys: Vec::new(),
            items,
            extra: Vec::new(),
            extra_keys: BTreeSet::new(),
            extra_loose: Vec::new(),
        };
        let chunks: Vec<(usize, usize)> = (0..ix.items.len())
            .step_by(GRAIN)
            .map(|s| (s, (s + GRAIN).min(ix.items.len())))
            .collect();
        let counts = try_map(&chunks, |_, &(s, e)| {
            let mut n = vec![0u64; min_bin.len()];
            for it in &ix.items[s..e] {
                let l = usize::from(it.layer);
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
                }
            })
            .collect();
        let parts = try_map(&chunks, |_, &(s, e)| {
            let mut v = Vec::new();
            for i in s..e {
                let it = ix.items[i];
                if let Some((c0, c1, r0, r1)) = ix.span(it.layer, it.rect) {
                    for r in r0..=r1 {
                        for c in c0..=c1 {
                            v.push((Self::key(it.layer, r, c), i as u32));
                        }
                    }
                }
            }
            Ok(v)
        })?;
        let mut keys = crate::engine::join_lists(&parts, (0, 0));
        sort_by_key(&mut keys, |k| *k);
        ix.keys = keys;
        Ok(ix)
    }

    #[allow(clippy::cast_sign_loss, reason = "clamped to the grid")]
    fn key(layer: u16, r: i64, c: i64) -> u64 {
        (u64::from(layer) << 40) | ((r as u64) << 20) | c as u64
    }

    /// The bins of `r` on `layer`; none for a layer without a grid, which has no built items.
    fn span(&self, layer: u16, r: Rect) -> Option<(i64, i64, i64, i64)> {
        let g = self.grids.get(usize::from(layer))?;
        let cx = |x: i32| ((i64::from(x) - i64::from(self.origin.x)) / g.bin).clamp(0, g.cols - 1);
        let cy = |y: i32| ((i64::from(y) - i64::from(self.origin.y)) / g.bin).clamp(0, g.rows - 1);
        Some((cx(r.lo.x), cx(r.hi.x), cy(r.lo.y), cy(r.hi.y)))
    }

    /// Adds an item after the build.
    #[allow(clippy::cast_possible_truncation, reason = "item counts below 2^32")]
    pub fn add(&mut self, it: Item) {
        let id = self.extra.len() as u32;
        self.extra.push(it);
        match self.span(it.layer, it.rect) {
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
        let mut ids: Vec<u32> = Vec::new();
        let mut added: Vec<u32> = Vec::new();
        if let Some((c0, c1, r0, r1)) = self.span(layer, q) {
            for r in r0..=r1 {
                let (a, b) = (Self::key(layer, r, c0), Self::key(layer, r, c1));
                let s = self.keys.partition_point(|k| k.0 < a);
                let e = self.keys.partition_point(|k| k.0 <= b);
                ids.extend(self.keys[s..e].iter().map(|k| k.1));
                if !self.extra_keys.is_empty() {
                    added.extend(self.extra_keys.range((a, 0)..=(b, u32::MAX)).map(|k| k.1));
                }
            }
        }
        added.extend(self.extra_loose.iter().copied());
        added.sort_unstable();
        added.dedup();
        ids.sort_unstable();
        ids.dedup();
        let mut out: Vec<Item> = ids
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
