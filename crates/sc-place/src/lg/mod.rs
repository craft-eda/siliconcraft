//! Legalisation: Abacus on the row segments of the model.
//!
//! P. Spindler, U. Schlichtmann, F. M. Johannes, "Abacus: Fast Legalization of Standard Cell
//! Circuits with Minimal Movement", ISPD 2008, pp. 47-53 (doi 10.1145/1353629.1353640). Page
//! numbers are those of the proceedings. See the design page `legalisation`.
//!
//! - `abacus`: the clusters of one row, p. 49 Eqs. 1 to 5 and p. 50 Algorithm 2.
//! - `segments`: the free runs of the rows (the subrows of p. 48, section 2).
//!
//! The driver is Algorithm 1 (p. 48). The cells are sorted by their global x (line 1), with
//! the object index as the tie break. The pass runs in both directions and the better result
//! is kept (p. 49: "the cells can be sorted according to increasing or decreasing position,
//! and both sorting approaches can be tried out"): see `Sweep`.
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
//!
//! Cells of several rows. A movable standard cell whose height is a whole number of rows (two
//! or more) is placed in the same pass, in the same order by x. It is the extension of Abacus
//! to cells of mixed heights (C.-H. Wang, Y.-Y. Wu, J. Chen, Y.-W. Chang, S.-Y. Kuo, W. Zhu,
//! G. Fan, "An Effective Legalization Algorithm for Mixed-Cell-Height Standard Cells",
//! ASP-DAC 2017, pp. 450-455): cells are legalised from left to right, each cell is tried in
//! the rows around it, and a cell of several rows takes the same sites in each of its rows. Of
//! that method only the case in which a cell of several rows is never part of a cluster is
//! built here (the case the authors name as the one in which the row placement stays optimal):
//! once placed such a cell is a wall. It ends the segments it lies in and a new segment starts
//! behind it (`Run::split`); the cells already in those segments give way to the left by
//! `PlaceRow` with the row ended at the wall (`abacus::Row::end_at`), and the free sites left
//! of a wall stay in their segment, where later cells still take them. The cells of one row
//! on both sides of it are placed by Abacus, and a design without such cells has no wall and no
//! split. The cost of a place `x` is the growth of Eq. 1 in the same form as for a cell of
//! one row: `e (dx^2 + dy^2)` of the cell plus what the cells of its rows lose by giving way.
//! The first term grows and the second falls with `x` between the site nearest the global x
//! and the first site right of the last cluster of every row, so the best site between the two
//! is found by a ternary search on the site index (`TallSearch::settle`); this search is
//! ours. A cell of an even number of rows starts only on the rows its supply rails fit
//! ([`RowFit`]); one whose rows cannot be derived from its rails is `PLC0610`. Blocks, masters
//! whose height is not a whole number of rows and masters without a supply pin shape on their
//! lower and upper edge (the macros of a Bookshelf design) are not placed: a legal one is an
//! obstacle, any other is `PLC0602`.

mod abacus;
mod free;
pub mod hooks;
mod segments;
mod window;

pub use free::FreeSites;
pub use window::{MAX_ROWS, Window};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_kernel::Job;

use crate::check::{check, violating_objects};
use crate::codes::{ILLEGAL_RESULT, MULTI_ROW_NOT_LEGAL, NO_ROW_FIT, NO_SEGMENT, NO_STACKED_ROWS};
use crate::model::{PlaceModel, Segment};
use craft_db::row_fit::RowFit;

use abacus::Row;
use segments::{Blk, Layout, check_rows};

/// The number of cells between two charges of work units (and two cancel checks). It sets the
/// granularity of the charge only; it does not change the result.
pub const LG_CHARGE_BATCH: u64 = 4096;

/// Which cells [`legalize`] places.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Scope<'a> {
    /// Every movable cell: the cells of one row and the standard cells of a whole number of
    /// rows. A movable block is not placed.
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
    /// The result is that of the pass in decreasing order of x (`Sweep`). Never set by the
    /// window scope, which runs one pass in each window.
    pub leftward: bool,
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

