//! Legalisation: Abacus on the row segments of the model.
//!
//! P. Spindler, U. Schlichtmann, F. M. Johannes, "Abacus: Fast Legalization of Standard Cell
//! Circuits with Minimal Movement", ISPD 2008, pp. 47-53 (doi 10.1145/1353629.1353640). Page
//! numbers are those of the proceedings. See the design page `legalisation`.
//!
//! - `abacus`: the clusters of one row, p. 49 Eqs. 1 to 5 and p. 50 Algorithm 2.
//! - `segments`: the free runs of the rows (the subrows of p. 48, section 2).
//!
//! The driver is Algorithm 1 (p. 48). The cells are sorted by their global x (line 1), in
//! increasing order only (p. 49 notes that both directions can be tried and differ by about
//! 0.5 % in total movement; one direction is used), with the object index as the tie break.
//! Each cell is tried in the rows from the one nearest to its y, then upward, then downward
//! (p. 49). For each row the lower bound of the cost is the cost of the vertical movement alone;
//! a direction stops when the bound is not below the best cost found (p. 49: "if the lower
//! bound exceeds the minimal cost of an already found legal position, then the movement in this
//! direction can be stopped"; an equal bound cannot improve, and the first of equal costs is
//! kept). Within a row position the segments are tried from the one nearest in x, and a side
//! stops by the same rule with the horizontal distance added to the bound.
//!
//! The cost of a trial is the growth of the objective, Eq. 1 (p. 49), over the row the cell
//! joins, plus the vertical movement of the cell in the same form: `sum e(j) dx(j)^2` over the
//! cells of the row after the trial, less the same sum before it, plus `e(i) dy^2`. It is the
//! squared movement of the cell itself plus what the cells already in the row lose by being
//! pushed. P. 48 names the movement of the cell alone as one example of the cost (line 7); with
//! that cost a cell joins an over-full segment for almost nothing while every cell before it is
//! pushed toward the far end, so a crowded spot against an obstacle is emptied to one side only
//! and the free room across the obstacle or in the next rows is not taken
//! (`an_over_full_segment_beside_an_obstacle_column_is_not_emptied_to_one_side`). Every cluster
//! of the row sits at the best site of its own sum inside the segment, and a trial moves it as
//! one body to another site of the same range (widths are whole sites), so the push never lowers
//! the sum of the cells before: the growth is at least `e(i) dx^2` of the cell, and
//! `e(i) (dx^2 + dy^2)` is a lower bound of the cost, the bound of the stopping rule above.
//!
//! The scope [`Scope::Illegal`] is the incremental use that p. 47 names ("after changing a
//! placed circuit"): the cells that `check` does not report stay and cut the segments like fixed
//! objects; every reported cell is placed, which is both cells of an overlap. [`Scope::Only`]
//! is the same with the cells to place given by the caller, for an edit that adds or changes
//! cells and must leave the others where they are. That cut is ours; the paper does not
//! describe it.

mod abacus;
mod free;
mod segments;
mod window;

pub use free::FreeSites;
pub use window::{MAX_ROWS, Window};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_kernel::Job;

use crate::check::{check, violating_objects};
use crate::codes::{ILLEGAL_RESULT, MULTI_ROW_NOT_LEGAL, NO_SEGMENT};
use crate::model::PlaceModel;

use abacus::Row;
use segments::{Blk, Layout, check_rows};

/// The number of cells between two charges of work units (and two cancel checks). It sets the
/// granularity of the charge only; it does not change the result.
pub const LG_CHARGE_BATCH: u64 = 4096;

