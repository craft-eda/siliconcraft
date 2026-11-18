//! The table lookup.

use crate::model::{Context, Row, Rules};

/// `lineSegment` of `extRCmodel.cpp`: the value at `x` of the line through `(x1, y1)` and
/// `(x2, y2)`, computed from the second point.
fn line_segment(x: f64, x1: f64, x2: f64, y1: f64, y2: f64) -> f64 {
    let slope = (y2 - y1) / (x2 - x1);
    y2 - slope * (x2 - x)
}

/// The row of a table at a spacing: the first row at or below its spacing, the last row at or
/// above its spacing, the line through the two rows around it between them.
fn row_at(rows: &[Row], dist: f64) -> Option<Row> {
    let first = rows.first()?;
    if dist <= first.dist_um {
        return Some(*first);
    }
    let last = rows.last()?;
    if dist >= last.dist_um {
        return Some(*last);
    }
    // The first row above the spacing; the rows are in increasing order of spacing.
    let hi = rows.partition_point(|r| r.dist_um < dist);
    let (a, b) = (rows.get(hi.checked_sub(1)?)?, rows.get(hi)?);
    Some(Row {
        dist_um: dist,
        coupling: line_segment(dist, a.dist_um, b.dist_um, a.coupling, b.coupling),
        fringe: line_segment(dist, a.dist_um, b.dist_um, a.fringe, b.fringe),
        res: line_segment(dist, a.dist_um, b.dist_um, a.res, b.res),
    })
}

impl Rules {
    /// The row for a wire of `width_um` on `metal` in the context `ctx`, at the spacing
    /// `dist_um` to its neighbour (um; for the over and under contexts the spacing to the
    /// layer above or below as the table gives it).
    ///
    /// The table is the one of the largest width not above `width_um` (the first table below
    /// the narrowest, the last above the widest), as `extDistWidthRCTable::getWidthIndex` of
    /// `OpenRCX`. In the table, a spacing at or below the first row gives the first row, one at
    /// or above the last row gives the last, and one between two rows gives the straight line
    /// through them for coupling, fringe and resistance (`extDistRCTable::getComputeRC`,
    /// `extDistRC::interpolate`). Two differences: `OpenRCX` evaluates the lines on a 4 nm
    /// grid and truncates the spacing to it, this lookup uses the spacing as given; and rows of
    /// a spacing of 100 and 99 um, which `OpenRCX` treats as the infinite and an extrapolated
    /// distance, are plain rows here (the sky130hd file has none). `OpenRCX` also returns the last
    /// row once the spacing is within one grid unit (4 nm) below the last row, where this lookup
    /// still interpolates. The values assume 1000 database units per um (see [`Row`]).
    ///
    /// `None` when the metal and context have no table, the table has no rows (the reader
    /// notes it, `RCX0121`), a value is not finite, or the context is [`Context::ResOver`],
    /// whose tables are keyed by two widths and not used for lookups.
    #[must_use]
    pub fn lookup(&self, metal: u8, ctx: Context, width_um: f64, dist_um: f64) -> Option<Row> {
        if ctx == Context::ResOver || !width_um.is_finite() || !dist_um.is_finite() {
            return None;
        }
        // The largest width not above `width_um`, else the narrowest: a binary search in the
        // widths of the metal and context.
        let ids = self.index.get(&(metal, ctx))?;
        let above = ids.partition_point(|&i| self.tables[i].width_um <= width_um);
        let id = *ids.get(above.saturating_sub(1))?;
        row_at(&self.tables.get(id)?.rows, dist_um)
    }

    /// The resistance of a wire of the metal `metal` in kOhm per um: row 0 of the first
    /// `RESOVER` table (`Metal m RESOVER 0`) of the largest width not above `width_um`, the
    /// narrowest table below it, which is what `OpenRCX` multiplies by the length of a wire
    /// shape (`getResCapTable`, `calcRes0` with the default width of the layer, `getWidthIndex`).
    /// It has no width term: the width of the wire does not enter. The other rows and the
    /// sections `RESOVER 1` to `RESOVER n` (the resistance over other metals) are not read; the
    /// sky130hd file has the same value in every row of `RESOVER 0` and empty tables after it.
    ///
    /// `None` when the metal has no `RESOVER` table, the table has no rows or `width_um` is not
    /// finite.
    #[must_use]
    pub fn res_per_um(&self, metal: u8, width_um: f64) -> Option<f64> {
        if !width_um.is_finite() {
            return None;
        }
        let ids = self.index.get(&(metal, Context::ResOver))?;
        let above = ids.partition_point(|&i| self.tables[i].width_um <= width_um);
        let id = *ids.get(above.saturating_sub(1))?;
        let res = self.tables.get(id)?.rows.first()?.res;
        res.is_finite().then_some(res)
    }
}
