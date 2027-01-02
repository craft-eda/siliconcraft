//! The legality checker.
//!
//! The contest script `legal2.pl` of the ISPD 2005 contest (G.-J. Nam, C. J. Alpert,
//! P. Villarrubia, B. Winter, M. Yildiz, "The ISPD2005 placement contest and benchmark suite",
//! ISPD 2005, pp. 216-220, doi 10.1145/1055137.1055182) has four error types: a terminal that
//! moved (0), a movable object outside the image or outside the ends of the rows it covers (1),
//! an object whose lower edge is not on a row boundary (2), and an overlap (3). The
//! kinds here follow them in the same order. Ours, beyond the script: the site alignment, the
//! orientation in `PLC0101`, the orientation of the row in `PLC0105`, and that two fixed
//! objects are not compared (the script compares them). The overlap search is a sweep over x
//! with the active objects ordered by y (J. L. Bentley, T. A. Ottmann, "Algorithms for
//! Reporting and Counting Geometric Intersections", IEEE Trans. Computers C-28(9):643-647,
//! 1979, doi 10.1109/TC.1979.1675432).
//!
//! An object taller than a row (our reading of Type 2 for it, stated on the design page): it
//! starts on a row boundary, every row it covers exists and contains it, it sits on a site of its
//! bottom row and takes the orientation of that row. It may end inside a row, as a macro of a kit
//! has the size of its LEF; the overlap test then keeps cells out of that part of the row.
//!
//! A cell of an even number of rows fits every second row only, the rows with its supply rail
//! at their lower edge ([`RowFit`], with the sources); one that starts on another row is
//! `PLC0116`. A cell whose rails cannot be derived is not tested.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};
use std::ops::Bound::Included;

use craft_api::diag::Code;
use craft_core::geom::{Orient, Point};

use crate::codes::{FIXED_MOVED, KINDS, OFF_GRID, ORIENTATION, OUTSIDE_ROWS, OVERLAP, RAIL};
use crate::model::PlaceModel;
use craft_db::row_fit::RowFit;

/// How many names a violation keeps.
pub const NAMES_KEPT: usize = 10;

/// The most overlapping pairs the sweep counts before it stops and marks the count as a lower
/// bound. It is `proposed`: 2^22, about twice the 1.95 million overlaps of movable objects spread
/// uniformly at random over ISPD 2005 bigblue4, measured once (design page `placement-model`).
/// A count of exactly this many pairs is not truncated.
pub const OVERLAP_PAIR_CAP: u64 = 1 << 22;

/// Height classes of the overlap sweep: class `k` holds items up to `2^k` rows tall, and the
/// last class every item taller than `2^40` rows.
const HEIGHT_CLASSES: usize = 42;

/// All violations of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The code of the kind, `PLC0101` to `PLC0105`.
    pub code: Code,
    /// How many were found. A lower bound when `truncated`.
    pub count: u64,
    /// True when the search stopped at [`OVERLAP_PAIR_CAP`] pairs.
    pub truncated: bool,
    /// A description of the first [`NAMES_KEPT`], naming the instances.
    pub first: Vec<String>,
}

/// The result of a check: one entry for each kind that has a violation, in the order of the
/// codes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// The violations.
    pub violations: Vec<Violation>,
}

impl CheckReport {
    /// True when nothing is wrong.
    #[must_use]
    pub fn is_legal(&self) -> bool {
        self.violations.is_empty()
    }

    /// The violation with code `code`, if any.
    #[must_use]
    pub fn get(&self, code: &Code) -> Option<&Violation> {
        self.violations
            .iter()
            .find(|v| v.code.as_str() == code.as_str())
    }

    /// The count of each kind of violation with the first one, as one line:
    /// `overlap 2 (first: ...), orientation 1 (first: ...)`.
    #[must_use]
    pub fn summary(&self) -> String {
        let kinds: Vec<String> = KINDS
            .iter()
            .filter_map(|k| {
                let v = self.get(&k.code)?;
                let first = v.first.first().map_or("", String::as_str);
                Some(format!("{} {} (first: {first})", k.name, v.count))
            })
            .collect();
        kinds.join(", ")
    }
}

#[derive(Default)]
struct Fold {
    count: u64,
    first: Vec<String>,
}

impl Fold {
    fn add(&mut self, text: impl FnOnce() -> String) {
        self.count += 1;
        if self.first.len() < NAMES_KEPT {
            self.first.push(text());
        }
    }