/// Which cells [`legalize`] places.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Scope<'a> {
    /// Every movable cell that is not taller than a row.
    All,
    /// Only the cells that `check` reports; the others stay where they are and are obstacles.
    /// An overlap reports both cells of the pair, so a legal cell that a new cell lands on is
    /// placed again too.
    Illegal,
    /// As [`Scope::Illegal`], and the objects marked here (one flag per object) stay and are
    /// obstacles, legal or not: a cell that overlaps one moves. Two marked objects that overlap
    /// fail the check of the result (`PLC0604`).
    IllegalHolding(&'a [bool]),
    /// Only the cells whose flag is set (one flag per object). Every other cell stays where it
    /// is and is an obstacle, also when a flagged cell lands on it, so no other cell moves. The
    /// result must be legal: the others must be clear of each other.
    Only(&'a [bool]),
    /// The flagged `cells` (one flag per object), placed over the other movable cells: of those
    /// only the cells flagged in `kept` stay and are obstacles; every other movable single-row
    /// cell is not seen and may end under a placed cell, so the result is legal only once the
    /// caller has placed those cells again (for example with [`Scope::Window`], the placed cells
    /// held). Fixed objects, legal tall objects and blockages are obstacles as always. The
    /// placed cells are checked as with [`Scope::Only`]: each inside the free segments, on a
    /// site, and clear of each other.
    Over {
        /// One flag per object: the cells to place.
        cells: &'a [bool],
        /// One flag per object: the unflagged cells that stay and are obstacles.
        kept: &'a [bool],
    },
    /// The cells whose flag is set (one flag per object) and the cells around them, by Abacus
    /// in a window (see [`Window`]); every other cell stays and is an obstacle. As with
    /// [`Scope::Only`], the cells without a flag must be legal. The cells of the window may
    /// move; the flagged cells have the larger weight and are held near their places.
    Window {
        /// One flag per object: the cells that changed.
        changed: &'a [bool],
        /// One flag per object: the cells that never move unless they are flagged in `changed`
        /// (the repeaters and gates of a live clock tree). They are obstacles.
        held: &'a [bool],
        /// The size of the window and the limit on a changed cell's move.
        window: Window,
    },
}

/// What a legalisation moved.
#[derive(Copy, Clone, PartialEq, Debug, Default)]
pub struct LgStats {
    /// The mean Euclidean movement of the cells that were placed, in DBU (0 for none).
    pub mean_disp: f64,
    /// The largest Euclidean movement, in DBU.
    pub max_disp: f64,
    /// The number of cells that were placed.
    pub cells: u64,
    /// The number of cells that were placed at another place than they started at.
    pub moved: u64,
    /// The window scope: the changed cells whose window grew (the first window left a cell over
    /// the limit, or a cell without room).
    pub grown: u64,
    /// The window scope: the changed cells placed on the nearest free site after the grown window
    /// still left them over the limit.
    pub fallbacks: u64,
    /// The window scope: the tiles of the last pass (the tasks that ran in parallel).
    pub tiles: u64,
}

impl LgStats {
    /// The notes of the window scope: `PLC0605` when windows grew, `PLC0608` when changed cells
    /// went to the nearest free site.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if self.grown > 0 {
            out.push(Diagnostic::new(
                crate::codes::WINDOW_GREW,
                format!(
                    "{} changed cells needed a window of twice the width",
                    self.grown
                ),
            ));
        }
        if self.fallbacks > 0 {
            out.push(Diagnostic::new(
                crate::codes::WINDOW_FALLBACK,
                format!(
                    "{} changed cells were still over the limit or without room on the grown window and went to the nearest free site",
                    self.fallbacks
                ),
            ));
        }
        out
    }
}

fn blk(x: i64, y: i64, w: i64, h: i64) -> Blk {
    Blk {
        x0: x,
        x1: x + w,
        y0: y,
        y1: y + h,
    }
}