/// The multi-row objects that stay (`placed` is false for them): each one that is legal becomes
/// an obstacle, the first that is not is the error. `orient` is the orientation each has.
#[allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "coordinates; several object arrays share one index"
)]
fn multi_row_obstacles(
    m: &PlaceModel,
    start: &[Point],
    orient: &[Orient],
    base: &Layout,
    row_h: i64,
    placed: &dyn Fn(usize) -> bool,
) -> Result<Vec<Blk>, Diagnostic> {
    let objs = &m.objs;
    // Items that pass the row rules: (x0, x1, y0, y1, object).
    let mut ok: Vec<(i64, i64, i64, i64, usize)> = Vec::new();
    let mut bad: Vec<usize> = Vec::new();
    for i in 0..objs.len() {
        if !is_tall(m, i) || placed(i) {
            continue;
        }
        let o = orient[i];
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
                    && s.orient == o
                    && (objs.fit[i] == RowFit::Unknown || objs.fit[i].allows(s.orient)) =>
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
                "object `{}` is taller than a row, is not placed by this run and is not legal at ({}, {}): it must sit on a row boundary and a site of rows of its orientation and supply rail, inside the rows, clear of fixed objects, blockages and other tall objects ({} such objects in all); legalise it first",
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
/// cannot be turned into a cell of one row: it is a cell of several rows ([`tall_rows`]), or an
/// object that is an obstacle when it is legal where it is and else an error. Any other movable
/// object is a cell of one row, whatever orientation it has in the snapshot, because a placed
/// cell takes the orientation of its row.
fn is_tall(m: &PlaceModel, i: usize) -> bool {
    m.objs.movable[i] && i64::from(m.objs.h[i]) > i64::from(m.rows.height)
}

/// The number of rows of a tall object that legalisation places: a movable standard cell (not a
/// block) whose height in the north orientation is a whole number of rows, two or more, and
/// whose master has a supply pin shape on its lower and upper edge ([`RowFit`]). `None` for
/// every other object.
fn tall_rows(m: &PlaceModel, i: usize) -> Option<i64> {
    let (h, row_h) = (i64::from(m.objs.h[i]), i64::from(m.rows.height));
    (is_tall(m, i) && m.objs.fit[i] != RowFit::NotCell && row_h > 0 && h % row_h == 0)
        .then(|| h / row_h)
}

/// True for a movable object that legalisation places: a cell of one row, or a standard cell of
/// a whole number of rows with supply rails on its edges. False for a fixed object and for any
/// other movable object taller than a row (a block).
#[must_use]
pub fn places(m: &PlaceModel, i: usize) -> bool {
    m.objs.movable[i] && (!is_tall(m, i) || tall_rows(m, i).is_some())
}

/// The segments of a run of Algorithm 1 and their cells. The segments of a row position are a
/// list by x that grows when a cell of several rows is placed ([`Run::split`]); the list of a
/// position is sized by its own segments.
struct Run {
    /// The row state of each segment; a new segment is added at the end.
    rows: Vec<Row>,
    /// The row position (`y`), orientation and site of each segment. The x range is in `rows`.
    seg: Vec<Segment>,
    /// Per row position, its segments by x.
    levels: Vec<Vec<usize>>,
    /// The lower edge of each row position.
    ys: Vec<i64>,
}

impl Run {
    fn new(layout: &Layout) -> Run {
        Run {
            rows: layout
                .segs
                .iter()
                .map(|s| Row::new(i64::from(s.x_lo), i64::from(s.x_hi), i64::from(s.site_w)))
                .collect(),
            seg: layout.segs.clone(),
            levels: layout
                .levels
                .iter()
                .map(|l| (l.lo..l.hi).collect())
                .collect(),
            ys: layout.levels.iter().map(|l| l.y).collect(),
        }
    }

    /// The first x of segment `j` that no cell takes: the end of its last cluster. A wall at
    /// or right of it pushes no cell.
    fn front(&self, j: usize) -> i64 {
        let r = &self.rows[j];
        r.clusters.last().map_or(r.x_lo, |c| c.x + c.w)
    }

    /// The first x a wall can take in segment `j`: the cells of the segment, pushed to its
    /// start, end there.
    fn packed(&self, j: usize) -> i64 {
        self.rows[j].x_lo + self.rows[j].used
    }

    /// Ends segment `j` of row position `k` at `x` and starts a new segment at `x + w`: a cell
    /// of several rows at `[x, x + w)` is a wall between them. The cells of `j` give way to
    /// the left; `x` is at or right of [`Run::packed`].
    fn split(&mut self, k: usize, j: usize, x: i64, w: i64) {
        let old_hi = self.rows[j].x_hi;
        self.rows[j].end_at(x);
        if old_hi > x + w {
            let id = self.rows.len();
            self.rows.push(Row::new(x + w, old_hi, self.rows[j].pitch));
            self.seg.push(self.seg[j]);
            let rows = &self.rows;
            let at = self.levels[k].partition_point(|&r| rows[r].x_lo < x + w);
            self.levels[k].insert(at, id);
        }
    }
}

/// The squared Euclidean movement of a cell of weight `e`: `e (dx^2 + dy^2)`, the term of the cell
/// in Eq. 1 and the lower bound of the cost of a trial.
fn cost(e: i64, dx: i64, dy: i64) -> i128 {
    i128::from(e) * (i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy))
}

/// The state of the search of one cell: the best row found so far.
struct Search<'a> {
    m: &'a PlaceModel,
    st: &'a Run,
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
        let s = self.st.seg[j];
        let (w, h) = self.m.objs.size(self.obj, s.orient);
        if i64::from(h) > self.row_h {
            return None;
        }
        let pitch = i64::from(s.site_w);
        Some((i64::from(w) + pitch - 1).div_euclid(pitch) * pitch)
    }

    fn try_seg(&mut self, j: usize, w: i64, dy: i64) {
        // The growth of Eq. 1 over the row holds the horizontal movement of the cell itself.
        if let Some(growth) = self.st.rows[j].trial(self.xp, w, self.weight) {
            let c = growth + cost(self.weight, 0, dy);
            if self.best.is_none_or(|(b, _, _)| c < b) {
                self.best = Some((c, j, w));
            }
        }
    }

    /// The segments of level `k`, from the one nearest in x outward on both sides.
    fn level(&mut self, k: usize) {
        let st = self.st;
        let ids = &st.levels[k];
        let dy = st.ys[k] - self.yp;
        let p = ids.partition_point(|&j| st.rows[j].x_lo <= self.xp);
        // To the right: the bound grows with x_lo.
        for &j in &ids[p..] {
            let dx = st.rows[j].x_lo - self.xp;
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            if let Some(w) = self.width_in(j) {
                self.try_seg(j, w, dy);
            }
        }
        // To the left: the bound grows as x_hi - w falls.
        for &j in ids[..p].iter().rev() {
            let Some(w) = self.width_in(j) else { continue };
            let dx = self.xp - (st.rows[j].x_hi - w);
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            self.try_seg(j, w, dy);
        }
    }

    /// Algorithm 1 lines 4 to 10 with the stopping rule of p. 49.
    fn run(mut self) -> Option<(usize, i64)> {
        let ys = &self.st.ys;
        let near = nearest_level(ys, self.yp)?;
        self.level(near);
        for (k, &y) in ys.iter().enumerate().skip(near + 1) {
            if self.beaten(cost(self.weight, 0, y - self.yp)) {
                break;
            }
            self.level(k);
        }
        for (k, &y) in ys.iter().enumerate().take(near).rev() {
            if self.beaten(cost(self.weight, 0, y - self.yp)) {
                break;
            }
            self.level(k);
        }
        self.best.map(|(_, j, w)| (j, w))
    }
}

