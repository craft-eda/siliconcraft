//! The row state of Abacus: clusters of abutting cells and their optimal positions.
//!
//! P. Spindler, U. Schlichtmann, F. M. Johannes, "Abacus: Fast Legalization of Standard Cell
//! Circuits with Minimal Movement", ISPD 2008, pp. 47-53 (doi 10.1145/1353629.1353640). Page
//! numbers below are those of the proceedings.
//!
//! One row (a segment here) holds cells sorted by their global x. The cells minimise the
//! weighted squared movement `sum e(i) (x(i) - x'(i))^2` (p. 49, Eq. 1) without overlap
//! (Eq. 2). Cells that abut form a cluster `c`; with `e_c` the total weight, `w_c` the total
//! width and `q_c = sum e(i) (x'(i) - w_before(i))`, the cluster sits at `x_c = q_c / e_c`
//! (p. 49, Eqs. 3 to 5, Table 2). Cells are added with `AddCell` and clusters merged with
//! `AddCluster`; a cluster is placed and collapsed into its predecessor while they overlap
//! (p. 50, Table 3, Algorithm 2 lines 22 to 41). The position of a cluster is limited to the
//! row (Algorithm 2 lines 34 and 35).
//!
//! What this module does beyond the listing:
//! - A cell has a weight `e(i)` ("for example one, the area, or the number of pins", p. 49,
//!   Table 1). Without weights from the caller every cell has 1 and `e_c` is the number of
//!   cells; the timing weights are fixed point (1024 for weight 1), and the window scope gives
//!   the cells it must keep in place a larger weight.
//! - The listing creates a new cluster at `x'(i)` and does not limit it to the row (lines 3 to
//!   8); here a new cluster is placed and collapsed by the same rule as a merged one, so a cell
//!   whose `x'` is beyond a row end lands inside the row.
//! - A cell takes whole sites, and `x_c` is rounded to the nearest site (a tie goes right).
//!   Both ends of the allowed range are on a site, and `e_c (x - x*)^2` is symmetric around
//!   the optimum `x*`, so the nearest site is the best site. The result is the optimum of Eq. 1
//!   with the cluster positions on the site grid, not the optimum over all site positions of
//!   all cells; this is our extension, the paper has no site grid.
//! - A trial for one cell does not recompute the row (Algorithm 1 line 6 calls `PlaceRow` for
//!   the whole row). The clusters before the last are not changed by adding a cell at the end,
//!   so a trial merges the new cell with the tail of the cluster stack and leaves the stack
//!   alone. The position it gives is the one `PlaceRow` would give for the cell.
//! - A trial also gives its price: the growth of Eq. 1 over the row, which is the movement of the
//!   new cell plus what the cells before it lose by being pushed. A cluster keeps
//!   `s_c = sum e(i) (x'(i) - w_before(i))^2` beside `q_c`, so its part of Eq. 1 at `x_c` is
//!   `e_c x_c^2 - 2 x_c q_c + s_c` and the price is the value of the merged cluster less the
//!   values of the clusters it took in: the work of the merge, no walk over the cells.
//! - A row can be ended at a site before its end ([`Row::end_at`]), for a cell of several rows
//!   that stands there as a wall (see [`crate::lg`]): the last cluster is limited to the new
//!   end by lines 34 and 35 and collapsed by lines 36 to 41, which is `PlaceRow` with the end
//!   moved, and [`Row::end_trial`] gives its price the same way.

/// A cluster of abutting cells (p. 50, Table 3).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cluster {
    /// The left edge, on a site.
    pub x: i64,
    /// The total weight `e_c`.
    pub e: i64,
    /// The number of cells.
    pub n: i64,
    /// The total width `w_c`.
    pub w: i64,
    /// `q_c`, p. 49 Table 2 and p. 50 Algorithm 2 lines 25 and 30.
    pub q: i128,
    /// `sum e(i) (x'(i) - w_before(i))^2` over the cells: with `e` and `q` it gives the value of
    /// Eq. 1 for the cluster at any `x` ([`Cluster::value`]).
    pub s: i128,
}

