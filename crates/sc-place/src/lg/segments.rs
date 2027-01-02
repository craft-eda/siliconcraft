//! Row segments for legalisation: the free runs of the rows, grouped by row position, and the
//! cut of those runs by more obstacles.
//!
//! Abacus slices a row that macros block into subrows that are free of them (P. Spindler,
//! U. Schlichtmann, F. M. Johannes, "Abacus: Fast Legalization of Standard Cell Circuits with
//! Minimal Movement", ISPD 2008, p. 48, section 2). The model already cuts the rows at fixed
//! objects and hard blockages ([`crate::model::RowModel::segments`]); this module cuts them
//! again at the multi-row objects that stay (see [`crate::lg`]) and at the cells that stay in
//! the incremental scope.

use craft_api::diag::Diagnostic;

use crate::codes::ROWS_OVERLAP;
use crate::model::Segment;

/// A rectangle that blocks row space, in 64-bit coordinates.
#[derive(Copy, Clone, Debug)]
pub struct Blk {
    pub x0: i64,
    pub x1: i64,
    pub y0: i64,
    pub y1: i64,
}

/// The segments at one row position.
#[derive(Copy, Clone, Debug)]
pub struct Level {
    /// The lower edge of the rows.
    pub y: i64,
    /// The range of this level in [`Layout::segs`].
    pub lo: usize,
    /// The end of the range.
    pub hi: usize,
}

/// Segments sorted by (y, x), disjoint within a level, and the level index.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub segs: Vec<Segment>,
    pub levels: Vec<Level>,
}

impl Layout {
    /// The layout of `segs`, which must be sorted by `(y, x_lo)` and disjoint.
    pub fn new(segs: Vec<Segment>) -> Layout {
        let mut levels: Vec<Level> = Vec::new();
        for (i, s) in segs.iter().enumerate() {
            match levels.last_mut() {
                Some(l) if l.y == i64::from(s.y) => l.hi = i + 1,
                _ => levels.push(Level {
                    y: i64::from(s.y),
                    lo: i,
                    hi: i + 1,
                }),
            }
        }
        Layout { segs, levels }
    }

    /// The segment at row position `y` that holds `[x0, x1)`, if any.
    #[allow(clippy::many_single_char_names, reason = "coordinates")]
    pub fn containing(&self, x0: i64, x1: i64, y: i64) -> Option<usize> {
        let k = self.levels.binary_search_by_key(&y, |l| l.y).ok()?;
        let l = self.levels[k];
        let p = self.segs[l.lo..l.hi].partition_point(|s| i64::from(s.x_lo) <= x0);
        let j = l.lo + p.checked_sub(1)?;
        (x1 <= i64::from(self.segs[j].x_hi)).then_some(j)
    }

    #[allow(clippy::many_single_char_names, reason = "coordinates")]
    /// The layout with `blocks` removed. A free run starts and ends on a site of its row; a
    /// run without a whole site is dropped.
    ///
    /// Parallel and the same at any thread count: the segments each block meets are found per
    /// block, gathered serially in block order (a push per pair), and each segment is cut on its
    /// own, the results kept in segment order.
    ///
    /// # Errors
    /// None in practice: the tasks of the parallel map do not fail.
    pub fn cut(&self, row_h: i64, blocks: &[Blk]) -> Result<Layout, Diagnostic> {
        let hits: Vec<Vec<u32>> = craft_kernel::try_map(blocks, |_, b| {
            let mut v = Vec::new();
            if b.x1 <= b.x0 || b.y1 <= b.y0 {
                return Ok(v);
            }
            let first = self.levels.partition_point(|l| l.y + row_h <= b.y0);
            let last = self.levels.partition_point(|l| l.y < b.y1);
            for l in &self.levels[first..last.max(first)] {
                let mut j =
                    l.lo + self.segs[l.lo..l.hi].partition_point(|s| i64::from(s.x_hi) <= b.x0);
                while j < l.hi && i64::from(self.segs[j].x_lo) < b.x1 {
                    v.push(u32::try_from(j).unwrap_or(u32::MAX));
                    j += 1;
                }
            }
            Ok(v)
        })?;
        let mut per_seg: Vec<Vec<(i64, i64)>> = vec![Vec::new(); self.segs.len()];
        for (b, js) in blocks.iter().zip(&hits) {
            for &j in js {
                per_seg[j as usize].push((b.x0, b.x1));
            }
        }
        let cut: Vec<Vec<Segment>> =
            craft_kernel::try_map(&per_seg, |j, list| Ok(cut_one(&self.segs[j], list)))?;
        Ok(Layout::new(cut.into_iter().flatten().collect()))
    }
}