/// The row position nearest to `yp`; below wins a tie. `None` without rows.
fn nearest_level(ys: &[i64], yp: i64) -> Option<usize> {
    let up = ys.partition_point(|&y| y < yp);
    match (up.checked_sub(1), ys.get(up)) {
        (Some(d), Some(&u)) => Some(if yp - ys[d] <= u - yp { d } else { up }),
        (Some(d), None) => Some(d),
        (None, Some(_)) => Some(up),
        (None, None) => None,
    }
}

/// The place found for a cell of several rows: the cost, the left edge, the row position of
/// its lower edge, the segment it takes in each of its rows and its width in whole sites.
struct TallPlace {
    cost: i128,
    x: i64,
    level: usize,
    segs: Vec<usize>,
    w: i64,
}

/// The search of the place of one cell of `n` rows: `n` row positions in a row and a site that
/// their segments share (see the module comment). The row positions are tried in the order of
/// [`Search::run`] with the same stopping rule; within a position the segments of the lower row
/// from the nearest in x outward, and for each the segments of the rows above that share sites
/// with it, nearest first.
struct TallSearch<'a> {
    m: &'a PlaceModel,
    st: &'a Run,
    obj: usize,
    xp: i64,
    yp: i64,
    row_h: i64,
    weight: i64,
    /// The number of rows of the cell.
    n: usize,
    best: Option<TallPlace>,
    /// The segments of the rows below the one in work.
    path: Vec<usize>,
}

/// The sites a wall may take in the segments chosen so far: `[packed, end - w]` with every cell
/// of those segments pushed to the left, and from `front` on no cell is pushed.
#[derive(Copy, Clone)]
struct Span {
    packed: i64,
    front: i64,
    end: i64,
}

/// What does not change while the rows of one lower segment are searched: the row position of
/// the lower row, the width of the cell there, the vertical movement and the site grid.
#[derive(Copy, Clone)]
struct Lower {
    level: usize,
    w: i64,
    dy: i64,
    pitch: i64,
    x0: i64,
}

