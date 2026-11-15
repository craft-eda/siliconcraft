//! The rows of a design with the boxes of its placed instances: what `place.fillers` fills and
//! what the row checks of `place.check` (`require_filled`, `tap_distance_um`) read.
//!
//! The work of a row is independent of the others and runs in parallel (`sc_kernel::map_range`
//! over rows or over blocks of instances); results join in row order, so the output is the same
//! at any thread count. A row task holds its own intervals, so the peak memory is the threads
//! times the largest row.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::LibCellId;
use sc_core::names::NameLookup;
use sc_db::library::MasterClass;
use sc_db::{MasterRef, PlaceStatus, Snapshot};
use sc_place::codes::{ROW_SHAPE, ROW_SITE};

/// One live horizontal row.
pub(crate) struct Row {
    /// The area of the row.
    pub rect: Rect,
    /// The orientation of the row.
    pub orient: Orient,
    /// The name of the site.
    pub site: String,
    /// The width of one site.
    pub sw: Dbu,
    /// The name of the row.
    pub name: String,
}

/// The box of a placed instance of the library.
pub(crate) struct Placed {
    /// The area the cell covers.
    pub rect: Rect,
    /// The class of the master.
    pub class: MasterClass,
    /// The instance table index.
    pub inst: u32,
}

/// The rows (bottom to top, then left to right) and the placed instances of a snapshot.
pub(crate) struct Layout<'a> {
    pub snap: &'a Snapshot,
    libs: &'a sc_db::LibSet,
    pub rows: Vec<Row>,
    pub boxes: Vec<Placed>,
    /// The names of the instances of the top module.
    pub names: BTreeSet<String>,
}

/// An interval of a row, `[lo, hi)`.
pub(crate) type Span = (Dbu, Dbu);

impl<'a> Layout<'a> {
    /// Reads the rows and the placed instances.
    ///
    /// # Errors
    /// `PLC0010` and `PLC0011` for a row that is not a horizontal row of a known site (the
    /// codes of the placement model), `PLC0001` without rows.
    #[allow(clippy::many_single_char_names, reason = "tables and coordinates")]
    pub fn read(snap: &'a Snapshot) -> Result<Self, Diagnostic> {
        let d = &snap.design;
        let libs = d.libs.as_deref().ok_or_else(|| {
            Diagnostic::new(sc_place::codes::NO_ROWS, "the design has no library set")
        })?;
        let t = &d.rows;
        let mut rows = Vec::new();
        let mut live = 0usize;
        for i in 0..t.len() {
            if *t.alive.get(i) {
                live += 1;
            }
        }
        for (rect, orient, site, id) in sc_floorplan::pdn::build::rows(d, libs) {
            let s = &libs.sites()[site];
            rows.push(Row {
                rect,
                orient,
                site: s.name.clone(),
                sw: s.size.x.max(1),
                name: d.name(*t.name.get(id)).to_owned(),
            });
        }
        if live == 0 {
            return Err(Diagnostic::new(
                sc_place::codes::NO_ROWS,
                "the design has no placement rows; run `floorplan.init` first",
            ));
        }
        if rows.len() != live {
            let code = if (0..t.len())
                .any(|i| *t.alive.get(i) && libs.site(d.name(*t.site.get(i))).is_none())
            {
                ROW_SITE
            } else {
                ROW_SHAPE
            };
            return Err(Diagnostic::new(
                code,
                "a row has no site of the library or is not a horizontal row",
            ));
        }
        rows.sort_by(|a, b| {
            (a.rect.lo.y, a.rect.lo.x, &a.name).cmp(&(b.rect.lo.y, b.rect.lo.x, &b.name))
        });
        let top = d.top;
        let mut boxes = Vec::new();
        let mut names = BTreeSet::new();
        let it = &d.insts;
        for i in 0..it.len() {
            if !*it.alive.get(i) {
                continue;
            }
            if Some(*it.parent.get(i)) == top {
                names.insert(d.name(*it.name.get(i)).to_owned());
            }
            if *it.status.get(i) == PlaceStatus::Unplaced {
                continue;
            }
            let MasterRef::LibCell(c) = *it.master.get(i) else {
                continue;
            };
            let m = libs.master(c);
            let (w, h) = if sc_core::geom::sideways(*it.orient.get(i)) {
                (m.size.y, m.size.x)
            } else {
                (m.size.x, m.size.y)
            };
            let (x, y) = (*it.x.get(i), *it.y.get(i));
            if let (Some(x1), Some(y1)) = (x.checked_add(w), y.checked_add(h)) {
                boxes.push(Placed {
                    rect: Rect {
                        lo: Point { x, y },
                        hi: Point { x: x1, y: y1 },
                    },
                    class: m.class,
                    inst: i,
                });
            }
        }
        Ok(Self {
            snap,
            libs,
            rows,
            boxes,
            names,
        })
    }

