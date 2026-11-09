//! The window scope of legalisation: Abacus on the cells that changed and the cells around them.
//!
//! The method is the one of local legalisation for cell sizing and buffering: the cells near a
//! changed cell are re-placed together with it inside a window around it, and the rest of the
//! design stays (W.-K. Chow, C.-W. Pui, E. F. Y. Young, "Legalization algorithm for multiple-row
//! height standard cell design", DAC 2016, section 3, a window of +-30 sites and +-5 rows). The
//! solver inside the window is Abacus [@abacus08, p. 47, "after changing a placed circuit"] with
//! a weight per cell [@abacus08, p. 49, Table 1]: a changed cell has a larger weight, so its
//! neighbours give way and it stays near the place its timing was computed for. See the design
//! page `legalisation`.
//!
//! - A changed cell and the window cells: a movable single-row cell whose span meets
//!   `[x - W, x + w + W)` of a changed cell in the row of that cell or in `R` rows above or
//!   below. The window cells and the changed cells are placed; every other cell is an obstacle.
//! - A changed cell whose move is over the limit, or whose window has no room for its cells,
//!   grows its window to twice the width once. If it is still over the limit it goes to the
//!   nearest free site (`Scope::Only`) and is counted.
//!
//! Parallel, and the same at any thread count. The changed cells are cut in x order into strips
//! (a function of the input only) that are at least twice the reach of a window wide, so the
//! regions of the strips `k` and `k + 2` are disjoint. The even strips run in parallel, then the
//! odd strips on what the even strips left. A task reads the frozen cell index and owns its
//! region, so no two tasks touch one site. A task builds its own segments from the rows of its
//! windows only, so its cost follows the window cells and not the design. The memory of a task
//! is bounded by the cells and segments of the windows of one strip, so the threads together
//! hold at most the number of threads times the largest strip. Two parts are linear in the
//! design and small next to the work around them: the cell index (a parallel sort, built once
//! per phase) and the arrays of one entry per object that `Scope::Only` also has.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_kernel::{Job, map_range, sort_by_key, try_map};

use crate::codes::{ILLEGAL_RESULT, NO_SEGMENT};
use crate::model::{PlaceModel, Segment};

use super::segments::{Layout, cut_one};
use super::{LgStats, PlaceErr, Placed, Scope, abacus_place, is_tall, legalize};

/// The size of a window and the limit of a move.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Window {
    /// Half the width of a window in x, in DBU: the cells within this distance of a changed cell's
    /// span join the window.
    pub width: i32,
    /// The number of rows above and below the changed cell's row that join the window.
    pub rows: u32,
    /// The weight of a changed cell (`e(i)` of [@abacus08, p. 49, Table 1]); a cell of the
    /// neighbourhood has 1.
    pub weight: u32,
    /// The largest move (|dx| + |dy|, in DBU) of a changed cell before its window grows.
    pub limit: i32,
}

/// The proposed half width of a window in microns (measured, see the design page).
pub const WIDTH_UM: u32 = 10;
/// The proposed number of rows above and below (measured, see the design page).
pub const ROWS: u32 = 1;
/// The proposed weight of a changed cell (measured, see the design page).
pub const WEIGHT: u32 = 4;
/// The fewest changed cells a strip holds before it may end, so a task is never tiny work.
pub const STRIP_CELLS: usize = 16;

impl Window {
    /// The proposed window for a library of `dbu_per_um` database units per micron: the width
    /// and rows of [`WIDTH_UM`] and [`ROWS`], [`WEIGHT`], and a limit equal to the width.
    #[must_use]
    pub fn proposed(dbu_per_um: u32) -> Window {
        let width = i32::try_from(WIDTH_UM.saturating_mul(dbu_per_um)).unwrap_or(i32::MAX);
        Window {
            width,
            rows: ROWS,
            weight: WEIGHT,
            limit: width,
        }
    }
}

/// One cell of the index: a single-row cell in a row, at its current place.
#[derive(Copy, Clone)]
struct Entry {
    lev: u32,
    x: i64,
    end: i64,
    id: u32,
}

/// The movable single-row cells by row position and x. A flat array sorted by `(row, x, id)`,
/// with the start of every row.
struct Index {
    ents: Vec<Entry>,
    off: Vec<usize>,
}