impl TallSearch<'_> {
    fn beaten(&self, bound: i128) -> bool {
        self.best.as_ref().is_some_and(|b| bound >= b.cost)
    }

    /// The width the cell takes on segment `j` as its lower row, in whole sites: `None` when
    /// the rails of the cell do not fit the row or the cell is not `n` rows tall there.
    fn width_on(&self, j: usize) -> Option<i64> {
        let s = self.st.seg[j];
        if !self.m.objs.fit[self.obj].allows(s.orient) {
            return None;
        }
        let (w, h) = self.m.objs.size(self.obj, s.orient);
        if i64::from(h) != i64::try_from(self.n).ok()? * self.row_h {
            return None;
        }
        let pitch = i64::from(s.site_w);
        Some((i64::from(w) + pitch - 1).div_euclid(pitch) * pitch)
    }

    /// The cost of the wall at `x` in the segments of `path`: the movement of the cell plus
    /// what the cells of its rows lose by giving way.
    fn price(&self, x: i64, dy: i64) -> Option<i128> {
        let mut c = cost(self.weight, x - self.xp, dy);
        for &j in &self.path {
            c += self.st.rows[j].end_trial(x)?;
        }
        Some(c)
    }

    /// The best site of the wall in the segments of `path`, which share the sites of `span`.
    /// Between the site nearest the global x and the first site that pushes no cell the
    /// movement of the cell grows and the loss of the pushed cells falls, so the least sum is
    /// found by a ternary search on the site index; a tie takes the site nearer the global x.
    fn settle(&mut self, lo: Lower, span: Span) {
        let Lower {
            level,
            w,
            dy,
            pitch,
            x0,
        } = lo;
        let up = |v: i64| x0 + (v - x0 + pitch - 1).div_euclid(pitch) * pitch;
        let first = up(span.packed);
        let last = x0 + (span.end - w - x0).div_euclid(pitch) * pitch;
        if first > last {
            return;
        }
        // The nearest site; a tie goes right, as for a cluster.
        let near = x0 + (2 * (self.xp - x0) + pitch).div_euclid(2 * pitch) * pitch;
        let from = near.clamp(first, last);
        if self.beaten(cost(self.weight, from - self.xp, dy)) {
            return;
        }
        let to = near.clamp(up(span.front).min(last), last).max(from);
        let at = |t: i64| from + t * pitch;
        let (mut a, mut b) = (0_i64, (to - from) / pitch);
        while b - a > 2 {
            let third = (b - a) / 3;
            let (m1, m2) = (a + third, b - third);
            let (Some(c1), Some(c2)) = (self.price(at(m1), dy), self.price(at(m2), dy)) else {
                return;
            };
            if c1 <= c2 {
                b = m2;
            } else {
                a = m1;
            }
        }
        for t in a..=b {
            let x = at(t);
            let Some(c) = self.price(x, dy) else { return };
            if self.best.as_ref().is_none_or(|best| c < best.cost) {
                self.best = Some(TallPlace {
                    cost: c,
                    x,
                    level,
                    segs: self.path.clone(),
                    w,
                });
            }
        }
    }

    /// The rows above the lower one: row `i` of the cell, with `span` the sites the segments
    /// of the rows below share.
    fn climb(&mut self, lo: Lower, i: usize, span: Span) {
        if i == self.n {
            self.settle(lo, span);
            return;
        }
        let st = self.st;
        let ids = &st.levels[lo.level + i];
        let p = ids.partition_point(|&j| st.rows[j].x_lo <= self.xp);
        // To the right, then to the left, each while the segment shares sites with the span.
        for &j in &ids[p..] {
            let r = &st.rows[j];
            if r.x_lo >= span.end {
                break;
            }
            let dx = st.packed(j).max(span.packed) - self.xp;
            if self.beaten(cost(self.weight, dx.max(0), lo.dy)) {
                break;
            }
            self.above(lo, i, j, span);
        }
        for &j in ids[..p].iter().rev() {
            let r = &st.rows[j];
            if r.x_hi <= span.packed {
                break;
            }
            let dx = self.xp - (r.x_hi.min(span.end) - lo.w);
            if self.beaten(cost(self.weight, dx.max(0), lo.dy)) {
                break;
            }
            self.above(lo, i, j, span);
        }
    }

    /// Segment `j` as row `i` of the cell.
    fn above(&mut self, lo: Lower, i: usize, j: usize, span: Span) {
        let st = self.st;
        let r = &st.rows[j];
        // The rows of the cell share one site grid.
        if r.pitch != lo.pitch || (r.x_lo - lo.x0).rem_euclid(lo.pitch) != 0 {
            return;
        }
        let span = Span {
            packed: span.packed.max(st.packed(j)),
            front: span.front.max(st.front(j)),
            end: span.end.min(r.x_hi),
        };
        if span.end - span.packed < lo.w {
            return;
        }
        self.path.push(j);
        self.climb(lo, i + 1, span);
        self.path.pop();
    }

    /// Segment `j` of row position `k` as the lower row of the cell.
    fn lower(&mut self, k: usize, j: usize, w: i64, dy: i64) {
        let st = self.st;
        let r = &st.rows[j];
        let span = Span {
            packed: st.packed(j),
            front: st.front(j),
            end: r.x_hi,
        };
        if span.end - span.packed < w {
            return;
        }
        let lo = Lower {
            level: k,
            w,
            dy,
            pitch: r.pitch,
            x0: r.x_lo,
        };
        self.path.clear();
        self.path.push(j);
        self.climb(lo, 1, span);
    }

    /// The segments of row position `k` as the lower row, nearest in x first.
    fn level(&mut self, k: usize) {
        let st = self.st;
        // The row positions above must follow at one row height each.
        if k + self.n > st.ys.len() {
            return;
        }
        let stacked = (1..self.n)
            .all(|i| i64::try_from(i).is_ok_and(|d| st.ys[k + i] == st.ys[k] + d * self.row_h));
        if !stacked {
            return;
        }
        let ids = &st.levels[k];
        let dy = st.ys[k] - self.yp;
        let p = ids.partition_point(|&j| st.rows[j].x_lo <= self.xp);
        for &j in &ids[p..] {
            let dx = st.packed(j) - self.xp;
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            if let Some(w) = self.width_on(j) {
                self.lower(k, j, w, dy);
            }
        }
        for &j in ids[..p].iter().rev() {
            let Some(w) = self.width_on(j) else { continue };
            let dx = self.xp - (st.rows[j].x_hi - w);
            if self.beaten(cost(self.weight, dx.max(0), dy)) {
                break;
            }
            self.lower(k, j, w, dy);
        }
    }

    fn run(mut self) -> Option<TallPlace> {
        let ys = &self.st.ys;
        let near = nearest_level(ys, self.yp)?;
        self.level(near);
        for (k, &y) in ys.iter().enumerate().skip(near + 1) {
            if self.beaten(cost(self.weight, 0, y - self.yp)) {
                break;
            }
            self.level(k);
        }
        for (k, &y) in ys.iter().enumerate().take(near).rev() {
            if self.beaten(cost(self.weight, 0, y - self.yp)) {
                break;
            }
            self.level(k);
        }
        self.best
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
    /// The number of rows it takes, from `y` upward.
    rows: i64,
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
    let mut st = Run::new(layout);
    // The cells of several rows, placed for good as they are found.
    let mut walls: Vec<Placed> = Vec::new();
    let mut pending = 0_u64;
    for &i in todo {
        let (xp, yp) = (i64::from(start[i].x), i64::from(start[i].y));
        let e = weight(i);
        let done = if let Some(n) = tall_rows(m, i) {
            let found = TallSearch {
                m,
                st: &st,
                obj: i,
                xp,
                yp,
                row_h,
                weight: e,
                n: usize::try_from(n).unwrap_or(usize::MAX),
                best: None,
                path: Vec::new(),
            }
            .run();
            found.map(|t| {
                let s = st.seg[t.segs[0]];
                for (d, &j) in t.segs.iter().enumerate() {
                    st.split(t.level + d, j, t.x, t.w);
                }
                walls.push(Placed {
                    obj: i,
                    x: t.x,
                    y: s.y,
                    orient: s.orient,
                    w: t.w,
                    rows: n,
                });
            })
        } else {
            let found = Search {
                m,
                st: &st,
                obj: i,
                xp,
                yp,
                row_h,
                weight: e,
                best: None,
            }
            .run();
            found.map(|(j, occupied)| {
                st.rows[j].commit(u32::try_from(i).unwrap_or(u32::MAX), xp, occupied, e);
            })
        };
        if done.is_none() {
            if let Some(f) = failed.as_deref_mut() {
                f.push(i);
                continue;
            }
            return Err(PlaceErr::NoFit(i));
        }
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
    placed.append(&mut walls);
    for (j, row) in st.rows.iter().enumerate() {
        let s = st.seg[j];
        let widths: Vec<i64> = row.cells.iter().map(|c| c.1).collect();
        for (k, (obj, x)) in row.positions().into_iter().enumerate() {
            placed.push(Placed {
                obj: obj as usize,
                x,
                y: s.y,
                orient: s.orient,
                w: widths[k],
                rows: 1,
            });
        }
    }
    // Object order, so a float sum over the result is the same on every run.
    placed.sort_unstable_by_key(|p| p.obj);
    Ok(placed)
}

/// The largest movement that doubles the score of a result of `Sweep`, in row heights: the
/// constant of the score of the ICCAD 2017 contest on the legalisation of cells of several
/// heights, as H. Li, W.-K. Chow, G. Chen, E. F. Y. Young, B. Yu, "Routability-Driven and
/// Fence-Aware Legalization for Mixed-Cell-Height Circuits", DAC 2018, Eq. 10 and section 4,
/// give it (`1 + max d / 100`, movement in row heights, section 2).
const SCORE_ROWS: i64 = 100;

/// The result of the pass in decreasing order is kept when its score is lower by more than one
/// part in this many. The paper measures about 0.5 % between the total movements of the two
/// orders on its benchmarks (p. 49), so a difference of that size is what two orders give on
/// any design; the use of it as a margin is ours (design page, Evidence).
const SCORE_MARGIN: i128 = 200;

/// Algorithm 1 in both orders of x, the better result kept (p. 49 of the paper: "the cells can
/// be sorted according to increasing or decreasing position, and both sorting approaches can
/// be tried out"; which result to keep is not stated there).
///
/// A pass in increasing order hands the cells that a crowded spot cannot hold to the right:
/// a cell joins the end of a cluster, the clusters before it give way to the left as far as
/// their cost allows, and what is over goes on to the cells behind. When the free room lies
/// on the left of the crowded spot, the pass reaches the right end of the rows with cells
/// left over and throws them back across the spot, far from their places. The pass in
/// decreasing order is the same pass on the rows mirrored in x ([`Sweep::left`]); it hands
/// its overflow to the left.
///
/// The result of the decreasing order is kept when its score is the smaller one by more than
/// 0.5 % ([`SCORE_MARGIN`]); any other case keeps the increasing order. The score is the one that Li et al. (see [`SCORE_ROWS`]) take from the contest for the average
/// and the largest movement together: the sum of the movements times one plus the largest
/// movement over 100 row heights, with the movement `|dx| + |dy|` from the global place (their
/// Eq. 1). Two things differ from their Eq. 10: the sum is over all placed cells with the
/// weight `e(i)` of each, not a mean of the means per cell height, and the terms for
/// wirelength and pin access are left out. The value of Eq. 1 of Abacus alone is not the
/// test: on rows of cells of one row with an over-full block at the right edge the pass in
/// increasing order has the smaller sum of squares and leaves cells thrown across the block
/// (design page, Evidence). The score is an exact integer, so the choice depends only on the
/// input. A run whose pass in increasing order finds no place for a cell ends with that
/// error, as one pass does; when only the pass in decreasing order fails, the other is kept.
///
/// The two passes are independent and run in parallel (two tasks; each is serial, as
/// Algorithm 1 is). Memory: two times the state of one pass (its segments and clusters), the
/// mirrored segments and one copy of the positions (one entry per object) for the mirrored
/// places. Work units are those of one pass: the
/// pass in increasing order charges the job and sees a cancel, the other one neither, so a
/// budget stops a run at the same cell on every run and a cancelled run ends when both tasks
/// have ended.
struct Sweep<'a> {
    m: &'a PlaceModel,
    layout: &'a Layout,
    start: &'a [Point],
    weights: Option<&'a [i64]>,
    row_h: i64,
}