/// The multi-row objects: each one that is legal becomes an obstacle, the first that is not is
/// the error.
#[allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "coordinates; several object arrays share one index"
)]
fn multi_row_obstacles(
    m: &PlaceModel,
    start: &[Point],
    base: &Layout,
    row_h: i64,
) -> Result<Vec<Blk>, Diagnostic> {
    let objs = &m.objs;
    // Items that pass the row rules: (x0, x1, y0, y1, object).
    let mut ok: Vec<(i64, i64, i64, i64, usize)> = Vec::new();
    let mut bad: Vec<usize> = Vec::new();
    for i in 0..objs.len() {
        if !is_tall(m, i) {
            continue;
        }
        let o = objs.orient[i];
        let (w, h) = objs.size(i, o);
        let (w, h) = (i64::from(w), i64::from(h));
        let (x, y) = (i64::from(start[i].x), i64::from(start[i].y));
        // An object that ends inside a row takes that row (a macro has the size of its LEF).
        let rows = if h > 0 { (h + row_h - 1) / row_h } else { 0 };
        let bottom = base.containing(x, x + w, y);
        let on_rows = rows > 0
            && w > 0
            && (0..rows).all(|k| base.containing(x, x + w, y + k * row_h).is_some());
        let seg = bottom.filter(|_| on_rows).map(|j| base.segs[j]);
        match seg {
            Some(s)
                if (x - i64::from(s.x_lo)).rem_euclid(i64::from(s.site_w)) == 0
                    && s.orient == o =>
            {
                ok.push((x, x + w, y, y + h, i));
            }
            _ => bad.push(i),
        }
    }
    // Two of them that overlap are both bad.
    ok.sort_unstable_by_key(|t| (t.0, t.4));
    let mut active: Vec<usize> = Vec::new();
    let mut overlapping = vec![false; ok.len()];
    for k in 0..ok.len() {
        active.retain(|&a| ok[a].1 > ok[k].0);
        for &a in &active {
            if ok[a].2 < ok[k].3 && ok[k].2 < ok[a].3 {
                overlapping[a] = true;
                overlapping[k] = true;
            }
        }
        active.push(k);
    }
    let mut blocks = Vec::new();
    for (k, t) in ok.iter().enumerate() {
        if overlapping[k] {
            bad.push(t.4);
        } else {
            blocks.push(Blk {
                x0: t.0,
                x1: t.1,
                y0: t.2,
                y1: t.3,
            });
        }
    }
    if let Some(&i) = bad.iter().min() {
        return Err(Diagnostic::new(
            MULTI_ROW_NOT_LEGAL,
            format!(
                "object `{}` is taller than a row and is not legal at ({}, {}): it must sit on a row boundary and a site of rows of its orientation, inside the rows, clear of fixed objects, blockages and other tall objects ({} such objects in all); legalise it first",
                objs.name[i],
                start[i].x,
                start[i].y,
                bad.len()
            ),
        ));
    }
    Ok(blocks)
}

/// True for a movable object that is taller than a row in the north orientation. Such an object
/// cannot be turned into a cell of a row: it is an obstacle when it is legal where it is, else
/// an error. Any other movable object is a cell, whatever orientation it has in the snapshot,
/// because a placed cell takes the orientation of its row.
fn is_tall(m: &PlaceModel, i: usize) -> bool {
    m.objs.movable[i] && i64::from(m.objs.h[i]) > i64::from(m.rows.height)
}

/// The squared Euclidean movement of a cell of weight `e`: `e (dx^2 + dy^2)`, the term of the cell
/// in Eq. 1 and the lower bound of the cost of a trial.
fn cost(e: i64, dx: i64, dy: i64) -> i128 {
    i128::from(e) * (i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy))
}

/// The state of the search of one cell: the best row found so far.
struct Search<'a> {
    m: &'a PlaceModel,
    layout: &'a Layout,
    rows: &'a [Row],
    obj: usize,
    xp: i64,
    yp: i64,
    row_h: i64,
    /// The weight `e(i)` of the cell (p. 49, Table 1).
    weight: i64,
    /// The cost, the segment and the width the cell takes there.
    best: Option<(i128, usize, i64)>,
}