    /// The library set.
    pub fn libs(&self) -> &sc_db::LibSet {
        self.libs
    }

    /// The spans of each row that the placed instances cover, clipped to the row, not merged.
    /// Each instance goes to the rows it meets, found by a binary search on the lower edge of the
    /// sorted rows, so the cost is the instances times the rows they meet.
    pub fn row_spans(&self) -> Vec<Vec<Span>> {
        let rows = &self.rows;
        let max_h = rows
            .iter()
            .map(|r| i64::from(r.rect.hi.y) - i64::from(r.rect.lo.y))
            .max()
            .unwrap_or(0);
        let mut out: Vec<Vec<Span>> = vec![Vec::new(); rows.len()];
        for b in &self.boxes {
            let c = &b.rect;
            let from =
                rows.partition_point(|r| i64::from(r.rect.lo.y) + max_h <= i64::from(c.lo.y));
            let to = rows.partition_point(|r| r.rect.lo.y < c.hi.y);
            for (k, r) in rows.iter().enumerate().take(to).skip(from) {
                let (lo, hi) = (c.lo.x.max(r.rect.lo.x), c.hi.x.min(r.rect.hi.x));
                if lo < hi && c.lo.y < r.rect.hi.y && r.rect.lo.y < c.hi.y {
                    out[k].push((lo, hi));
                }
            }
        }
        out
    }
}