impl Sweep<'_> {
    fn weight(&self, i: usize) -> i64 {
        self.weights.map_or(1, |w| w[i])
    }

    /// The pass in increasing order of x (Algorithm 1 line 1: by x, then by object).
    fn right(&self, todo: &[usize], job: &Job) -> Result<Vec<Placed>, PlaceErr> {
        let mut todo = todo.to_vec();
        todo.sort_unstable_by_key(|&i| (self.start[i].x, i));
        let weight = |i: usize| self.weight(i);
        abacus_place(
            self.m,
            self.layout,
            &todo,
            self.start,
            &weight,
            self.row_h,
            Some(job),
            None,
        )
    }

    /// The pass in decreasing order of x: the pass in increasing order on the rows and the
    /// places mirrored in x (`x -> pivot - x`, `pivot` the sum of the two ends of the rows, so
    /// the mirrored rows cover the same range), with the places turned back. A cell of width
    /// `w` (in whole sites) at `x` is at `pivot - x - w` in the mirror. A segment starts and
    /// ends on a site and widths are whole sites, so a site of the mirror is a site of the row.
    fn left(&self, todo: &[usize]) -> Result<Vec<Placed>, PlaceErr> {
        let segs = &self.layout.segs;
        let (Some(lo), Some(hi), Some(pitch)) = (
            segs.iter().map(|s| i64::from(s.x_lo)).min(),
            segs.iter().map(|s| i64::from(s.x_hi)).max(),
            segs.first().map(|s| i64::from(s.site_w).max(1)),
        ) else {
            return Err(PlaceErr::NoFit(todo.first().copied().unwrap_or(0)));
        };
        let pivot = lo + hi;
        let turn = |x: i64| i32::try_from(pivot - x).unwrap_or(0);
        let mut mirrored: Vec<Segment> = segs
            .iter()
            .map(|s| Segment {
                x_lo: turn(i64::from(s.x_hi)),
                x_hi: turn(i64::from(s.x_lo)),
                ..*s
            })
            .collect();
        mirrored.sort_unstable_by_key(|s| (s.y, s.x_lo));
        let layout = Layout::new(mirrored);
        // A place far outside the rows is limited to the range of a coordinate; the pass then
        // sees it nearer than it is, which can only make this pass worse, never wrong.
        let mut start = self.start.to_vec();
        for &i in todo {
            let (w, _) = self.m.objs.size(i, Orient::N);
            let w = (i64::from(w) + pitch - 1).div_euclid(pitch) * pitch;
            let x = pivot - i64::from(self.start[i].x) - w;
            start[i].x =
                i32::try_from(x.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0);
        }
        let mut todo = todo.to_vec();
        todo.sort_unstable_by_key(|&i| (start[i].x, i));
        let weight = |i: usize| self.weight(i);
        let mut placed = abacus_place(
            self.m, &layout, &todo, &start, &weight, self.row_h, None, None,
        )?;
        for p in &mut placed {
            p.x = pivot - p.x - p.w;
        }
        Ok(placed)
    }

    /// The score of a result, less is better: `(D + max d(i)) sum e(i) d(i)` over the placed
    /// cells, with `d(i) = |dx(i)| + |dy(i)|` at the real places and `D` = [`SCORE_ROWS`] row
    /// heights. An exact integer.
    fn score(&self, placed: &[Placed]) -> i128 {
        let (mut largest, mut sum) = (0_i64, 0_i128);
        for p in placed {
            let at = self.start[p.obj];
            let d = (p.x - i64::from(at.x)).abs() + (i64::from(p.y) - i64::from(at.y)).abs();
            largest = largest.max(d);
            sum += i128::from(self.weight(p.obj)) * i128::from(d);
        }
        (i128::from(SCORE_ROWS) * i128::from(self.row_h) + i128::from(largest)) * sum
    }

    /// Both passes over the cells `todo`; the better result and whether it is that of the pass
    /// in decreasing order.
    fn best(&self, todo: &[usize], job: &Job) -> Result<(Vec<Placed>, bool), PlaceErr> {
        if todo.is_empty() || hooks::one_direction() {
            return self.right(todo, job).map(|p| (p, false));
        }
        let both = craft_kernel::try_map(&[false, true], |_, &left| {
            Ok(if left {
                self.left(todo)
            } else {
                self.right(todo, job)
            })
        })
        .map_err(|d| PlaceErr::Job(Box::new(d)))?;
        let mut both = both.into_iter();
        let (Some(right), Some(left)) = (both.next(), both.next()) else {
            unreachable!("one result per pass");
        };
        match (right, left) {
            (Err(PlaceErr::Job(d)), _) => Err(PlaceErr::Job(d)),
            (Ok(r), Ok(l)) => {
                if self.score(&l) * SCORE_MARGIN < self.score(&r) * (SCORE_MARGIN - 1) {
                    Ok((l, true))
                } else {
                    Ok((r, false))
                }
            }
            (Ok(r), Err(_)) => Ok((r, false)),
            (Err(e), _) => Err(e),
        }
    }
}