impl Index {
    /// The index of the cells at `cur`, without the cells flagged in `skip`.
    fn build(m: &PlaceModel, base: &Layout, cur: &[Point], skip: &[bool]) -> Index {
        let levels = &base.levels;
        let found: Vec<Option<Entry>> = map_range(m.objs.len(), |i| {
            if !m.objs.movable[i] || is_tall(m, i) || skip[i] {
                return None;
            }
            let y = i64::from(cur[i].y);
            let lev = levels.binary_search_by_key(&y, |l| l.y).ok()?;
            let x = i64::from(cur[i].x);
            Some(Entry {
                lev: u32::try_from(lev).ok()?,
                x,
                end: x + width(m, i),
                id: u32::try_from(i).ok()?,
            })
        });
        let mut ents: Vec<Entry> = found.into_iter().flatten().collect();
        sort_by_key(&mut ents, |e| (e.lev, e.x, e.id));
        let mut off = vec![0_usize; levels.len() + 1];
        for e in &ents {
            off[e.lev as usize + 1] += 1;
        }
        for k in 0..levels.len() {
            off[k + 1] += off[k];
        }
        Index { ents, off }
    }

    fn level(&self, lev: usize) -> &[Entry] {
        &self.ents[self.off[lev]..self.off[lev + 1]]
    }
}

/// The width of a cell in the north orientation (the same in the rows of the south).
fn width(m: &PlaceModel, i: usize) -> i64 {
    i64::from(m.objs.size(i, Orient::N).0)
}

/// The widest single-row cell.
fn widest(m: &PlaceModel) -> i64 {
    (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && !is_tall(m, i))
        .map(|i| width(m, i))
        .max()
        .unwrap_or(0)
}

/// The row position nearest to `y`; the lower wins a tie (the first row `Search` tries).
fn nearest_level(base: &Layout, y: i64) -> usize {
    let levels = &base.levels;
    let up = levels.partition_point(|l| l.y < y);
    match (up.checked_sub(1), levels.get(up)) {
        (Some(d), Some(u)) => {
            if y - levels[d].y <= u.y - y {
                d
            } else {
                up
            }
        }
        (Some(d), None) => d,
        _ => up,
    }
}

/// Merges `(level, lo, hi)` triples that touch or overlap on one level; the input is sorted.
fn merge(iv: &[(usize, i64, i64)]) -> Vec<(usize, i64, i64)> {
    let mut out: Vec<(usize, i64, i64)> = Vec::with_capacity(iv.len());
    for &(l, a, b) in iv {
        match out.last_mut() {
            Some(last) if last.0 == l && a <= last.2 => last.2 = last.2.max(b),
            _ => out.push((l, a, b)),
        }
    }
    out
}

/// What a pass reads and does not change.
struct Pass<'a> {
    m: &'a PlaceModel,
    base: &'a Layout,
    changed: &'a [bool],
    grown: &'a [bool],
    win: Window,
    row_h: i64,
    wmax: i64,
}

/// What a strip gives back.
struct Done {
    placed: Vec<Placed>,
    /// The changed cells of the strip that are over the limit, or all of them when the window
    /// had no room.
    bad: Vec<usize>,
}

