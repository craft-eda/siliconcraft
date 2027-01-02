//! The rows of a design with the boxes of its placed instances: what `finish.fillers` fills and
//! what the row checks of `place.check` (`require_filled`, the tap distance) read.
//!
//! The walks over the instance table go in blocks (`craft_kernel::map_range`) that join in block
//! order, the work of a row is one task, and the work of a block of boxes is one task, so the
//! output is the same at any thread count. Memory is the boxes (one per placed library
//! instance), the spans of the rows (about one per box), and per task its own row or block; the
//! joins of the blocks are a copy of that data, small against the work of the tasks around it.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::LibCellId;
use craft_core::names::NameLookup;
use craft_db::library::MasterClass;
use craft_db::{BlockageKind, MasterRef, PlaceStatus, Snapshot};
use sc_place::codes::{NO_LIBRARY_SET, NO_ROWS, ROW_SHAPE, ROW_SITE};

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
    /// Whether the master is a well tap cell: of class `CORE WELLTAP`, or the tap master that
    /// `floorplan.tapcells` recorded in the design.
    pub tap: bool,
    /// The instance table index.
    pub inst: u32,
    /// Whether the instance is fixed.
    pub fixed: bool,
}

/// The rows (bottom to top, then left to right), the placed instances and the hard placement
/// blockages of a snapshot.
pub(crate) struct Layout<'a> {
    pub snap: &'a Snapshot,
    libs: &'a craft_db::LibSet,
    pub rows: Vec<Row>,
    pub boxes: Vec<Placed>,
    /// The hard placement blockages: nothing is placed under them, not even a filler.
    pub hard: Vec<Rect>,
    /// The highest index of an instance `FILL_<row>_<k>` (`false`) or `DECAP_<row>_<k>`
    /// (`true`) of the top module, by row name.
    fill_idx: BTreeMap<(String, bool), u32>,
}

/// An interval of a row, `[lo, hi)`.
pub(crate) type Span = (Dbu, Dbu);

/// The instances a task of the walk takes.
const BLOCK: usize = 8192;

/// How many locations a report names.
const FIRST: usize = 10;

/// What a block of the instance table gives.
struct Chunk {
    boxes: Vec<Placed>,
    fills: Vec<(String, bool, u32)>,
}

/// `FILL_<row>_<k>` or `DECAP_<row>_<k>`: the kind (`true` for a decap), the row and the index.
fn parse_fill(name: &str) -> Option<(String, bool, u32)> {
    let (decap, rest) = if let Some(r) = name.strip_prefix("FILL_") {
        (false, r)
    } else {
        (true, name.strip_prefix("DECAP_")?)
    };
    let (row, k) = rest.rsplit_once('_')?;
    Some((row.to_owned(), decap, k.parse().ok()?))
}