impl Search<'_> {
    fn beaten(&self, bound: i128) -> bool {
        self.best.is_some_and(|(c, _, _)| bound >= c)
    }

    /// The width the cell takes in segment `j`, in whole sites, if the cell fits the row.
    fn width_in(&self, j: usize) -> Option<i64> {
        let s = self.layout.segs[j];
        let (w, h) = self.m.objs.size(self.obj, s.orient);
        if i64::from(h) > self.row_h {
            return None;
        }
        let pitch = i64::from(s.site_w);
        Some((i64::from(w) + pitch - 1).div_euclid(pitch) * pitch)
    }

    fn try_seg(&mut self, j: usize, w: i64, dy: i64) {
        // The growth of Eq. 1 over the row holds the horizontal movement of the cell itself.
        if let Some(growth) = self.rows[j].trial(self.xp, w, self.weight) {
            let c = growth + cost(self.weight, 0, dy);
            if self.best.is_none_or(|(b, _, _)| c < b) {
                self.best = Some((c, j, w));
            }
        }
    }

    /// The segments of level `k`, from the one nearest in x outward on both sides.
    fn level(&mut self, k: usize) {
        let l = self.layout.levels[k];
        let dy = l.y - self.yp;
        let p =
            l.lo + self.layout.segs[l.lo..l.hi].partition_point(|s| i64::from(s.x_lo) <= self.xp);
        // To the right: the bound grows with x_lo.
        for j in p..l.hi {
            let dx = i64::from(self.layout.segs[j].x_lo) - self.xp;
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            if let Some(w) = self.width_in(j) {
                self.try_seg(j, w, dy);
            }
        }
        // To the left: the bound grows as x_hi - w falls.
        for j in (l.lo..p).rev() {
            let Some(w) = self.width_in(j) else { continue };
            let dx = self.xp - (i64::from(self.layout.segs[j].x_hi) - w);
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            self.try_seg(j, w, dy);
        }
    }

    /// Algorithm 1 lines 4 to 10 with the stopping rule of p. 49.
    fn run(mut self) -> Option<(usize, i64)> {
        let layout = self.layout;
        let levels = &layout.levels;
        let up = levels.partition_point(|l| l.y < self.yp);
        // The nearest position; below wins a tie.
        let near = match (up.checked_sub(1), levels.get(up)) {
            (Some(d), Some(u)) => {
                if self.yp - levels[d].y <= u.y - self.yp {
                    d
                } else {
                    up
                }
            }
            (Some(d), None) => d,
            (None, Some(_)) => up,
            (None, None) => return None,
        };
        self.level(near);
        for (k, l) in levels.iter().enumerate().skip(near + 1) {
            if self.beaten(cost(self.weight, 0, l.y - self.yp)) {
                break;
            }
            self.level(k);
        }
        for (k, l) in levels.iter().enumerate().take(near).rev() {
            if self.beaten(cost(self.weight, 0, l.y - self.yp)) {
                break;
            }
            self.level(k);
        }
        self.best.map(|(_, j, w)| (j, w))
    }
}

/// A cell placed by [`abacus_place`].
#[derive(Copy, Clone, Debug)]
struct Placed {
    obj: usize,
    /// The left edge.
    x: i64,
    /// The lower edge of its row.
    y: i32,
    orient: Orient,
    /// The width it takes in whole sites.
    w: i64,
}

/// Why [`abacus_place`] stopped.
enum PlaceErr {
    /// This cell fits no segment of the layout.
    NoFit(usize),
    /// The job was cancelled or its budget is spent.
    Job(Box<Diagnostic>),
}

/// Algorithm 1 over `layout` for the cells `todo` (sorted by the caller in the order the cells are
/// taken), each with the weight `weight(i)`. Returns the placed cells in object order. With a
/// `job`, work units are charged every [`LG_CHARGE_BATCH`] cells.
///
/// A cell that fits no segment is an error ([`PlaceErr::NoFit`]), or with `failed` it is left
/// out, pushed there, and the cells after it are placed.
#[allow(clippy::too_many_arguments, reason = "the state of Algorithm 1")]
fn abacus_place(
    m: &PlaceModel,
    layout: &Layout,
    todo: &[usize],
    start: &[Point],
    weight: &dyn Fn(usize) -> i64,
    row_h: i64,
    job: Option<&Job>,
    mut failed: Option<&mut Vec<usize>>,
) -> Result<Vec<Placed>, PlaceErr> {
    let mut rows: Vec<Row> = layout
        .segs
        .iter()
        .map(|s| Row::new(i64::from(s.x_lo), i64::from(s.x_hi), i64::from(s.site_w)))
        .collect();
    let mut pending = 0_u64;
    for &i in todo {
        let (xp, yp) = (i64::from(start[i].x), i64::from(start[i].y));
        let e = weight(i);
        let found = Search {
            m,
            layout,
            rows: &rows,
            obj: i,
            xp,
            yp,
            row_h,
            weight: e,
            best: None,
        }
        .run();
        let Some((j, occupied)) = found else {
            if let Some(f) = failed.as_deref_mut() {
                f.push(i);
                continue;
            }
            return Err(PlaceErr::NoFit(i));
        };
        rows[j].commit(u32::try_from(i).unwrap_or(u32::MAX), xp, occupied, e);
        pending += 1;
        if pending == LG_CHARGE_BATCH
            && let Some(job) = job
        {
            job.charge(pending)
                .map_err(|d| PlaceErr::Job(Box::new(d)))?;
            pending = 0;
        }
    }
    if pending > 0
        && let Some(job) = job
    {
        job.charge(pending)
            .map_err(|d| PlaceErr::Job(Box::new(d)))?;
    }
    let mut placed: Vec<Placed> = Vec::with_capacity(todo.len());
    for (j, row) in rows.iter().enumerate() {
        let s = layout.segs[j];
        let widths: Vec<i64> = row.cells.iter().map(|c| c.1).collect();
        for (k, (obj, x)) in row.positions().into_iter().enumerate() {
            placed.push(Placed {
                obj: obj as usize,
                x,
                y: s.y,
                orient: s.orient,
                w: widths[k],
            });
        }
    }
    // Object order, so a float sum over the result is the same on every run.
    placed.sort_unstable_by_key(|p| p.obj);
    Ok(placed)
}