impl Pass<'_> {
    fn radius(&self, i: usize) -> i64 {
        i64::from(self.win.width) * if self.grown[i] { 2 } else { 1 }
    }

    fn radius_max(&self) -> i64 {
        i64::from(self.win.width) * if self.grown.iter().any(|&g| g) { 2 } else { 1 }
    }

    /// Places the changed cells `own` (sorted by object) and the cells of their windows. `cur` is
    /// the placement at the start of the phase and `idx` the index of it without the cells that
    /// are not placed yet.
    #[allow(
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "coordinates; one step per stage of the window"
    )]
    fn strip(&self, own: &[usize], cur: &[Point], idx: &Index) -> Result<Done, Diagnostic> {
        let levels = &self.base.levels;
        // The windows of the changed cells: (row position, lo, hi).
        let mut iv: Vec<(usize, i64, i64)> = Vec::new();
        for &i in own {
            let (x, y) = (i64::from(cur[i].x), i64::from(cur[i].y));
            let r = nearest_level(self.base, y);
            let rad = self.radius(i);
            let w = width(self.m, i);
            let lo = r.saturating_sub(self.win.rows as usize);
            let hi = (r + self.win.rows as usize).min(levels.len().saturating_sub(1));
            for lev in lo..=hi {
                iv.push((lev, x - rad, x + w + rad));
            }
        }
        iv.sort_unstable();
        let narrow = merge(&iv);
        // A window cell may reach out of its window by its own width: the segments reach that
        // far, and so do the obstacles.
        let widened: Vec<(usize, i64, i64)> = narrow
            .iter()
            .map(|&(l, a, b)| (l, a - self.wmax, b + self.wmax))
            .collect();
        let wide = merge(&widened);

        let mut todo: Vec<usize> = own.to_vec();
        let mut segs: Vec<Segment> = Vec::new();
        let mut ni = 0;
        for &(lev, a, b) in &wide {
            let from = ni;
            while ni < narrow.len() && narrow[ni].0 == lev && narrow[ni].1 < b {
                ni += 1;
            }
            let mine = &narrow[from..ni];
            let ents = idx.level(lev);
            let first = ents.partition_point(|e| e.x < a - self.wmax);
            let mut blocks: Vec<(i64, i64)> = Vec::new();
            for e in &ents[first..] {
                if e.x >= b {
                    break;
                }
                if e.end <= a {
                    continue;
                }
                let k = mine.partition_point(|n| n.2 <= e.x);
                if mine.get(k).is_some_and(|n| n.1 < e.end) {
                    todo.push(e.id as usize);
                } else {
                    blocks.push((e.x, e.end));
                }
            }
            let l = levels[lev];
            let p = self.base.segs[l.lo..l.hi].partition_point(|s| i64::from(s.x_hi) <= a);
            for s in &self.base.segs[l.lo + p..l.hi] {
                if i64::from(s.x_lo) >= b {
                    break;
                }
                let pitch = i64::from(s.site_w);
                let x_lo = i64::from(s.x_lo);
                let lo = x_lo + (a.max(x_lo) - x_lo + pitch - 1).div_euclid(pitch) * pitch;
                let hi = x_lo + (b.min(i64::from(s.x_hi)) - x_lo).div_euclid(pitch) * pitch;
                if let (true, Ok(lo32), Ok(hi32)) = (hi > lo, i32::try_from(lo), i32::try_from(hi))
                {
                    segs.extend(cut_one(
                        &Segment {
                            x_lo: lo32,
                            x_hi: hi32,
                            ..*s
                        },
                        &blocks,
                    ));
                }
            }
        }
        let local = Layout::new(segs);
        // Algorithm 1 line 1: by x, then by object.
        todo.sort_unstable_by_key(|&i| (cur[i].x, i));
        let weight_of = |i: usize| {
            if self.changed[i] {
                i64::from(self.win.weight)
            } else {
                1
            }
        };
        let placed = match abacus_place(self.m, &local, &todo, cur, &weight_of, self.row_h, None) {
            Ok(p) => p,
            Err(PlaceErr::Job(d)) => return Err(d),
            Err(PlaceErr::NoFit(_)) => {
                return Ok(Done {
                    placed: Vec::new(),
                    bad: own.to_vec(),
                });
            }
        };
        verify_local(&local, &placed)?;
        let limit = i64::from(self.win.limit);
        let bad: Vec<usize> = placed
            .iter()
            .filter(|p| own.binary_search(&p.obj).is_ok())
            .filter(|p| {
                (p.x - i64::from(cur[p.obj].x)).abs()
                    + (i64::from(p.y) - i64::from(cur[p.obj].y)).abs()
                    > limit
            })
            .map(|p| p.obj)
            .collect();
        Ok(Done { placed, bad })
    }
}