impl<'a> Layout<'a> {
    /// Reads the rows, the placed instances and the hard blockages.
    ///
    /// # Errors
    /// `PLC0016` without a library set, `PLC0001` without rows, `PLC0010` and `PLC0011` for a
    /// row that is not a horizontal row of a known site (the codes of the placement model).
    #[allow(
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "tables and coordinates; the rows, then the walk over the instances"
    )]
    pub fn read(snap: &'a Snapshot) -> Result<Self, Diagnostic> {
        let d = &snap.design;
        let libs = d
            .libs
            .as_deref()
            .ok_or_else(|| Diagnostic::new(NO_LIBRARY_SET, "the design has no library set"))?;
        let t = &d.rows;
        let live = (0..t.len()).filter(|&i| *t.alive.get(i)).count();
        let mut rows = Vec::new();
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
                NO_ROWS,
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
        let it = &d.insts;
        let total = it.len() as usize;
        let tap_master = recorded_tap_master(snap);
        let chunks = craft_kernel::map_range(total.div_ceil(BLOCK), |k| {
            let mut out = Chunk {
                boxes: Vec::new(),
                fills: Vec::new(),
            };
            let (from, to) = (k * BLOCK, ((k + 1) * BLOCK).min(total));
            for i in from..to {
                let Ok(i) = u32::try_from(i) else { break };
                if !*it.alive.get(i) {
                    continue;
                }
                if Some(*it.parent.get(i)) == top
                    && let Some(f) = parse_fill(&d.inst_name(i))
                {
                    out.fills.push(f);
                }
                let status = *it.status.get(i);
                if status == PlaceStatus::Unplaced {
                    continue;
                }
                let MasterRef::LibCell(c) = *it.master.get(i) else {
                    continue;
                };
                let m = libs.master(c);
                let (w, h) = if craft_core::geom::sideways(*it.orient.get(i)) {
                    (m.size.y, m.size.x)
                } else {
                    (m.size.x, m.size.y)
                };
                let (x, y) = (*it.x.get(i), *it.y.get(i));
                if let (Some(x1), Some(y1)) = (x.checked_add(w), y.checked_add(h)) {
                    out.boxes.push(Placed {
                        rect: Rect {
                            lo: Point { x, y },
                            hi: Point { x: x1, y: y1 },
                        },
                        class: m.class,
                        tap: m.class == MasterClass::CoreWelltap || tap_master == Some(c),
                        inst: i,
                        fixed: status == PlaceStatus::Fixed,
                    });
                }
            }
            out
        });
        let mut boxes = Vec::with_capacity(chunks.iter().map(|c| c.boxes.len()).sum());
        let mut fill_idx: BTreeMap<(String, bool), u32> = BTreeMap::new();
        for c in chunks {
            boxes.extend(c.boxes);
            for (row, decap, k) in c.fills {
                let e = fill_idx.entry((row, decap)).or_insert(k);
                *e = (*e).max(k);
            }
        }
        let b = &d.blockages;
        let hard = (0..b.len())
            .filter(|&i| *b.alive.get(i) && *b.kind.get(i) == BlockageKind::Placement)
            .map(|i| *b.rect.get(i))
            .collect();
        Ok(Self {
            snap,
            libs,
            rows,
            boxes,
            hard,
            fill_idx,
        })
    }

    /// The library set.
    pub fn libs(&self) -> &craft_db::LibSet {
        self.libs
    }

    /// The first index for a new filler (`decap` false) or decap of the row named `row`: one
    /// above the highest of the same kind there is, else 0.
    pub fn next_index(&self, row: &str, decap: bool) -> u32 {
        self.fill_idx
            .get(&(row.to_owned(), decap))
            .map_or(0, |k| k + 1)
    }

    /// The spans of each row that the placed instances cover, clipped to the row, not merged.
    pub fn row_spans(&self) -> Vec<Vec<Span>> {
        let bands: Vec<Rect> = self.rows.iter().map(|r| r.rect).collect();
        spans_in(&bands, self.boxes.iter().map(|b| b.rect).collect())
    }

    /// The spans of each row that the hard placement blockages cover, clipped to the row.
    pub fn row_hard(&self) -> Vec<Vec<Span>> {
        let bands: Vec<Rect> = self.rows.iter().map(|r| r.rect).collect();
        spans_in(&bands, self.hard.clone())
    }
}