impl Cluster {
    /// A cluster of one cell of width `w`, weight `e` and global position `xp` (`AddCell` on an
    /// empty cluster, Algorithm 2 line 5 and lines 23 to 26).
    pub fn new(xp: i64, w: i64, e: i64) -> Cluster {
        Cluster {
            x: 0,
            e,
            n: 1,
            w,
            q: i128::from(e) * i128::from(xp),
            s: i128::from(e) * i128::from(xp) * i128::from(xp),
        }
    }

    /// `AddCell` (Algorithm 2 lines 22 to 26): `q += e (x' - w_c)`, `e_c += e`, `w_c += w`.
    pub fn add_cell(&mut self, xp: i64, w: i64, e: i64) {
        let d = i128::from(xp - self.w);
        self.q += i128::from(e) * d;
        self.s += i128::from(e) * d * d;
        self.e += e;
        self.n += 1;
        self.w += w;
    }

    /// `AddCluster(self, c)` (Algorithm 2 lines 27 to 31): `self` is the predecessor.
    pub fn absorb(&mut self, c: &Cluster) {
        // Every cell of `c` has `w_c` of `self` more before it.
        let w = i128::from(self.w);
        self.s += c.s - 2 * w * c.q + i128::from(c.e) * w * w;
        self.q += c.q - i128::from(c.e) * w;
        self.e += c.e;
        self.n += c.n;
        self.w += c.w;
    }

    /// The part of Eq. 1 (p. 49) of the cells of the cluster at its `x`:
    /// `sum e(i) (x + w_before(i) - x'(i))^2 = e_c x^2 - 2 x q_c + s_c`.
    pub fn value(&self) -> i128 {
        let x = i128::from(self.x);
        i128::from(self.e) * x * x - 2 * x * self.q + self.s
    }

    /// Sets `x` to `q_c / e_c` (Algorithm 2 line 33, Eq. 5) rounded to the nearest site of a
    /// row that starts at `x_lo` with pitch `pitch`, then limits it to `[x_lo, x_hi - w_c]`
    /// (lines 34 and 35). `x_hi - x_lo` is at least `w_c` and a whole number of sites.
    pub fn place(&mut self, x_lo: i64, x_hi: i64, pitch: i64) {
        let e = i128::from(self.e);
        let d = e * i128::from(pitch);
        let rel = self.q - e * i128::from(x_lo);
        let k = (2 * rel + d).div_euclid(2 * d);
        let x = i128::from(x_lo) + k * i128::from(pitch);
        let hi = i128::from(x_hi) - i128::from(self.w);
        let x = x.clamp(i128::from(x_lo), hi.max(i128::from(x_lo)));
        // `x` is between two i64 values.
        self.x = i64::try_from(x).unwrap_or(x_lo);
    }
}

/// The cells of one segment, in the order they were added, and their clusters.
#[derive(Clone, Debug)]
pub struct Row {
    pub x_lo: i64,
    pub x_hi: i64,
    pub pitch: i64,
    /// Total width of the cells, in whole sites.
    pub used: i64,
    /// Object index and occupied width of each cell.
    pub cells: Vec<(u32, i64)>,
    pub clusters: Vec<Cluster>,
}

impl Row {
    pub fn new(x_lo: i64, x_hi: i64, pitch: i64) -> Row {
        Row {
            x_lo,
            x_hi,
            pitch,
            used: 0,
            cells: Vec::new(),
            clusters: Vec::new(),
        }
    }

    /// Adds a cell of width `w`, weight `e` and global position `xp` after the last cell: returns the
    /// cluster that holds it, the number of clusters of the stack that stay below it and the
    /// growth of Eq. 1 over the row (the value of the new cluster less the values of the clusters
    /// it takes in), or `None` when the row has no room.
    fn plan(&self, xp: i64, w: i64, e: i64) -> Option<(Cluster, usize, i128)> {
        if self.used + w > self.x_hi - self.x_lo {
            return None;
        }
        let mut top = self.clusters.len();
        let mut before = 0_i128;
        let mut cur = match self.clusters.last() {
            Some(l) if l.x + l.w > xp => {
                top -= 1;
                before += l.value();
                let mut c = *l;
                c.add_cell(xp, w, e);
                c
            }
            _ => Cluster::new(xp, w, e),
        };
        cur.place(self.x_lo, self.x_hi, self.pitch);
        let (cur, top, before) = self.collapse(cur, top, before, self.x_hi);
        let growth = cur.value() - before;
        Some((cur, top, growth))
    }