    fn finish(self, code: Code, truncated: bool, out: &mut Vec<Violation>) {
        if self.count > 0 {
            out.push(Violation {
                code,
                count: self.count,
                truncated,
                first: self.first,
            });
        }
    }
}

/// The rows at one y, with the runs of touching rows merged.
struct Slab {
    y: i64,
    /// The range of this slab in `PlaceModel::rows.rows`.
    rows: std::ops::Range<usize>,
    runs: Vec<(i64, i64)>,
}

fn slabs(m: &PlaceModel) -> Vec<Slab> {
    let rows = &m.rows.rows;
    let mut out: Vec<Slab> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let (lo, hi) = (i64::from(r.x_lo), i64::from(r.x_hi));
        match out.last_mut() {
            Some(s) if s.y == i64::from(r.y) => {
                s.rows.end = i + 1;
                match s.runs.last_mut() {
                    Some(run) if lo <= run.1 => run.1 = run.1.max(hi),
                    _ => s.runs.push((lo, hi)),
                }
            }
            _ => out.push(Slab {
                y: i64::from(r.y),
                rows: i..i + 1,
                runs: vec![(lo, hi)],
            }),
        }
    }
    out
}

/// The index of the slab that holds the lower edge of the box when the rows cover the whole
/// box, else `None`.
fn covering_slab(
    slabs: &[Slab],
    row_h: i64,
    (x0, x1): (i64, i64),
    (y0, y1): (i64, i64),
) -> Option<usize> {
    let first = slabs.partition_point(|s| s.y <= y0).checked_sub(1)?;
    let mut k = first;
    loop {
        let s = slabs.get(k)?;
        if k == first && y0 >= s.y + row_h {
            return None;
        }
        let run = s.runs.partition_point(|r| r.0 <= x0).checked_sub(1)?;
        if x1 > s.runs[run].1 {
            return None;
        }
        if s.y + row_h >= y1 {
            return Some(first);
        }
        k += 1;
        if slabs.get(k)?.y != s.y + row_h {
            return None;
        }
    }
}

/// An item of the overlap sweep.
struct Item {
    x0: i64,
    x1: i64,
    y0: i64,
    y1: i64,
    /// An object index, or the model's object count plus a blockage index.
    id: u32,
    movable: bool,
}

/// Checks the placement `pos` (lower-left corners) and `orient`, one entry per object.
///
/// The model keeps the fixed objects' positions and orientations of the snapshot as the
/// reference. Every violation is an error; the report folds them per code. The width and
/// height of an object follow the orientation given here.
///
/// # Panics
/// Panics when `pos` or `orient` does not have one entry per object.
#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per kind, in the order of the codes; coordinates"
)]
pub fn check(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> CheckReport {
    check_capped(m, pos, orient, OVERLAP_PAIR_CAP).0
}

/// [`check`] with another pair cap. Also returns the number of active objects the overlap sweep
/// examined, which tests use to bound its work.
///
/// # Panics
/// Panics when `pos` or `orient` does not have one entry per object.
#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per kind, in the order of the codes; coordinates"
)]
pub fn check_capped(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    cap: u64,
) -> (CheckReport, u64) {
    let mut flags = vec![false; m.objs.len()];
    check_flagged(m, pos, orient, cap, &mut flags)
}