/// Legalises the cells of `m` from the global positions `start` (one lower-left corner per
/// object) and returns the positions and orientations of all objects and the movement.
///
/// Fixed objects, and with [`Scope::Illegal`] the cells that are legal and with [`Scope::Only`]
/// the cells without a flag, keep their place. A
/// movable object taller than a row that is legal (on a row boundary and a site, inside the
/// rows, clear of fixed objects, blockages and other tall objects) is an obstacle and keeps its
/// place; any other is `PLC0602`. Every other movable cell is placed on a site of a row, in the
/// orientation of the row, by Abacus. The work is serial, so the result depends only on the
/// input. Work units are charged every [`LG_CHARGE_BATCH`] cells.
///
/// # Errors
/// `PLC0601` for a cell that fits no segment (naming it and its width), `PLC0602` for a tall
/// object that is not legal, `KRN0003` when `job` is cancelled and `KRN0002` when its budget is
/// spent.
///
/// # Panics
/// Panics when `start` does not have one entry per object, or the flags of [`Scope::Only`] or
/// [`Scope::Window`] do not have one entry per object.
pub fn legalize(
    m: &PlaceModel,
    start: &[Point],
    scope: Scope<'_>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
    legalize_weighted(m, start, scope, None, job)
}

/// [`legalize`] with a weight `e(i)` per object for Abacus (p. 49, Eq. 1 and Table 1), at
/// least 1: inside a cluster a heavier cell moves less from its global place. `None` gives
/// every cell the weight 1, as [`legalize`]. The window scope keeps its own weights and does
/// not read these.
///
/// # Errors
/// As [`legalize`].
///
/// # Panics
/// As [`legalize`], and when `weights` does not have one entry per object or has an entry
/// below 1.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per step of Algorithm 1, kept in order; coordinates"
)]
pub fn legalize_weighted(
    m: &PlaceModel,
    start: &[Point],
    scope: Scope<'_>,
    weights: Option<&[i64]>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
    if let Some(w) = weights {
        assert!(w.len() == m.objs.len(), "one weight per object");
        assert!(w.iter().all(|&v| v >= 1), "weights of at least 1");
    }
    let objs = &m.objs;
    assert!(start.len() == objs.len(), "one position per object");
    job.check()?;
    let row_h = i64::from(m.rows.height);
    check_rows(&m.rows.rows, row_h)?;
    let base = Layout::new(m.rows.segments.clone());
    let mut pos: Vec<Point> = (0..objs.len())
        .map(|i| {
            if objs.movable[i] {
                start[i]
            } else {
                objs.at[i]
            }
        })
        .collect();
    let mut orient = objs.orient.clone();
    // Tall objects that stay cut the segments.
    let tall = multi_row_obstacles(m, start, &base, row_h)?;
    let layout = base.cut(row_h, &tall)?;
    if let Scope::Window {
        changed,
        held,
        window,
    } = scope
    {
        assert!(
            changed.len() == objs.len() && held.len() == objs.len(),
            "one flag per object"
        );
        let flags = window::Flags { changed, held };
        return window::run(m, start, &layout, flags, window, pos, orient, job);
    }

    let singles: Vec<usize> = (0..objs.len())
        .filter(|&i| objs.movable[i] && !is_tall(m, i))
        .collect();
    let placed_cells = match scope {
        Scope::All => None,
        // The cells that `check` does not report stay: each is inside a segment, on a site, in
        // the orientation of its row and clear of every other object.
        Scope::Illegal => Some(std::borrow::Cow::Owned(violating_objects(
            m,
            start,
            &objs.orient,
        ))),
        // As `Illegal`, and the held objects stay whatever `check` says of them.
        Scope::IllegalHolding(held) => {
            let mut flagged = violating_objects(m, start, &objs.orient);
            for (f, &h) in flagged.iter_mut().zip(held) {
                *f &= !h;
            }
            Some(std::borrow::Cow::Owned(flagged))
        }
        Scope::Window { .. } => unreachable!("the window scope returns above"),
        Scope::Only(cells) => {
            assert!(cells.len() == objs.len(), "one flag per object");
            Some(std::borrow::Cow::Borrowed(cells))
        }
        Scope::Over { cells, kept } => {
            assert!(
                cells.len() == objs.len() && kept.len() == objs.len(),
                "one flag per object"
            );
            Some(std::borrow::Cow::Borrowed(cells))
        }
    };
    // With `Over` only the kept cells are obstacles; the others are not seen.
    let seen = |i: usize| match scope {
        Scope::Over { kept, .. } => kept[i],
        _ => true,
    };
    let (layout, mut todo) = match placed_cells {
        None => (layout, singles),
        Some(flagged) => {
            let kept: Vec<usize> = singles
                .iter()
                .copied()
                .filter(|&i| !flagged[i] && seen(i))
                .collect();
            let blocks: Vec<Blk> = kept
                .iter()
                .map(|&i| {
                    let (w, h) = objs.size(i, objs.orient[i]);
                    blk(
                        i64::from(start[i].x),
                        i64::from(start[i].y),
                        i64::from(w),
                        i64::from(h),
                    )
                })
                .collect();
            let mut is_kept = vec![false; objs.len()];
            for &i in &kept {
                is_kept[i] = true;
            }
            let todo: Vec<usize> = singles
                .into_iter()
                .filter(|&i| !is_kept[i] && flagged[i])
                .collect();
            (layout.cut(row_h, &blocks)?, todo)
        }
    };
    job.check()?;

    // Algorithm 1 line 1: by x, then by object.
    todo.sort_unstable_by_key(|&i| (start[i].x, i));

    let weight = |i: usize| weights.map_or(1, |w| w[i]);
    let placed = match abacus_place(m, &layout, &todo, start, &weight, row_h, Some(job), None) {
        Ok(p) => p,
        Err(PlaceErr::Job(d)) => return Err(*d),
        Err(PlaceErr::NoFit(i)) => {
            let (w, _) = objs.size(i, Orient::N);
            return Err(Diagnostic::new(
                NO_SEGMENT,
                format!(
                    "cell `{}` of width {w} fits in no row segment: every segment is narrower than the cell or has too few free sites left",
                    objs.name[i]
                ),
            ));
        }
    };
    let taken: Vec<(usize, i64)> = placed.iter().map(|p| (p.obj, p.w)).collect();

    // Algorithm 2 lines 14 to 21: cell positions from cluster positions.
    let mut stats = LgStats::default();
    let mut total = 0.0_f64;
    for p in &placed {
        let (i, x, y) = (p.obj, p.x, p.y);
        let x32 = i32::try_from(x).unwrap_or(0);
        debug_assert_eq!(i64::from(x32), x, "a cluster lies inside its segment");
        pos[i] = Point { x: x32, y };
        orient[i] = p.orient;
        #[allow(
            clippy::cast_precision_loss,
            reason = "a distance for reporting; 32-bit coordinates"
        )]
        let d = {
            let dx = (x - i64::from(start[i].x)) as f64;
            let dy = (i64::from(y) - i64::from(start[i].y)) as f64;
            (dx * dx + dy * dy).sqrt()
        };
        total += d;
        stats.max_disp = stats.max_disp.max(d);
        stats.cells += 1;
        stats.moved += u64::from(d > 0.0);
    }
    if stats.cells > 0 {
        #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
        let n = stats.cells as f64;
        stats.mean_disp = total / n;
    }
    // A result that is not legal is never returned. With `Only` the cells that stay are the
    // caller's (legal by its precondition) and every placed cell is checked against the segments
    // they leave, so the check costs the placed cells, not the design.
    match scope {
        Scope::Only(_) | Scope::Over { .. } => verify_placed(&layout, &taken, &pos)?,
        Scope::All | Scope::Illegal | Scope::IllegalHolding(_) => verify(m, &pos, &orient)?,
        Scope::Window { .. } => unreachable!("the window scope returns above"),
    }
    Ok((pos, orient, stats))
}