    /// Collapse (Algorithm 2 lines 32 to 41) of the cluster `cur`, placed in a row that ends
    /// at `x_hi`, into the clusters below `top` while they overlap. Returns the cluster, the
    /// clusters that stay below it and `before` plus the values of the clusters it took in.
    fn collapse(
        &self,
        mut cur: Cluster,
        mut top: usize,
        mut before: i128,
        x_hi: i64,
    ) -> (Cluster, usize, i128) {
        while top > 0 {
            let p = self.clusters[top - 1];
            if p.x + p.w <= cur.x {
                break;
            }
            before += p.value();
            let mut merged = p;
            merged.absorb(&cur);
            merged.place(self.x_lo, x_hi, self.pitch);
            cur = merged;
            top -= 1;
        }
        (cur, top, before)
    }

    /// The row ended at `x_hi` (on a site, not beyond the end it has): the last cluster limited
    /// to the new end (Algorithm 2 lines 34 and 35) and collapsed, the clusters that stay below
    /// it and the growth of Eq. 1 over the row. No cluster when none reaches beyond `x_hi`;
    /// `None` when the cells of the row do not fit before `x_hi`.
    fn end_plan(&self, x_hi: i64) -> Option<(Option<Cluster>, usize, i128)> {
        if self.used > x_hi - self.x_lo {
            return None;
        }
        let n = self.clusters.len();
        let Some(last) = self.clusters.last().filter(|l| l.x + l.w > x_hi) else {
            return Some((None, n, 0));
        };
        let mut cur = *last;
        cur.place(self.x_lo, x_hi, self.pitch);
        let (cur, top, before) = self.collapse(cur, n - 1, last.value(), x_hi);
        Some((Some(cur), top, cur.value() - before))
    }

    /// The growth of Eq. 1 over the row when it ends at `x_hi` and its cells give way to the
    /// left, if they fit. The row does not change.
    pub fn end_trial(&self, x_hi: i64) -> Option<i128> {
        self.end_plan(x_hi).map(|(_, _, g)| g)
    }

    /// Ends the row at `x_hi` for good: a wall stands there. The cells must fit before it.
    pub fn end_at(&mut self, x_hi: i64) {
        if let Some((c, top, _)) = self.end_plan(x_hi) {
            if let Some(c) = c {
                self.clusters.truncate(top);
                self.clusters.push(c);
            }
            self.x_hi = x_hi;
        }
    }

    /// The growth of Eq. 1 over the row with a new last cell of width `w`, weight `e` and global
    /// position `xp` (`e (x - x')^2` of the cell at its place `x` plus the change of the cells
    /// it pushes), if there is room. The row does not change (Algorithm 1 lines 5 to 9, the
    /// trial).
    pub fn trial(&self, xp: i64, w: i64, e: i64) -> Option<i128> {
        self.plan(xp, w, e).map(|(_, _, g)| g)
    }

    /// Adds the cell for good (Algorithm 1 lines 11 and 12). The row must have room.
    pub fn commit(&mut self, obj: u32, xp: i64, w: i64, e: i64) {
        if let Some((c, top, _)) = self.plan(xp, w, e) {
            self.clusters.truncate(top);
            self.clusters.push(c);
            self.cells.push((obj, w));
            self.used += w;
        }
    }

    /// The object and x of every cell (Algorithm 2 lines 14 to 21).
    pub fn positions(&self) -> Vec<(u32, i64)> {
        let mut out = Vec::with_capacity(self.cells.len());
        let mut i = 0;
        for c in &self.clusters {
            let mut x = c.x;
            for _ in 0..c.n {
                let (obj, w) = self.cells[i];
                out.push((obj, x));
                x += w;
                i += 1;
            }
        }
        out
    }
}