/// Checks the cells a strip placed against the free segments of the strip: each lies in one, on
/// a site, and no two overlap.
///
/// # Errors
/// `PLC0604` naming the first cell that breaks it; it guards against an error in the engine.
fn verify_local(local: &Layout, placed: &[Placed]) -> Result<(), Diagnostic> {
    let mut v: Vec<(i64, i64, i64, usize)> = placed
        .iter()
        .map(|p| (i64::from(p.y), p.x, p.w, p.obj))
        .collect();
    v.sort_unstable();
    let bad = |i: usize, why: &str| {
        Diagnostic::new(
            ILLEGAL_RESULT,
            format!("the legalised placement is not legal: placed object {i} {why}"),
        )
    };
    for (k, &(y, x, w, i)) in v.iter().enumerate() {
        let Some(j) = local.containing(x, x + w, y) else {
            return Err(bad(i, "is outside every free segment of its window"));
        };
        let s = local.segs[j];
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

/// The changed cells cut into strips: a strip ends at the first cell that is at least `span`
/// from its first, once it holds [`STRIP_CELLS`] cells. The input is sorted by (x, object); the
/// strips are a function of it only, and each is at least `span` wide (but the last).
fn strips(cells: &[usize], cur: &[Point], span: i64) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut first_x = 0_i64;
    for &i in cells {
        let x = i64::from(cur[i].x);
        let open = out
            .last()
            .is_some_and(|s| s.len() < STRIP_CELLS || x < first_x + span);
        if open {
            if let Some(s) = out.last_mut() {
                s.push(i);
            }
        } else {
            first_x = x;
            out.push(vec![i]);
        }
    }
    out
}

/// One pass over the strips from the positions `pos`: the even strips, then the odd strips.
/// Returns the placed cells and the changed cells that are over the limit or had no room.
fn pass(
    p: &Pass,
    cells: &[usize],
    pos: &mut [Point],
    orient: &mut [Orient],
    job: &Job,
) -> Result<(Vec<usize>, Vec<usize>), Diagnostic> {
    let reach = p.radius_max() + 3 * p.wmax;
    let groups = strips(cells, pos, 2 * reach);
    let mut pending: Vec<bool> = p.changed.to_vec();
    let mut touched: Vec<usize> = Vec::new();
    let mut bad: Vec<usize> = Vec::new();
    for phase in 0..2 {
        let mut mine: Vec<Vec<usize>> = groups
            .iter()
            .enumerate()
            .filter(|(k, _)| k % 2 == phase)
            .map(|(_, g)| g.clone())
            .collect();
        if mine.is_empty() {
            continue;
        }
        for g in &mut mine {
            g.sort_unstable();
        }
        job.check()?;
        let idx = Index::build(p.m, p.base, pos, &pending);
        let cur: &[Point] = pos;
        let done = try_map(&mine, |_, own| p.strip(own, cur, &idx))?;
        let units: u64 = done.iter().map(|d| d.placed.len() as u64).sum();
        job.charge(units)?;
        for (d, own) in done.into_iter().zip(&mine) {
            for q in d.placed {
                pos[q.obj] = Point {
                    x: i32::try_from(q.x).unwrap_or(pos[q.obj].x),
                    y: q.y,
                };
                orient[q.obj] = q.orient;
                touched.push(q.obj);
            }
            bad.extend(d.bad);
            for &i in own {
                pending[i] = false;
            }
        }
    }
    touched.sort_unstable();
    touched.dedup();
    bad.sort_unstable();
    Ok((touched, bad))
}

/// The window scope. See the module comment.
///
/// # Errors
/// `PLC0601` for a changed cell that fits no segment even on the nearest-site fallback,
/// `PLC0604` for an engine error, and the job errors.
#[allow(clippy::too_many_arguments, reason = "the state `legalize` has built")]
pub(super) fn run(
    m: &PlaceModel,
    start: &[Point],
    base: &Layout,
    changed: &[bool],
    win: Window,
    pos0: Vec<Point>,
    orient0: Vec<Orient>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
    let n = m.objs.len();
    let flagged: Vec<bool> = (0..n)
        .map(|i| changed[i] && m.objs.movable[i] && !is_tall(m, i))
        .collect();
    let mut cells: Vec<usize> = (0..n).filter(|&i| flagged[i]).collect();
    if cells.is_empty() {
        return Ok((pos0, orient0, LgStats::default()));
    }
    cells.sort_unstable_by_key(|&i| (pos0[i].x, i));
    let wmax = widest(m);
    let row_h = i64::from(m.rows.height);
    let mut stats = LgStats::default();

    let mut grown = vec![false; n];
    for round in 0..2 {
        let mut pos = pos0.clone();
        let mut orient = orient0.clone();
        let p = Pass {
            m,
            base,
            changed: &flagged,
            grown: &grown,
            win,
            row_h,
            wmax,
        };
        let (mut touched, bad) = pass(&p, &cells, &mut pos, &mut orient, job)?;
        if bad.is_empty() {
            return Ok(finish(start, pos, orient, &touched, stats));
        }
        if round == 0 {
            stats.grown = bad.len() as u64;
            for &i in &bad {
                grown[i] = true;
            }
            continue;
        }
        // Still over the limit: the nearest free site, with the other cells where the pass left
        // them.
        stats.fallbacks = bad.len() as u64;
        let mut from = pos;
        let mut only = vec![false; n];
        for &i in &bad {
            from[i] = pos0[i];
            only[i] = true;
        }
        let (fpos, forient, _) = legalize(m, &from, Scope::Only(&only), job)?;
        touched.extend(bad.iter().copied());
        touched.sort_unstable();
        touched.dedup();
        return Ok(finish(start, fpos, forient, &touched, stats));
    }
    Err(Diagnostic::new(
        NO_SEGMENT,
        "the window scope ended without a placement".to_owned(),
    ))
}

/// The statistics of the placed cells `touched` (object order).
fn finish(
    start: &[Point],
    pos: Vec<Point>,
    orient: Vec<Orient>,
    touched: &[usize],
    mut stats: LgStats,
) -> (Vec<Point>, Vec<Orient>, LgStats) {
    let mut total = 0.0_f64;
    for &i in touched {
        let dx = f64::from(pos[i].x) - f64::from(start[i].x);
        let dy = f64::from(pos[i].y) - f64::from(start[i].y);
        let d = (dx * dx + dy * dy).sqrt();
        total += d;
        stats.max_disp = stats.max_disp.max(d);
    }
    stats.cells = touched.len() as u64;
    if stats.cells > 0 {
        #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
        let c = stats.cells as f64;
        stats.mean_disp = total / c;
    }
    (pos, orient, stats)
}