/// Legalises the cells of `m` from the global positions `start` (one lower-left corner per
/// object) and returns the positions and orientations of all objects and the movement.
///
/// Fixed objects, and with [`Scope::Illegal`] the cells that are legal and with [`Scope::Only`]
/// the cells without a flag, keep their place. A movable object taller than a row that the run
/// does not place (a block, or a cell of several rows outside the scope) is an obstacle and
/// keeps its place when it is legal (on a row boundary and a site of rows of its orientation
/// and rail, inside the rows, clear of fixed objects, blockages and other such objects); any
/// other is `PLC0602`. Every other movable cell is placed on a site of a row, in the
/// orientation of the row, by Abacus; a cell of several rows takes the same sites in each of
/// its rows (module comment). The pass runs in both orders of x and the better result is kept
/// (`Sweep`); each pass is serial and the choice is exact, so the result depends only on the
/// input. Work units are charged every [`LG_CHARGE_BATCH`] cells.
///
/// # Errors
/// `PLC0601` for a cell of one row that fits no segment (naming it and its width), `PLC0611`
/// for a cell of several rows that fits nowhere, `PLC0610` for one whose rows cannot be derived
/// from its supply rails, `PLC0602` for a tall object the run does not place that is not
/// legal, `KRN0003` when `job` is cancelled and `KRN0002` when its budget is spent.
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
pub fn legalize_weighted(
    m: &PlaceModel,
    start: &[Point],
    scope: Scope<'_>,
    weights: Option<&[i64]>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
    legalize_from(m, start, &m.objs.orient, scope, weights, job)
}

