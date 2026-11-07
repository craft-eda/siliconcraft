//! A region index over the items of the check (shapes, maximal rectangles, boundary edges),
//! per layer.
//!
//! A uniform bin grid over the area of the layout, stored as a sorted list of (layer, bin row,
//! bin column, item) keys, one per bin an item touches: memory grows with the items and the
//! bins they touch, not with the area, and a query is one binary search per bin row. The list
//! is built in parallel (keys per chunk of items, then the stable parallel sort), so it is the
//! same at any thread count. Items added after the build (edits) are kept in a short list that
//! every query scans; [`crate::Engine::compact`] folds them in.
//!
//! The bin side is a speed choice with no effect on a result: about eight items per bin, and
//! at least the largest rule distance.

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

/// The index.
#[derive(Clone, Debug, Default)]
pub struct Index {
    origin: Point,
    bin: i64,
    cols: i64,
    rows: i64,
    keys: Vec<(u64, u32)>,
    items: Vec<Item>,
    extra: Vec<Item>,
}

/// True when `a` and `b` meet (closed intervals).
#[must_use]
pub fn meets(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

impl Index {
    /// An index of `items` over `area`; `min_bin` is the smallest bin side.
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "bin counts are bounded below 2^20 per axis"
    )]
    pub fn build(items: Vec<Item>, area: Rect, min_bin: i64) -> Result<Index, Diagnostic> {
        let w = area.width().max(1);
        let h = area.height().max(1);
        let target = ((w as f64 * h as f64) / (items.len().max(1) as f64 / 8.0)).sqrt();
        let mut bin = (target as i64).max(min_bin).max(1);
        while (w / bin + 1) > (1 << 20) || (h / bin + 1) > (1 << 20) {
            bin *= 2;
        }
        let mut ix = Index {
            origin: area.lo,
            bin,
            cols: w / bin + 1,
            rows: h / bin + 1,
            keys: Vec::new(),
            items,
            extra: Vec::new(),
        };
        let chunks: Vec<(usize, usize)> = (0..ix.items.len())
            .step_by(GRAIN)
            .map(|s| (s, (s + GRAIN).min(ix.items.len())))
            .collect();
        let parts = try_map(&chunks, |_, &(s, e)| {
            let mut v = Vec::new();
            for i in s..e {
                let it = ix.items[i];
                let (c0, c1, r0, r1) = ix.span(it.rect);
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        v.push((Self::key(it.layer, r, c), i as u32));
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

    fn span(&self, r: Rect) -> (i64, i64, i64, i64) {
        let cx =
            |x: i32| ((i64::from(x) - i64::from(self.origin.x)) / self.bin).clamp(0, self.cols - 1);
        let cy =
            |y: i32| ((i64::from(y) - i64::from(self.origin.y)) / self.bin).clamp(0, self.rows - 1);
        (cx(r.lo.x), cx(r.hi.x), cy(r.lo.y), cy(r.hi.y))
    }

    /// Adds an item after the build.
    pub fn add(&mut self, it: Item) {
        self.extra.push(it);
    }

    /// The items on `layer` that meet `q` (closed), in a fixed order (by item).
    #[must_use]
    pub fn query(&self, layer: u16, q: Rect) -> Vec<Item> {
        let mut ids: Vec<u32> = Vec::new();
        if !self.keys.is_empty() {
            let (c0, c1, r0, r1) = self.span(q);
            for r in r0..=r1 {
                let (a, b) = (Self::key(layer, r, c0), Self::key(layer, r, c1));
                let s = self.keys.partition_point(|k| k.0 < a);
                let e = self.keys.partition_point(|k| k.0 <= b);
                ids.extend(self.keys[s..e].iter().map(|k| k.1));
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mut out: Vec<Item> = ids
            .into_iter()
            .map(|i| self.items[i as usize])
            .filter(|it| meets(it.rect, q))
            .collect();
        out.extend(
            self.extra
                .iter()
                .filter(|it| it.layer == layer && meets(it.rect, q))
                .copied(),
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