/// For each band (sorted by lower edge) the x-spans of the rectangles that overlap it, clipped
/// to the band, in rectangle order of the sorted list. Rectangles are sorted by lower edge
/// (stable, parallel, the same at any thread count); a band task reads the rectangles whose
/// lower edge is within two band heights below its top and, apart from those, the few
/// rectangles taller than that (macros), which every band reads.
fn spans_in(bands: &[Rect], mut rects: Vec<Rect>) -> Vec<Vec<Span>> {
    let band_h = bands
        .iter()
        .map(|b| i64::from(b.hi.y) - i64::from(b.lo.y))
        .max()
        .unwrap_or(0);
    let cut = 2 * band_h;
    let (tall, mut small): (Vec<Rect>, Vec<Rect>) = rects
        .drain(..)
        .partition(|r| i64::from(r.hi.y) - i64::from(r.lo.y) > cut);
    craft_kernel::sort_by_key(&mut small, |r| r.lo.y);
    craft_kernel::map_range(bands.len(), |k| {
        let b = &bands[k];
        let from = small.partition_point(|r| i64::from(r.lo.y) + cut <= i64::from(b.lo.y));
        let to = small.partition_point(|r| r.lo.y < b.hi.y);
        let mut out = Vec::new();
        for r in small[from..to].iter().chain(&tall) {
            let (lo, hi) = (r.lo.x.max(b.lo.x), r.hi.x.min(b.hi.x));
            if lo < hi && r.lo.y < b.hi.y && b.lo.y < r.hi.y {
                out.push((lo, hi));
            }
        }
        out
    })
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

/// The site index of `x` in a row from `lo` with sites of width `sw`, rounded down.
fn site_floor(x: Dbu, lo: Dbu, sw: Dbu) -> i64 {
    (i64::from(x) - i64::from(lo)).div_euclid(i64::from(sw))
}

/// The site index of `x`, rounded up.
fn site_ceil(x: Dbu, lo: Dbu, sw: Dbu) -> i64 {
    -(i64::from(lo) - i64::from(x)).div_euclid(i64::from(sw))
}

/// The coordinate of site boundary `k`.
fn site_x(k: i64, lo: Dbu, sw: Dbu) -> Dbu {
    Dbu::try_from(i64::from(lo) + k * i64::from(sw)).unwrap_or(Dbu::MAX)
}

/// The uncovered spans and the spans covered more than once of a row of extent `[lo, hi)` with
/// sites of width `sw`, all on the site grid. A site that a span covers in part counts as
/// covered (a gap is a run of sites that nothing touches), and a site is covered twice only when
/// two spans each cover it whole. `excused` spans (hard blockages) count as covered for the gaps
/// and never as a double.
pub(crate) fn coverage(
    lo: Dbu,
    hi: Dbu,
    sw: Dbu,
    spans: &[Span],
    excused: &[Span],
) -> (Vec<Span>, Vec<Span>) {
    let n = site_ceil(hi, lo, sw);
    let mut any: Vec<(i64, i64)> = spans
        .iter()
        .chain(excused)
        .map(|&(a, b)| (site_floor(a, lo, sw).max(0), site_ceil(b, lo, sw).min(n)))
        .filter(|&(a, b)| a < b)
        .collect();
    let mut whole: Vec<(i64, i64)> = spans
        .iter()
        .map(|&(a, b)| (site_ceil(a, lo, sw).max(0), site_floor(b, lo, sw).min(n)))
        .filter(|&(a, b)| a < b)
        .collect();
    any.sort_unstable();
    whole.sort_unstable();
    let (mut gaps, mut doubles) = (Vec::new(), Vec::new());
    let mut reach = 0i64;
    for (a, b) in any {
        if a > reach {
            gaps.push((site_x(reach, lo, sw), site_x(a, lo, sw)));
        }
        reach = reach.max(b);
    }
    if reach < n {
        gaps.push((site_x(reach, lo, sw), site_x(n, lo, sw)));
    }
    let mut reach = 0i64;
    for (a, b) in whole {
        if a < reach {
            doubles.push((site_x(a, lo, sw), site_x(b.min(reach), lo, sw)));
        }
        reach = reach.max(b);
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

/// Checks that every row site is covered exactly once, a row per task. Sites under a hard
/// placement blockage are not asked for a cell.
pub(crate) fn check_cover(lay: &Layout<'_>) -> Cover {
    let spans = lay.row_spans();
    let hard = lay.row_hard();
    let rows = &lay.rows;
    let per_row = craft_kernel::map_range(rows.len(), |k| {
        let r = &rows[k];
        coverage(r.rect.lo.x, r.rect.hi.x, r.sw, &spans[k], &hard[k])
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

/// The master that `floorplan.tapcells` recorded in the design, if the library set has it.
fn recorded_tap_master(snap: &Snapshot) -> Option<LibCellId> {
    let rec = snap
        .design
        .ext::<sc_floorplan::TapRecord>(&sc_floorplan::TAP)?;
    snap.design.libs.as_deref()?.cell(rec.master())
}

/// Whether a placed cell is a standard cell that needs a tap: a logic class and no tap master.
fn is_standard(b: &Placed) -> bool {
    !b.tap
        && matches!(
            b.class,
            MasterClass::Core
                | MasterClass::CoreAntenna
                | MasterClass::CoreTieHigh
                | MasterClass::CoreTieLow
                | MasterClass::CoreFeedthru
        )
}

/// Whether some span of `spans` (sorted, merged, doubled coordinates) overlaps `(a2, b2)`.
fn blocked(spans: &[(i64, i64)], a2: i64, b2: i64) -> bool {
    let i = spans.partition_point(|&(_, e)| e <= a2);
    spans.get(i).is_some_and(|&(s, _)| s < b2)
}

/// The rectangles a tap does not serve across: the fixed macros and the hard placement
/// blockages.
fn stop_rects(boxes: &[Placed], hard: &[Rect]) -> Vec<Rect> {
    let mut stops: Vec<Rect> = boxes
        .iter()
        .filter(|b| b.class == MasterClass::Block && b.fixed)
        .map(|b| b.rect)
        .collect();
    stops.extend(hard.iter().copied());
    stops
}

/// Checks that every standard cell has a well tap cell in its row level or an adjacent one, at
/// most `dist` away horizontally between the centres of the cells, with no fixed macro and no
/// hard placement blockage between the two on the level of the cell or of the tap. A cell off
/// every row level is not judged here (the legality check reports it). Parallel over blocks of
/// cells; the levels are small.
pub(crate) fn check_taps(lay: &Layout<'_>, dist: Dbu) -> TapReach {
    // The distinct row levels (lower edges) with the height of their first row.
    let mut levels: Vec<Rect> = Vec::new();
    for r in &lay.rows {
        if levels.last().is_none_or(|l| l.lo.y != r.rect.lo.y) {
            levels.push(Rect {
                lo: Point {
                    x: Dbu::MIN,
                    y: r.rect.lo.y,
                },
                hi: Point {
                    x: Dbu::MAX,
                    y: r.rect.hi.y,
                },
            });
        }
    }
    let ys: Vec<Dbu> = levels.iter().map(|l| l.lo.y).collect();
    let mut taps: Vec<Vec<i64>> = vec![Vec::new(); levels.len()];
    for b in lay.boxes.iter().filter(|b| b.tap) {
        if let Ok(l) = ys.binary_search(&b.rect.lo.y) {
            taps[l].push(i64::from(b.rect.lo.x) + i64::from(b.rect.hi.x));
        }
    }
    for t in &mut taps {
        t.sort_unstable();
    }
    // What stops a tap from serving across it, per level, as sorted merged doubled spans.
    let stops = stop_rects(&lay.boxes, &lay.hard);
    let stops: Vec<Vec<(i64, i64)>> = spans_in(&levels, stops)
        .into_iter()
        .map(|v| {
            merged(v)
                .into_iter()
                .map(|(a, b)| (2 * i64::from(a), 2 * i64::from(b)))
                .collect()
        })
        .collect();
    let reach = 2 * i64::from(dist);
    let serves = |lc: usize, lt: usize, c2: i64, t2: i64| {
        let (a, b) = (c2.min(t2), c2.max(t2));
        (t2 - c2).abs() <= reach && !blocked(&stops[lc], a, b) && !blocked(&stops[lt], a, b)
    };
    let near = |lc: usize, lt: usize, c2: i64| {
        let t = &taps[lt];
        let i = t.partition_point(|&x| x < c2);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|j| t.get(j))
            .any(|&x| serves(lc, lt, c2, x))
    };
    let d = &lay.snap.design;
    let blocks = lay.boxes.len().div_ceil(BLOCK);
    let per_block = craft_kernel::map_range(blocks, |k| {
        let mut r = TapReach::default();
        for b in lay.boxes[k * BLOCK..((k + 1) * BLOCK).min(lay.boxes.len())]
            .iter()
            .filter(|b| is_standard(b))
        {
            let Ok(l) = ys.binary_search(&b.rect.lo.y) else {
                continue;
            };
            let c2 = i64::from(b.rect.lo.x) + i64::from(b.rect.hi.x);
            let ok =
                (l.saturating_sub(1)..=(l + 1).min(levels.len() - 1)).any(|lt| near(l, lt, c2));
            if !ok {
                r.far += 1;
                if r.first.len() < FIRST {
                    r.first.push(d.inst_name(b.inst).into_owned());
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

/// Whether the design has a live instance of a well tap master. Parallel over blocks.
pub(crate) fn has_taps(snap: &Snapshot) -> bool {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return false;
    };
    let it = &d.insts;
    let total = it.len() as usize;
    let tap_master = recorded_tap_master(snap);
    craft_kernel::map_range(total.div_ceil(BLOCK), |k| {
        (k * BLOCK..((k + 1) * BLOCK).min(total)).any(|i| {
            u32::try_from(i).is_ok_and(|i| {
                *it.alive.get(i)
                    && matches!(*it.master.get(i), MasterRef::LibCell(c)
                        if libs.master(c).class == MasterClass::CoreWelltap
                            || tap_master == Some(c))
            })
        })
    })
    .into_iter()
    .any(|b| b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_finds_gaps_and_doubles() {
        // Sites of 10 from 0: whole-site cells 10..30 and 20..40 cover sites 2 and 3 twice.
        let (gaps, doubles) = coverage(0, 100, 10, &[(10, 30), (20, 40), (60, 100)], &[]);
        assert_eq!(gaps, vec![(0, 10), (40, 60)]);
        assert_eq!(doubles, vec![(20, 30)]);
        let (gaps, doubles) = coverage(0, 50, 10, &[(0, 50)], &[]);
        assert!(gaps.is_empty() && doubles.is_empty());
    }

    #[test]
    fn a_site_covered_in_part_is_covered_and_never_a_double() {
        // A macro to 34 covers site 3 in part; a cell from 36 covers it in part too.
        let (gaps, doubles) = coverage(0, 100, 10, &[(0, 34), (36, 100)], &[]);
        assert!(gaps.is_empty(), "{gaps:?}");
        assert!(doubles.is_empty(), "{doubles:?}");
        // A gap starts and ends on the grid.
        let (gaps, _) = coverage(0, 100, 10, &[(0, 34), (61, 100)], &[]);
        assert_eq!(gaps, vec![(40, 60)]);
    }

    #[test]
    fn an_excused_span_is_no_gap() {
        let (gaps, doubles) = coverage(0, 100, 10, &[(0, 30)], &[(30, 60), (20, 40)]);
        assert_eq!(gaps, vec![(60, 100)]);
        assert_eq!(doubles, Vec::<Span>::new());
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

    #[test]
    fn fill_names_parse_by_their_last_underscore() {
        assert_eq!(parse_fill("FILL_ROW_1_7"), Some(("ROW_1".into(), false, 7)));
        assert_eq!(parse_fill("DECAP_r_0"), Some(("r".into(), true, 0)));
        assert_eq!(parse_fill("FILL_x"), None);
        assert_eq!(parse_fill("FILL_x_y"), None);
        assert_eq!(parse_fill("u_fill_3"), None);
    }

    fn placed(class: MasterClass, fixed: bool, x0: Dbu, x1: Dbu) -> Placed {
        Placed {
            rect: Rect {
                lo: Point { x: x0, y: 0 },
                hi: Point { x: x1, y: 100 },
            },
            class,
            tap: class == MasterClass::CoreWelltap,
            inst: 0,
            fixed,
        }
    }

    #[test]
    fn only_fixed_macros_and_hard_blockages_stop_a_tap() {
        let boxes = [
            placed(MasterClass::Block, true, 40, 60),
            // A macro that is not fixed, and a fixed cell that is no macro, stop nothing.
            placed(MasterClass::Block, false, 100, 120),
            placed(MasterClass::Core, true, 200, 220),
        ];
        let hard = [Rect {
            lo: Point { x: 300, y: 0 },
            hi: Point { x: 320, y: 100 },
        }];
        let stops = stop_rects(&boxes, &hard);
        assert_eq!(stops, vec![boxes[0].rect, hard[0]]);
        // A tap at 0 and a cell at 80 with the macro between: the span is in the way.
        let spans = spans_in(
            &[Rect {
                lo: Point { x: Dbu::MIN, y: 0 },
                hi: Point {
                    x: Dbu::MAX,
                    y: 100,
                },
            }],
            stops,
        );
        let doubled: Vec<(i64, i64)> = merged(spans[0].clone())
            .into_iter()
            .map(|(a, b)| (2 * i64::from(a), 2 * i64::from(b)))
            .collect();
        assert!(blocked(&doubled, 0, 160));
        // Between the unfixed macro and the cell nothing stands in the way.
        assert!(!blocked(&doubled, 160, 240));
    }

    #[test]
    fn a_stop_between_blocks_a_tap() {
        let stops = [(40, 60)];
        assert!(blocked(&stops, 30, 50));
        assert!(!blocked(&stops, 60, 80));
        assert!(!blocked(&stops, 0, 40));
    }
}