/// [`legalize_weighted`] from the orientations `orient0` (one per object) in place of those of
/// the model: the second step of a caller that has already turned cells to their rows (a first
/// call placed them, and the model still has their old orientations). A cell that stays is
/// judged and sized by `orient0`, and keeps it.
///
/// # Errors
/// As [`legalize`].
///
/// # Panics
/// As [`legalize_weighted`], and when `orient0` does not have one entry per object.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per step of Algorithm 1, kept in order; coordinates"
)]
pub fn legalize_from(
    m: &PlaceModel,
    start: &[Point],
    orient0: &[Orient],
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
    let mut orient = orient0.to_vec();
    // The cells the scope names; `None` for every cell.
    let placed_cells = match scope {
        Scope::All => None,
        // The cells that `check` does not report stay: each is inside a segment, on a site, in
        // the orientation of its row and clear of every other object.
        Scope::Illegal => Some(std::borrow::Cow::Owned(violating_objects(
            m, start, orient0,
        ))),
        // As `Illegal`, and the held objects stay whatever `check` says of them.
        Scope::IllegalHolding(held) => {
            let mut flagged = violating_objects(m, start, orient0);
            for (f, &h) in flagged.iter_mut().zip(held) {
                *f &= !h;
            }
            Some(std::borrow::Cow::Owned(flagged))
        }
        Scope::Window { changed, held, .. } => {
            assert!(
                changed.len() == objs.len() && held.len() == objs.len(),
                "one flag per object"
            );
            Some(std::borrow::Cow::Borrowed(changed))
        }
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
    // The cells of several rows that this run places: every one, or the named ones.
    let walls: Vec<usize> = (0..objs.len())
        .filter(|&i| tall_rows(m, i).is_some() && placed_cells.as_ref().is_none_or(|f| f[i]))
        .collect();
    no_row_fit(m, &walls)?;
    let is_wall = |i: usize| walls.binary_search(&i).is_ok();
    // Tall objects that stay cut the segments.
    let tall = multi_row_obstacles(m, start, orient0, &base, row_h, &is_wall)?;
    let layout = base.cut(row_h, &tall)?;
    if let Scope::Window {
        changed,
        held,
        window,
    } = scope
    {
        let flags = window::Flags { changed, held };
        if walls.is_empty() {
            return window::run(m, start, &layout, flags, window, pos, orient, job);
        }
        let step = WallStep {
            m,
            start,
            layout: &layout,
            walls: &walls,
        };
        return step.run(flags, window, pos, orient, job);
    }

    let singles: Vec<usize> = (0..objs.len())
        .filter(|&i| objs.movable[i] && !is_tall(m, i))
        .collect();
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
                    let (w, h) = objs.size(i, orient0[i]);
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
    todo.extend_from_slice(&walls);
    job.check()?;

    // Algorithm 1 in both orders of x, the better result kept.
    let sweep = Sweep {
        m,
        layout: &layout,
        start,
        weights,
        row_h,
    };
    let (placed, leftward) = match sweep.best(&todo, job) {
        Ok(p) => p,
        Err(PlaceErr::Job(d)) => return Err(*d),
        Err(PlaceErr::NoFit(i)) => return Err(no_segment(m, i)),
    };
    let taken: Vec<(usize, i64, i64)> = placed.iter().map(|p| (p.obj, p.w, p.rows)).collect();

    // Algorithm 2 lines 14 to 21: cell positions from cluster positions.
    let mut stats = LgStats {
        leftward,
        ..LgStats::default()
    };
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
        Scope::Only(_) | Scope::Over { .. } => {
            verify_placed(&layout, row_h, &taken, &pos, &fits(m))?;
        }
        Scope::All | Scope::Illegal | Scope::IllegalHolding(_) => verify(m, &pos, &orient)?,
        Scope::Window { .. } => unreachable!("the window scope returns above"),
    }
    Ok((pos, orient, stats))
}

/// The error for the cell `i`, which fits nowhere: `PLC0601` for a cell of one row, `PLC0611`
/// for a cell of several rows.
fn no_segment(m: &PlaceModel, i: usize) -> Diagnostic {
    let (w, _) = m.objs.size(i, Orient::N);
    match tall_rows(m, i) {
        Some(n) => Diagnostic::new(
            NO_STACKED_ROWS,
            format!(
                "cell `{}` of width {w} and {n} rows fits nowhere: no {n} stacked rows that its supply rails fit share enough sites that the cells placed before it can leave free",
                m.objs.name[i]
            ),
        ),
        None => Diagnostic::new(
            NO_SEGMENT,
            format!(
                "cell `{}` of width {w} fits in no row segment: every segment is narrower than the cell or has too few free sites left",
                m.objs.name[i]
            ),
        ),
    }
}

/// `PLC0610` when one of the cells of several rows `walls` (sorted by object) has rows that
/// cannot be derived; it names the first.
fn no_row_fit(m: &PlaceModel, walls: &[usize]) -> Result<(), Diagnostic> {
    let unknown = |i: &&usize| m.objs.fit[**i] == RowFit::Unknown;
    let Some(&i) = walls.iter().find(unknown) else {
        return Ok(());
    };
    let n = walls.iter().filter(unknown).count();
    let rows = tall_rows(m, i).unwrap_or(0);
    // The rail of the rows is asked for only by a cell of an even number of rows.
    let why = if rows % 2 == 0 && m.rows.rail.is_none() {
        "the core cells of one row of the row site do not give the rail of the rows (none has one rail on each edge, or they disagree)"
    } else {
        "its lower and upper edge do not have the rails of a cell of that many rows (power and ground on one edge, or the wrong pair of rails)"
    };
    Err(Diagnostic::new(
        NO_ROW_FIT,
        format!(
            "cell `{}` is {rows} rows tall and the rows it may start on cannot be derived from its supply rails: {why} ({n} such cells in all)",
            m.objs.name[i]
        ),
    ))
}

/// The window scope with cells of several rows among the changed cells (`walls`, sorted by
/// object). They are placed first, over the cells of one row that may move: only the tall
/// objects that stay, the fixed objects and the held cells are obstacles. Each then is a wall
/// for the window, and every cell of one row under it joins the changed cells, so the window
/// moves it away with the weight and the limit of a changed cell.
///
/// The placement of the walls is serial and sized by them (an edit); the search of the cells
/// under them is one parallel scan of the objects, as the window makes for its index.
struct WallStep<'a> {
    m: &'a PlaceModel,
    start: &'a [Point],
    /// The rows cut by the tall objects that stay.
    layout: &'a Layout,
    /// The changed cells of several rows, sorted by object.
    walls: &'a [usize],
}