/// The objects that [`check`] reports: for each object, whether it is part of a violation (an
/// overlap counts for both objects of the pair). Fixed objects are marked when they moved or
/// when a movable object overlaps them.
///
/// The overlap search stops at [`OVERLAP_PAIR_CAP`] pairs, so a placement with more overlaps
/// than that has unknown pairs: then every movable object is marked.
///
/// # Panics
/// Panics when `pos` or `orient` does not have one entry per object.
#[must_use]
pub fn violating_objects(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Vec<bool> {
    violating_objects_capped(m, pos, orient, OVERLAP_PAIR_CAP)
}

/// [`violating_objects`] with another pair cap, which tests use to reach the cap.
///
/// # Panics
/// Panics when `pos` or `orient` does not have one entry per object.
#[must_use]
pub fn violating_objects_capped(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    cap: u64,
) -> Vec<bool> {
    let mut flags = vec![false; m.objs.len()];
    let (report, _) = check_flagged(m, pos, orient, cap, &mut flags);
    if report.get(&OVERLAP).is_some_and(|v| v.truncated) {
        for (f, &mv) in flags.iter_mut().zip(&m.objs.movable) {
            *f |= mv;
        }
    }
    flags
}

#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per kind, in the order of the codes; coordinates"
)]
fn check_flagged(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    cap: u64,
    flags: &mut [bool],
) -> (CheckReport, u64) {
    let n = m.objs.len();
    assert!(pos.len() == n && orient.len() == n, "one entry per object");
    let objs = &m.objs;
    let row_h = i64::from(m.rows.height);
    let slabs = slabs(m);
    let size = |i: usize| {
        let (w, h) = objs.size(i, orient[i]);
        (i64::from(w), i64::from(h))
    };

    let (mut moved, mut outside, mut grid, mut turned, mut rail) = (
        Fold::default(),
        Fold::default(),
        Fold::default(),
        Fold::default(),
        Fold::default(),
    );
    for i in 0..n {
        if !objs.movable[i] {
            if pos[i] != objs.at[i] || orient[i] != objs.orient[i] {
                flags[i] = true;
                moved.add(|| {
                    format!(
                        "{} moved from ({}, {}) {:?} to ({}, {}) {:?}",
                        objs.name[i],
                        objs.at[i].x,
                        objs.at[i].y,
                        objs.orient[i],
                        pos[i].x,
                        pos[i].y,
                        orient[i]
                    )
                });
            }
            continue;
        }
        let (w, h) = size(i);
        let (x0, y0) = (i64::from(pos[i].x), i64::from(pos[i].y));
        let (x1, y1) = (x0 + w.max(1), y0 + h.max(1));
        let Some(k) = covering_slab(&slabs, row_h, (x0, x1), (y0, y1)) else {
            flags[i] = true;
            outside.add(|| {
                format!(
                    "{} at ({x0}, {y0}) size {w} by {h} is not inside the rows",
                    objs.name[i]
                )
            });
            continue;
        };
        let s = &slabs[k];
        let r = m.rows.rows[s.rows.clone()].partition_point(|r| i64::from(r.x_lo) <= x0);
        let row = r.checked_sub(1).map(|r| m.rows.rows[s.rows.start + r]);
        if y0 != s.y {
            flags[i] = true;
            grid.add(|| {
                format!(
                    "{} at ({x0}, {y0}) is not on a row boundary (row at y {})",
                    objs.name[i], s.y
                )
            });
        } else if let Some(row) = row {
            let pitch = i64::from(row.site_w);
            if (x0 - i64::from(row.x_lo)).rem_euclid(pitch) != 0 {
                flags[i] = true;
                grid.add(|| {
                    format!(
                        "{} at ({x0}, {y0}) is not on a site (row starts at x {}, pitch {pitch})",
                        objs.name[i], row.x_lo
                    )
                });
            }
        }
        if let Some(row) = row
            && row.orient != orient[i]
        {
            flags[i] = true;
            turned.add(|| {
                format!(
                    "{} is {:?}, the row at y {} is {:?}",
                    objs.name[i], orient[i], s.y, row.orient
                )
            });
        }
        if let Some(row) = row
            && matches!(objs.fit[i], RowFit::Plain | RowFit::Flipped)
            && !objs.fit[i].allows(row.orient)
        {
            flags[i] = true;
            rail.add(|| {
                format!(
                    "{} starts on the row at y {} ({:?}), whose lower supply rail is not the one of the cell",
                    objs.name[i], s.y, row.orient
                )
            });
        }
    }

    // Overlap.
    let mut items: Vec<Item> = Vec::with_capacity(n + m.blockages.len());
    for (i, p) in pos.iter().enumerate() {
        let (w, h) = size(i);
        if w > 0 && h > 0 {
            let (x0, y0) = (i64::from(p.x), i64::from(p.y));
            items.push(Item {
                x0,
                x1: x0 + w,
                y0,
                y1: y0 + h,
                id: u32::try_from(i).unwrap_or(u32::MAX),
                movable: objs.movable[i],
            });
        }
    }
    for (b, r) in m.blockages.iter().enumerate() {
        let (w, h) = (r.width(), r.height());
        if w > 0 && h > 0 {
            items.push(Item {
                x0: i64::from(r.lo.x),
                x1: i64::from(r.hi.x),
                y0: i64::from(r.lo.y),
                y1: i64::from(r.hi.y),
                id: u32::try_from(n + b).unwrap_or(u32::MAX),
                movable: false,
            });
        }
    }
    let mut overlap = Fold::default();
    let mut mark = |a: u32, b: u32| {
        for id in [a, b] {
            if let Some(f) = flags.get_mut(id as usize) {
                *f = true;
            }
        }
    };
    let (truncated, reads) = sweep(&mut items, row_h, cap, &mut overlap, &mut mark, |a, b| {
        let name = |it: &Item| {
            let id = it.id as usize;
            if id < n {
                objs.name[id].to_string()
            } else {
                format!("a placement blockage at ({}, {})", it.x0, it.y0)
            }
        };
        format!("{} and {}", name(a), name(b))
    });

    let mut violations = Vec::new();
    moved.finish(FIXED_MOVED, false, &mut violations);
    outside.finish(OUTSIDE_ROWS, false, &mut violations);
    grid.finish(OFF_GRID, false, &mut violations);
    overlap.finish(OVERLAP, truncated, &mut violations);
    turned.finish(ORIENTATION, false, &mut violations);
    rail.finish(RAIL, false, &mut violations);
    (CheckReport { violations }, reads)
}