/// Checks the cells that [`Scope::Only`] placed: each lies inside one free segment of `layout` (the
/// rows cut by every cell that stayed) on a site, and no two of them overlap. Sorted by (y, x, object).
///
/// # Errors
/// `PLC0604` naming the first cell that breaks it; it guards against an error in the engine.
fn verify_placed(layout: &Layout, taken: &[(usize, i64)], pos: &[Point]) -> Result<(), Diagnostic> {
    let mut v: Vec<(i64, i64, i64, usize)> = taken
        .iter()
        .map(|&(i, w)| (i64::from(pos[i].y), i64::from(pos[i].x), w, i))
        .collect();
    v.sort_unstable();
    let bad = |i: usize, why: &str| {
        Diagnostic::new(
            ILLEGAL_RESULT,
            format!("the legalised placement is not legal: placed object {i} {why}"),
        )
    };
    for (k, &(y, x, w, i)) in v.iter().enumerate() {
        let Some(j) = layout.containing(x, x + w, y) else {
            return Err(bad(i, "is outside every free segment"));
        };
        let s = layout.segs[j];
        if (x - i64::from(s.x_lo)).rem_euclid(i64::from(s.site_w)) != 0 {
            return Err(bad(i, "is off the sites of its row"));
        }
        if let Some(&(py, px, pw, _)) = k.checked_sub(1).map(|p| &v[p])
            && py == y
            && px + pw > x
        {
            return Err(bad(i, "overlaps another placed cell"));
        }
    }
    Ok(())
}