impl WallStep<'_> {
    /// Places the walls, then runs the window on the rows they leave. `pos` and `orient` are
    /// the state `legalize` has built.
    fn run(
        self,
        flags: window::Flags,
        win: Window,
        mut pos: Vec<Point>,
        mut orient: Vec<Orient>,
        job: &Job,
    ) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
        let WallStep {
            m,
            start,
            layout,
            walls,
        } = self;
        let row_h = i64::from(m.rows.height);
        win.check()?;
        let objs = &m.objs;
        let box_of = |i: usize, at: Point, o: Orient| {
            let (w, h) = objs.size(i, o);
            blk(i64::from(at.x), i64::from(at.y), i64::from(w), i64::from(h))
        };
        // The held cells that are not named stay under any wall.
        let held: Vec<Blk> = window::scan(objs.len(), |i| {
            (flags.held[i] && !flags.changed[i] && objs.movable[i] && !is_tall(m, i))
                .then(|| box_of(i, start[i], orient[i]))
        });
        let free = layout.cut(row_h, &held)?;
        let mut todo = walls.to_vec();
        todo.sort_unstable_by_key(|&i| (start[i].x, i));
        let weight = |_: usize| i64::from(win.weight);
        let placed = match abacus_place(m, &free, &todo, start, &weight, row_h, Some(job), None) {
            Ok(p) => p,
            Err(PlaceErr::Job(d)) => return Err(*d),
            Err(PlaceErr::NoFit(i)) => return Err(no_segment(m, i)),
        };
        let taken: Vec<(usize, i64, i64)> = placed.iter().map(|p| (p.obj, p.w, p.rows)).collect();
        // The walls by x, and the widest: a cell of one row is under a wall when their boxes meet.
        let mut boxes: Vec<Blk> = Vec::with_capacity(placed.len());
        for p in &placed {
            pos[p.obj] = Point {
                x: i32::try_from(p.x).unwrap_or(start[p.obj].x),
                y: p.y,
            };
            orient[p.obj] = p.orient;
            boxes.push(blk(p.x, i64::from(p.y), p.w, p.rows * row_h));
        }
        verify_placed(&free, row_h, &taken, &pos, &fits(m))?;
        boxes.sort_unstable_by_key(|b| (b.x0, b.y0));
        let widest = boxes.iter().map(|b| b.x1 - b.x0).max().unwrap_or(0);
        let under: Vec<usize> = window::scan(objs.len(), |i| {
            if !objs.movable[i] || flags.changed[i] || flags.held[i] || is_tall(m, i) {
                return None;
            }
            let c = box_of(i, start[i], orient[i]);
            let first = boxes.partition_point(|b| b.x0 + widest <= c.x0);
            boxes[first..]
                .iter()
                .take_while(|b| b.x0 < c.x1)
                .any(|b| b.x1 > c.x0 && b.y0 < c.y1 && c.y0 < b.y1)
                .then_some(i)
        });
        let mut changed = flags.changed.to_vec();
        for &i in &under {
            changed[i] = true;
        }
        let walled = layout.cut(row_h, &boxes)?;
        let flags = window::Flags {
            changed: &changed,
            held: flags.held,
        };
        let (pos, orient, mut stats) =
            window::run(m, start, &walled, flags, win, pos, orient, job)?;
        // The walls join the statistics of the cells the window placed, in object order.
        #[allow(
            clippy::cast_precision_loss,
            reason = "counts and distances for reporting"
        )]
        {
            let mut total = stats.mean_disp * stats.cells as f64;
            for &i in walls {
                let dx = f64::from(pos[i].x) - f64::from(start[i].x);
                let dy = f64::from(pos[i].y) - f64::from(start[i].y);
                let d = (dx * dx + dy * dy).sqrt();
                total += d;
                stats.max_disp = stats.max_disp.max(d);
                stats.cells += 1;
                stats.moved += u64::from(d > 0.0);
            }
            stats.mean_disp = total / stats.cells as f64;
        }
        Ok((pos, orient, stats))
    }
}

/// Whether object `i` may start on a row of orientation `o`, by its supply rails.
fn fits(m: &PlaceModel) -> impl Fn(usize, Orient) -> bool {
    |i, o| m.objs.fit[i].allows(o)
}

/// Checks the cells that [`Scope::Only`] placed: each lies inside one free segment of `layout` (the
/// rows cut by every cell that stayed) on a site in every row it takes, its lowest row is one
/// that `fits` it, and no two of them overlap. `taken` holds the object, its width and its
/// number of rows. Sorted by (y, x, object).
///
/// # Errors
/// `PLC0604` naming the first cell that breaks it; it guards against an error in the engine.
fn verify_placed(
    layout: &Layout,
    row_h: i64,
    taken: &[(usize, i64, i64)],
    pos: &[Point],
    fits: &dyn Fn(usize, Orient) -> bool,
) -> Result<(), Diagnostic> {
    // One entry per row a cell takes.
    let mut v: Vec<(i64, i64, i64, usize)> = taken
        .iter()
        .flat_map(|&(i, w, rows)| {
            (0..rows).map(move |r| (i64::from(pos[i].y) + r * row_h, i64::from(pos[i].x), w, i))
        })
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
        if y == i64::from(pos[i].y) && !fits(i, s.orient) {
            return Err(bad(i, "starts on a row of the other supply rail"));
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
        let any = |_: usize, _: Orient| true;
        assert!(verify_placed(&l, 4, &[(0, 4, 1), (1, 4, 1)], &[at(0), at(4)], &any).is_ok());
        let e = verify_placed(&l, 4, &[(0, 4, 1), (1, 4, 1)], &[at(0), at(2)], &any).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0604");
        assert!(
            e.message.contains("placed object 1 overlaps"),
            "{}",
            e.message
        );
        let e = verify_placed(&l, 4, &[(0, 4, 1)], &[at(18)], &any).unwrap_err();
        assert!(
            e.message.contains("outside every free segment"),
            "{}",
            e.message
        );
        let coarse = Layout::new(vec![Segment {
            site_w: 2,
            ..l.segs[0]
        }]);
        let e = verify_placed(&coarse, 4, &[(0, 4, 1)], &[at(1)], &any).unwrap_err();
        assert!(e.message.contains("off the sites"), "{}", e.message);
        // A cell on a row its rails do not fit.
        let none = |_: usize, _: Orient| false;
        let e = verify_placed(&l, 4, &[(0, 4, 1)], &[at(0)], &none).unwrap_err();
        assert!(e.message.contains("other supply rail"), "{}", e.message);
    }
}
