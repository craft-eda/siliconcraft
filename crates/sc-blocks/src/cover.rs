//! The pieces of a rectangle inside the block shapes, for every block: the rectangles of all
//! shapes are put in the cells of a uniform grid over the die (`SIDE` by `SIDE` cells), so a
//! fixed node looks only at the shapes of the cells it touches. Each (block, rectangle) pair is
//! taken once.

use craft_core::geom::Rect;

use crate::check::Model;

/// Cells per side of the grid.
const SIDE: i64 = 64;

/// The rectangles of the block shapes by cell of a grid over the die.
pub(crate) struct BlockGrid {
    die: Rect,
    cells: Vec<Vec<(u32, u32)>>,
}

impl BlockGrid {
    /// The grid of the shapes of `model`.
    pub(crate) fn new(model: &Model) -> BlockGrid {
        let mut g = BlockGrid {
            die: model.die,
            cells: vec![Vec::new(); usize::try_from(SIDE * SIDE).unwrap_or(0)],
        };
        for (b, blk) in model.blocks.iter().enumerate() {
            for (k, r) in blk.rects.iter().enumerate() {
                let (b, k) = (
                    u32::try_from(b).unwrap_or(u32::MAX),
                    u32::try_from(k).unwrap_or(u32::MAX),
                );
                for c in g.span(r) {
                    g.cells[c].push((b, k));
                }
            }
        }
        g
    }

    /// The cells a rectangle touches.
    fn span(&self, r: &Rect) -> Vec<usize> {
        let (w, h) = (self.die.width().max(1), self.die.height().max(1));
        let cx = |x: i32| ((i64::from(x) - i64::from(self.die.lo.x)) * SIDE / w).clamp(0, SIDE - 1);
        let cy = |y: i32| ((i64::from(y) - i64::from(self.die.lo.y)) * SIDE / h).clamp(0, SIDE - 1);
        let (x0, x1, y0, y1) = (cx(r.lo.x), cx(r.hi.x - 1), cy(r.lo.y), cy(r.hi.y - 1));
        let mut out = Vec::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                out.push(usize::try_from(y * SIDE + x).unwrap_or(0));
            }
        }
        out
    }

    /// Adds to `per_block` the pieces of `r` inside each rectangle of each block shape it
    /// touches.
    pub(crate) fn clip(&self, model: &Model, r: &Rect, per_block: &mut [Vec<Rect>]) {
        let mut seen: Vec<(u32, u32)> = self
            .span(r)
            .into_iter()
            .flat_map(|c| self.cells[c].iter().copied())
            .collect();
        seen.sort_unstable();
        seen.dedup();
        for (b, k) in seen {
            if let Some(p) = intersect(&model.blocks[b as usize].rects[k as usize], r) {
                per_block[b as usize].push(p);
            }
        }
    }
}

/// The intersection of two rectangles, `None` without area.
pub(crate) fn intersect(a: &Rect, b: &Rect) -> Option<Rect> {
    let lo = craft_core::geom::Point {
        x: a.lo.x.max(b.lo.x),
        y: a.lo.y.max(b.lo.y),
    };
    let hi = craft_core::geom::Point {
        x: a.hi.x.min(b.hi.x),
        y: a.hi.y.min(b.hi.y),
    };
    (lo.x < hi.x && lo.y < hi.y).then_some(Rect { lo, hi })
}
