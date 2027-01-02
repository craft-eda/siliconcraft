//! A grid index of items that each have a point and a reach (how far the item extends from its
//! point along x and y). The tile layers of a served view find the items that meet a tile with
//! it: the nodes of a clock tree (the point is the node, the reach the edge to its parent) and
//! the markers of a rule check (the point is the lower corner, the reach the size).
//!
//! The items are sorted by the cell of their point on a grid of about 32 items per cell (at most
//! 256 cells on a side). An item whose reach is at most [`SHORT`] cells is found through its
//! cell: a query reads the cells that overlap it widened by that many cells. The few longer items
//! are a list every query reads. The grid is made in parallel: the box in units of 1024
//! items, the cells of the items the same way, one stable sort, and the starts by binary search
//! per cell. A query reads its rows of cells in parallel and merges them in row order, so the
//! result does not depend on the thread count.

use craft_api::diag::Diagnostic;

/// The cells a reach may span and still be found through its item's cell.
pub const SHORT: i64 = 8;
/// Items per task.
const UNIT: u32 = 1024;

/// The items sorted by the cell of their point.
#[derive(Debug)]
pub struct ItemGrid {
    origin: [i64; 2],
    cell: i64,
    nx: usize,
    ny: usize,
    /// `start[c]..start[c + 1]` are the entries of cell `c` in `ids`.
    start: Vec<u32>,
    /// The items of the cells with a short reach: ascending within a cell.
    ids: Vec<u32>,
    /// The items whose reach is longer than `SHORT` cells, ascending.
    long: Vec<u32>,
}

impl ItemGrid {
    /// The grid of items `0..n`: the point of item `i` is `at(i)` and its reach `reach(i)`
    /// (non-negative, along x and y). The items below `first` are in the bounds but not in the
    /// index.
    ///
    /// # Errors
    /// The error of the parallel map.
    #[allow(
        clippy::many_single_char_names,
        reason = "n the items, b their box, i an item"
    )]
    pub fn new(
        n: u32,
        first: u32,
        at: impl Fn(u32) -> [i64; 2] + Sync,
        reach: impl Fn(u32) -> [i64; 2] + Sync,
    ) -> Result<ItemGrid, Diagnostic> {
        let starts: Vec<u32> = (0..n).step_by(UNIT as usize).collect();
        let boxes = craft_kernel::try_map(&starts, |_, &lo| {
            let mut b = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
            for i in lo..n.min(lo + UNIT) {
                let p = at(i);
                b = [
                    b[0].min(p[0]),
                    b[1].min(p[1]),
                    b[2].max(p[0]),
                    b[3].max(p[1]),
                ];
            }
            Ok(b)
        })?;
        let b = boxes
            .iter()
            .fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            });
        let b = if n == 0 { [0, 0, 1, 1] } else { b };
        let side = (b[2] - b[0]).max(b[3] - b[1]).max(1);
        let per_side = (usize::try_from(n / 32).unwrap_or(1).isqrt()).clamp(1, 256);
        let cell = (side / i64::try_from(per_side).unwrap_or(1) + 1).max(1);
        let nx = usize::try_from((b[2] - b[0]) / cell).unwrap_or(0) + 1;
        let ny = usize::try_from((b[3] - b[1]) / cell).unwrap_or(0) + 1;
        let origin = [b[0], b[1]];
        let cell_of = |i: u32| -> usize {
            let p = at(i);
            let cx = usize::try_from((p[0] - origin[0]) / cell)
                .unwrap_or(0)
                .min(nx - 1);
            let cy = usize::try_from((p[1] - origin[1]) / cell)
                .unwrap_or(0)
                .min(ny - 1);
            cy * nx + cx
        };
        let parts = craft_kernel::try_map(&starts, |_, &lo| {
            let mut short = Vec::new();
            let mut long = Vec::new();
            for i in lo.max(first)..n.min(lo + UNIT) {
                let r = reach(i);
                if r[0] <= SHORT * cell && r[1] <= SHORT * cell {
                    short.push((cell_of(i), i));
                } else {
                    long.push(i);
                }
            }
            Ok((short, long))
        })?;
        let mut keyed: Vec<(usize, u32)> = Vec::new();
        let mut long = Vec::new();
        for (s, l) in parts {
            keyed.extend(s);
            long.extend(l);
        }
        craft_kernel::sort_by_key(&mut keyed, |&(c, i)| (c, i));
        let cells = nx * ny;
        let cell_ids: Vec<usize> = (0..=cells).collect();
        let chunks: Vec<&[usize]> = cell_ids.chunks(4096).collect();
        let starts_v = craft_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .map(|&c| u32::try_from(keyed.partition_point(|e| e.0 < c)).unwrap_or(u32::MAX))
                .collect::<Vec<_>>())
        })?;
        Ok(ItemGrid {
            origin,
            cell,
            nx,
            ny,
            start: starts_v.concat(),
            ids: keyed.into_iter().map(|e| e.1).collect(),
            long,
        })
    }

    /// The items that may meet `b` (`[x0, y0, x1, y1]`): those of the cells that overlap `b`
    /// widened by [`SHORT`] cells, then the long ones; a superset the caller filters. Rows of
    /// cells run in parallel and merge in row order.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn candidates(&self, b: [i64; 4]) -> Result<Vec<u32>, Diagnostic> {
        let pad = SHORT * self.cell;
        let cell_range = |lo: i64, hi: i64, o: i64, n: usize| -> (usize, usize) {
            let last = i64::try_from(n).unwrap_or(i64::MAX) - 1;
            let at = |v: i64| usize::try_from(v.div_euclid(self.cell).clamp(0, last)).unwrap_or(0);
            (at(lo - pad - o), at(hi + pad - o))
        };
        let (x0, x1) = cell_range(b[0], b[2], self.origin[0], self.nx);
        let (y0, y1) = cell_range(b[1], b[3], self.origin[1], self.ny);
        // A query that lies outside the items by more than the pad reads nothing.
        let outside = b[2] + pad < self.origin[0]
            || b[3] + pad < self.origin[1]
            || b[0] - pad > self.origin[0] + i64::try_from(self.nx).unwrap_or(i64::MAX) * self.cell
            || b[1] - pad > self.origin[1] + i64::try_from(self.ny).unwrap_or(i64::MAX) * self.cell;
        let rows: Vec<usize> = if outside {
            Vec::new()
        } else {
            (y0..=y1).collect()
        };
        let parts = craft_kernel::try_map(&rows, |_, &y| {
            let a = self.start[y * self.nx + x0] as usize;
            let z = self.start[y * self.nx + x1 + 1] as usize;
            Ok(self.ids[a..z].to_vec())
        })?;
        let mut out: Vec<u32> = parts.concat();
        out.extend_from_slice(&self.long);
        Ok(out)
    }
}