/// The sorted spans merged where they overlap or touch.
pub(crate) fn merged(mut v: Vec<Span>) -> Vec<Span> {
    v.sort_unstable();
    let mut out: Vec<Span> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// The uncovered spans and the spans covered more than once of a row of extent `[lo, hi)`.
/// A site covered three times counts as covered twice as often as the later cells reach into
/// the reach of the earlier ones.
pub(crate) fn coverage(lo: Dbu, hi: Dbu, mut spans: Vec<Span>) -> (Vec<Span>, Vec<Span>) {
    spans.sort_unstable();
    let (mut gaps, mut doubles) = (Vec::new(), Vec::new());
    let mut reach = lo;
    for (a, b) in spans {
        if a > reach {
            gaps.push((reach, a));
        } else if a < reach {
            doubles.push((a, b.min(reach)));
        }
        reach = reach.max(b);
    }
    if reach < hi {
        gaps.push((reach, hi));
    }
    (gaps, doubles)
}

/// The number of sites a span of width `w` takes, rounded up.
pub(crate) fn sites(w: i64, sw: Dbu) -> u64 {
    u64::try_from((w + i64::from(sw) - 1) / i64::from(sw)).unwrap_or(0)
}

/// What fills a gap: one entry per cell, `(x, master index)`.
pub(crate) type Cells = Vec<(Dbu, usize)>;

/// Fills the gaps of a row left to right with the masters of `widths` (in the given order, so
/// the caller sorts the preferred and largest first). Returns the cells and the spans left.
pub(crate) fn fill_gaps(gaps: &[Span], widths: &[Dbu]) -> (Cells, Vec<Span>) {
    let mut cells = Vec::new();
    let mut left = Vec::new();
    for &(a, b) in gaps {
        let mut x = a;
        for (m, &w) in widths.iter().enumerate() {
            if w <= 0 {
                continue;
            }
            while i64::from(b) - i64::from(x) >= i64::from(w) {
                cells.push((x, m));
                x += w;
            }
        }
        if x < b {
            left.push((x, b));
        }
    }
    cells.sort_unstable();
    (cells, left)
}

/// A library master as the fill needs it.
pub(crate) struct FillMaster {
    pub cell: LibCellId,
    pub width: Dbu,
    pub decap: bool,
}

/// The row sites that no cell or more than one cell covers.
#[derive(Default)]
pub(crate) struct Cover {
    /// Uncovered sites.
    pub gap_sites: u64,
    /// Sites covered more than once.
    pub double_sites: u64,
    /// The first locations of each kind, in row order.
    pub first_gaps: Vec<String>,
    pub first_doubles: Vec<String>,
}

/// The instances a task of the tap check takes.
const BLOCK: usize = 4096;

/// How many locations a report names.
const FIRST: usize = 10;

/// Checks that every row site is covered exactly once, a row per task.
pub(crate) fn check_cover(lay: &Layout<'_>) -> Cover {
    let spans = lay.row_spans();
    let rows = &lay.rows;
    let per_row = sc_kernel::map_range(rows.len(), |k| {
        let r = &rows[k];
        coverage(r.rect.lo.x, r.rect.hi.x, spans[k].clone())
    });
    let mut out = Cover::default();
    for (r, (gaps, doubles)) in rows.iter().zip(per_row) {
        for (list, n, first) in [
            (gaps, &mut out.gap_sites, &mut out.first_gaps),
            (doubles, &mut out.double_sites, &mut out.first_doubles),
        ] {
            for (a, b) in list {
                *n += sites(i64::from(b) - i64::from(a), r.sw);
                if first.len() < FIRST {
                    first.push(format!("row {} x {a}..{b}", r.name));
                }
            }
        }
    }
    out
}

/// The standard cells without a well tap cell within a distance.
#[derive(Default)]
pub(crate) struct TapReach {
    /// Cells too far from every tap.
    pub far: u64,
    /// The first of them, in instance order.
    pub first: Vec<String>,
}

fn is_standard(c: MasterClass) -> bool {
    matches!(
        c,
        MasterClass::Core
            | MasterClass::CoreAntenna
            | MasterClass::CoreTieHigh
            | MasterClass::CoreTieLow
            | MasterClass::CoreFeedthru
    )
}

/// Checks that every standard cell has a well tap cell in its row or an adjacent row, at most
/// `dist` away horizontally between the centres of the cells. A cell off every row is not
/// judged here (the legality check reports it). Parallel over blocks of cells.
pub(crate) fn check_taps(lay: &Layout<'_>, dist: Dbu) -> TapReach {
    // The distinct row levels (lower edges), and the tap centres, doubled, of each.
    let mut levels: Vec<Dbu> = lay.rows.iter().map(|r| r.rect.lo.y).collect();
    levels.dedup();
    let mut taps: Vec<Vec<i64>> = vec![Vec::new(); levels.len()];
    for b in lay
        .boxes
        .iter()
        .filter(|b| b.class == MasterClass::CoreWelltap)
    {
        if let Ok(l) = levels.binary_search(&b.rect.lo.y) {
            taps[l].push(i64::from(b.rect.lo.x) + i64::from(b.rect.hi.x));
        }
    }
    for t in &mut taps {
        t.sort_unstable();
    }
    let reach = 2 * i64::from(dist);
    let near = |l: usize, c2: i64| {
        let t = &taps[l];
        let i = t.partition_point(|&x| x < c2);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|j| t.get(j))
            .any(|&x| (x - c2).abs() <= reach)
    };
    let d = &lay.snap.design;
    let blocks = lay.boxes.len().div_ceil(BLOCK);
    let per_block = sc_kernel::map_range(blocks, |k| {
        let mut r = TapReach::default();
        for b in lay.boxes[k * BLOCK..((k + 1) * BLOCK).min(lay.boxes.len())]
            .iter()
            .filter(|b| is_standard(b.class))
        {
            let Ok(l) = levels.binary_search(&b.rect.lo.y) else {
                continue;
            };
            let c2 = i64::from(b.rect.lo.x) + i64::from(b.rect.hi.x);
            let ok = (l.saturating_sub(1)..=(l + 1).min(levels.len() - 1)).any(|l| near(l, c2));
            if !ok {
                r.far += 1;
                if r.first.len() < FIRST {
                    r.first.push(d.name(*d.insts.name.get(b.inst)).to_owned());
                }
            }
        }
        r
    });
    let mut out = TapReach::default();
    for r in per_block {
        out.far += r.far;
        for n in r.first {
            if out.first.len() < FIRST {
                out.first.push(n);
            }
        }
    }
    out
}

/// Whether the design has a live instance of a well tap master.
pub(crate) fn has_taps(snap: &Snapshot) -> bool {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return false;
    };
    let it = &d.insts;
    (0..it.len()).any(|i| {
        *it.alive.get(i)
            && matches!(*it.master.get(i), MasterRef::LibCell(c)
                if libs.master(c).class == MasterClass::CoreWelltap)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_finds_gaps_and_doubles() {
        let (gaps, doubles) = coverage(0, 100, vec![(10, 30), (20, 40), (60, 100)]);
        assert_eq!(gaps, vec![(0, 10), (40, 60)]);
        assert_eq!(doubles, vec![(20, 30)]);
        let (gaps, doubles) = coverage(0, 50, vec![(0, 50)]);
        assert!(gaps.is_empty() && doubles.is_empty());
    }

    #[test]
    fn a_gap_takes_the_widest_master_first_and_the_rest_stays() {
        // Widths in the order the command gives them: a decap of 4, fillers of 2 and 1.
        let (cells, left) = fill_gaps(&[(0, 11)], &[4, 2]);
        assert_eq!(cells, vec![(0, 0), (4, 0), (8, 1)]);
        assert_eq!(left, vec![(10, 11)]);
    }

    #[test]
    fn sites_round_up() {
        assert_eq!(sites(460, 460), 1);
        assert_eq!(sites(461, 460), 2);
    }
}
