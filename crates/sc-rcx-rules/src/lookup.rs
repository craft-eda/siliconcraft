//! The table lookup.

use crate::model::{Context, Row, Rules};

/// `lineSegment` of `extRCmodel.cpp`: the value at `x` of the line through `(x1, y1)` and
/// `(x2, y2)`, computed from the second point.
fn line_segment(x: f64, x1: f64, x2: f64, y1: f64, y2: f64) -> f64 {
    let slope = (y2 - y1) / (x2 - x1);
    y2 - slope * (x2 - x)
}

/// The grid of the computed table of `OpenRCX` in nm (`unit_`, `interpolate(4, ...)`).
const UNIT_NM: i64 = 4;

/// A length in um as the whole nm of `OpenRCX` (`lround(1000 * x)`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "a length in um is far below 2^53 nm; a float to int cast saturates"
)]
fn nm(um: f64) -> i64 {
    (um * 1000.0).round() as i64
}

/// The row of a table at a spacing, as `OpenRCX` reads it (`extDistRCTable::getComputeRC`,
/// `extRCmodel.cpp:643-702`): the first row at or below the spacing of the first row, the last
/// row within one grid unit below the spacing of the last row or above it, and between them
/// the point of the 4 nm grid in the slot of the spacing. A segment between two rows writes the
/// points `sep + 4 k` of its line into the slots `(sep + 4 k) / 4`, the later segment over the
/// earlier (`mapInterpolate`, `extRCmodel.cpp:239-266`), so the slot `n` holds the point
/// `4 n + sep % 4` of the last segment that starts in a slot up to `n` (the segment of the rows
/// `sep` and the next one), which is up to 3 nm away from the spacing.
fn row_at(rows: &[Row], dist_um: f64) -> Option<Row> {
    let first = rows.first()?;
    let last = rows.last()?;
    let dist = nm(dist_um).max(0);
    if dist <= nm(first.dist_um) {
        return Some(*first);
    }
    let last_nm = nm(last.dist_um);
    if last_nm > 0 && dist >= last_nm - UNIT_NM {
        return Some(*last);
    }
    let slot = dist / UNIT_NM;
    // The segment that wrote the slot: the last row that starts in a slot up to `slot`.
    let starts = rows.partition_point(|r| nm(r.dist_um) / UNIT_NM <= slot);
    let hi = starts.min(rows.len().checked_sub(1)?);
    let (a, b) = (rows.get(hi.checked_sub(1)?)?, rows.get(hi)?);
    let (x1, x2) = (nm(a.dist_um), nm(b.dist_um));
    if x1 == x2 {
        return Some(*b);
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "a spacing in nm is far below 2^53"
    )]
    let (x, x1, x2) = ((slot * UNIT_NM + x1 % UNIT_NM) as f64, x1 as f64, x2 as f64);
    Some(Row {
        #[allow(clippy::cast_precision_loss, reason = "see above")]
        dist_um: x / 1000.0,
        coupling: line_segment(x, x1, x2, a.coupling, b.coupling),
        fringe: line_segment(x, x1, x2, a.fringe, b.fringe),
        res: line_segment(x, x1, x2, a.res, b.res),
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
    /// or above the last row gives the last, and one between two rows gives the line through
    /// the two rows for coupling, fringe and resistance (`extDistRCTable::getComputeRC`,
    /// `extDistRC::interpolate`), taken at the point of the 4 nm grid in the slot of the spacing
    /// (see `row_at`), up to 3 nm from the spacing, as `OpenRCX` reads its tables
    /// (`extRCmodel.cpp:239-266`, `643-702`); the last row is returned from 4 nm below its
    /// spacing. One difference: rows of a spacing of 100 and 99 um, which `OpenRCX` treats as
    /// the infinite and an extrapolated distance, are plain rows here (the sky130hd file has
    /// none). The values assume 1000 database units per um (see [`Row`]).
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