/// The free runs of `seg` outside the blocks `list` (`[x0, x1)` pairs). A free run starts and
/// ends on a site; a run without a whole site is dropped.
#[allow(clippy::many_single_char_names, reason = "coordinates")]
pub(super) fn cut_one(seg: &Segment, list: &[(i64, i64)]) -> Vec<Segment> {
    if list.is_empty() {
        return vec![*seg];
    }
    let mut out = Vec::new();
    let mut list = list.to_vec();
    list.sort_unstable();
    let (lo, hi) = (i64::from(seg.x_lo), i64::from(seg.x_hi));
    let pitch = i64::from(seg.site_w);
    let mut emit = |a: i64, b: i64| {
        let a = lo + (a - lo + pitch - 1).div_euclid(pitch) * pitch;
        let b = lo + (b - lo).div_euclid(pitch) * pitch;
        if b > a
            && let (Ok(x_lo), Ok(x_hi)) = (i32::try_from(a), i32::try_from(b))
        {
            out.push(Segment { x_lo, x_hi, ..*seg });
        }
    };
    let mut cursor = lo;
    for &(x0, x1) in &list {
        if x0 > cursor {
            emit(cursor, x0.min(hi));
        }
        cursor = cursor.max(x1);
        if cursor >= hi {
            break;
        }
    }
    if cursor < hi {
        emit(cursor, hi);
    }
    out
}

/// Checks that the rows are disjoint and stacked on row boundaries: two rows at one y do not
/// share x, and two rows less than `row_h` apart in y do not share x. Legalisation cuts rows
/// into segments that are disjoint within a row position, which these rows would break.
///
/// `rows` are sorted by `(y, x_lo)`.
///
/// # Errors
/// `PLC0603` naming the first two rows that break the rule.
pub fn check_rows(rows: &[Segment], row_h: i64) -> Result<(), Diagnostic> {
    let layout = Layout::new(rows.to_vec());
    let err = |a: &Segment, b: &Segment| {
        Diagnostic::new(
            ROWS_OVERLAP,
            format!(
                "rows at y {}, x [{}, {}) and at y {}, x [{}, {}) overlap or are less than a row height ({row_h}) apart in y; placement rows must be disjoint and on row boundaries",
                a.y, a.x_lo, a.x_hi, b.y, b.x_lo, b.x_hi
            ),
        )
    };
    // Inside one position the rows are sorted by x: the next must start at or after the end of
    // every earlier one.
    for l in &layout.levels {
        let mut widest = &rows[l.lo];
        for r in &rows[l.lo + 1..l.hi] {
            if r.x_lo < widest.x_hi {
                return Err(err(widest, r));
            }
            widest = r;
        }
    }
    // Between positions less than a row height apart, the runs do not share x. Each position is
    // now a sorted list of disjoint runs, so two pointers find a shared x.
    for (k, a) in layout.levels.iter().enumerate() {
        for b in &layout.levels[k + 1..] {
            if b.y - a.y >= row_h {
                break;
            }
            let (mut i, mut j) = (a.lo, b.lo);
            while i < a.hi && j < b.hi {
                let (ra, rb) = (&rows[i], &rows[j]);
                if ra.x_lo < rb.x_hi && rb.x_lo < ra.x_hi {
                    return Err(err(ra, rb));
                }
                if ra.x_hi <= rb.x_hi {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
    }
    Ok(())
}
