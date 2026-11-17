//! The table lookup.

use crate::model::{Context, Row, Rules, Table};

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
    /// distance, are plain rows here (the sky130hd file has none).
    ///
    /// `None` when the metal and context have no table, the table has no rows (the reader
    /// notes it, `RCX0121`), a value is not finite, or the context is [`Context::ResOver`],
    /// whose tables are keyed by two widths and not used for lookups.
    #[must_use]
    pub fn lookup(&self, metal: u8, ctx: Context, width_um: f64, dist_um: f64) -> Option<Row> {
        if ctx == Context::ResOver || !width_um.is_finite() || !dist_um.is_finite() {
            return None;
        }
        // The largest width not above `width_um`, else the narrowest. The tables of a metal and
        // context are in the order of the file; of equal widths the first wins.
        let mut best: Option<&Table> = None;
        let mut narrowest: Option<&Table> = None;
        for t in self
            .tables
            .iter()
            .filter(|t| t.metal == metal && t.context == ctx)
        {
            if t.width_um <= width_um && best.is_none_or(|b| b.width_um < t.width_um) {
                best = Some(t);
            }
            if narrowest.is_none_or(|n| t.width_um < n.width_um) {
                narrowest = Some(t);
            }
        }
        row_at(&best.or(narrowest)?.rows, dist_um)
    }
}