/// The height class of an item: 0 up to one row, then one class for each doubling; the last
/// class holds every taller item.
fn level(it: &Item, row_h: i64) -> usize {
    let q = u64::try_from(it.y1.saturating_sub(it.y0).saturating_sub(1) / row_h).unwrap_or(0);
    (q.bit_width() as usize).min(HEIGHT_CLASSES - 1)
}

/// The tallest item of a class; the last class has no bound.
fn class_height(level: usize, row_h: i64) -> i64 {
    if level >= HEIGHT_CLASSES - 1 {
        i64::MAX
    } else {
        row_h.saturating_mul(1_i64 << level)
    }
}

/// Finds the pairs of items that overlap with positive area and where at least one is movable.
///
/// The active items (those the sweep line has entered and not left) sit in one ordered set for
/// each height class. A class holds items of at most `row_h * 2^level` and more than half of
/// that, so a query reads only the items of a class whose lower edge is within one class height
/// below the query's upper edge. Work is the pairs found plus the items that start in that
/// window without overlapping the query, and there is no list that every query scans in full.
/// The bound is amortised over the sweep, not per query: a query can read many objects of one
/// class that start in its window and end before it.
/// Returns whether it stopped because a pair beyond `cap` exists, and the number of active
/// objects it examined.
fn sweep(
    items: &mut [Item],
    row_h: i64,
    cap: u64,
    out: &mut Fold,
    mark: &mut dyn FnMut(u32, u32),
    describe: impl Fn(&Item, &Item) -> String,
) -> (bool, u64) {
    let mut reads = 0_u64;
    items.sort_by_key(|it| (it.x0, it.id));
    let items = &*items;
    // Items still to the right of the sweep line, by right edge.
    let mut ends: BinaryHeap<Reverse<(i64, usize)>> = BinaryHeap::new();
    let mut classes: Vec<BTreeSet<(i64, usize)>> = vec![BTreeSet::new(); HEIGHT_CLASSES];
    for (q, it) in items.iter().enumerate() {
        while let Some(&Reverse((x1, a))) = ends.peek() {
            if x1 > it.x0 {
                break;
            }
            ends.pop();
            classes[level(&items[a], row_h)].remove(&(items[a].y0, a));
        }
        for (k, set) in classes.iter().enumerate() {
            if set.is_empty() {
                continue;
            }
            let lo = (it.y0.saturating_sub(class_height(k, row_h)) + 1, 0);
            let hi = (it.y1 - 1, usize::MAX);
            if lo > hi {
                continue;
            }
            for &(_, a) in set.range((Included(lo), Included(hi))) {
                reads += 1;
                let o = &items[a];
                if o.y1 > it.y0 && (o.movable || it.movable) {
                    if out.count >= cap {
                        return (true, reads);
                    }
                    mark(o.id, it.id);
                    out.add(|| describe(o, it));
                }
            }
        }
        ends.push(Reverse((it.x1, q)));
        classes[level(it, row_h)].insert((it.y0, q));
    }
    (false, reads)
}

#[cfg(test)]
mod height_class_tests {
    use super::{HEIGHT_CLASSES, Item, class_height, level};

    #[test]
    fn a_very_tall_item_takes_the_last_class() {
        let it = Item {
            x0: 0,
            x1: 1,
            y0: 0,
            y1: i64::MAX,
            id: 0,
            movable: true,
        };
        assert_eq!(level(&it, 1), HEIGHT_CLASSES - 1);
        // The last class holds every taller item, so its window has no bound.
        assert_eq!(class_height(HEIGHT_CLASSES - 1, 1), i64::MAX);
    }
}