/// Checks a legalised placement with [`check`].
///
/// # Errors
/// `PLC0604` with the count of each kind of violation when `check` reports any. Legalisation
/// calls this on its result. For rows that pass `PLC0603` it guards against an error in the
/// engine, except with [`Scope::Only`]: cells without a flag stay, so a caller's input that is
/// not legal comes out here too.
pub fn verify(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Result<(), Diagnostic> {
    let report = check(m, pos, orient);
    if report.is_legal() {
        return Ok(());
    }
    Err(Diagnostic::new(
        ILLEGAL_RESULT,
        format!("the legalised placement is not legal: {}", report.summary()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Segment;

    fn layout() -> Layout {
        Layout::new(vec![Segment {
            y: 0,
            x_lo: 0,
            x_hi: 20,
            site_w: 1,
            orient: Orient::N,
        }])
    }

    fn at(x: i32) -> Point {
        Point { x, y: 0 }
    }

    /// The check of the placed cells names an overlap, a cell outside the free segments and a
    /// cell off its sites; two cells side by side pass.
    #[test]
    fn the_check_of_placed_cells_finds_what_is_not_legal() {
        let l = layout();
        assert!(verify_placed(&l, &[(0, 4), (1, 4)], &[at(0), at(4)]).is_ok());
        let e = verify_placed(&l, &[(0, 4), (1, 4)], &[at(0), at(2)]).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0604");
        assert!(
            e.message.contains("placed object 1 overlaps"),
            "{}",
            e.message
        );
        let e = verify_placed(&l, &[(0, 4)], &[at(18)]).unwrap_err();
        assert!(
            e.message.contains("outside every free segment"),
            "{}",
            e.message
        );
        let coarse = Layout::new(vec![Segment {
            site_w: 2,
            ..l.segs[0]
        }]);
        let e = verify_placed(&coarse, &[(0, 4)], &[at(1)]).unwrap_err();
        assert!(e.message.contains("off the sites"), "{}", e.message);
    }
}
