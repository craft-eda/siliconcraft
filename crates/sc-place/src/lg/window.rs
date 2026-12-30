//! The window scope of legalisation: Abacus on the cells that changed and the cells around them.
//!
//! The method is the one of local legalisation for cell sizing and buffering: the cells near a
//! changed cell are re-placed together with it inside a window around it, and the rest of the
//! design stays (W.-K. Chow, C.-W. Pui, E. F. Y. Young, "Legalization algorithm for multiple-row
//! height standard cell design", DAC 2016, section 3, a window of +-30 sites and +-5 rows). The
//! solver inside the window is Abacus (Abacus, p. 47, "after changing a placed circuit") with
//! a weight per cell (Abacus, p. 49, Table 1): a changed cell has a larger weight, so its
//! neighbours give way and it stays near the place its timing was computed for. See the design
//! page `legalisation`.
//!
//! - A changed cell and the window cells: a movable single-row cell whose span meets
//!   `[x - W, x + w + W)` of a changed cell in the row of that cell or in `R` rows above or
//!   below. The window cells and the changed cells are placed; every other cell is an obstacle:
//!   the cells of `held`, a cell that is not on a row (at its real place), and the cells outside
//!   the windows.
//! - A window cell never leaves the extent of the windows: one placed farther than twice the
//!   widened radius plus two reaches of rows from its place is a window cell that fits nowhere, so
//!   the nearest changed cell gives up its place and the tile runs again.
//! - A changed cell whose move is over the limit, or that fits no segment of its window, grows
//!   its window to twice the width once. If it is still over the limit it goes to the nearest
//!   free site (`Scope::Only`) and is counted.
//!
//! Parallel, and the same at any thread count. A changed cell touches the rows `[r - R, r + R]`
//! and the x range of its window plus three widest cells. The changed cells are cut into tiles
//! of a 2-D grid (a function of the input only) that are at least twice that reach in x and in
//! rows, and coloured by the parity of the tile column and row: two tiles of one colour never
//! touch one site. The four colours run in turn, the tiles of a colour in parallel, each on the
//! result of the colours before it. The tile size doubles until a tile holds [`TILE_CELLS`]
//! changed cells on average, so a task is sized by its cost (the window cells follow the changed
//! cells) and a pass has many small tasks for work stealing.
//!
//! A task owns its region. It reads the shared cell index, builds its own segments from the
//! rows of its windows only, and places its changed cells and window cells. A cell that fits no
//! segment is left out and only a changed cell is marked bad; if a window cell fits no segment,
//! the nearest changed cell is left out and the tile runs again, so the cost of the repeats is
//! bounded by the number of failures (zero for a legal design with room).
//!
//! Cost. The index holds the movable single-row cells inside the windows of the changed cells
//! (a cell outside every window is never read), built once per pass (at most two) by one
//! parallel scan of the objects that keeps only the cells in a window, and a sort of those; the
//! scan reads each object once and allocates nothing for the others. The index is updated
//! between colours, per row in parallel, from the cells a colour placed. Every array of a pass is
//! sized by the changed cells or the window cells. Memory: the threads together hold at most
//! their number times the largest tile (its window cells, its segments and its placement), plus
//! the index and the placement of the pass, which are sized by the window cells. Serial parts,
//! all linear in the changed cells or the window rows and small next to the Abacus work around
//! them: the merge of the window intervals, the grouping of the tiles and the apply loop.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_kernel::{Job, map_range, sort_by_key, try_map};

use crate::codes::{ILLEGAL_RESULT, NO_SEGMENT, WINDOW_PARAMS};
use crate::model::{PlaceModel, Segment};

use super::segments::{Layout, cut_one};
use super::{LgStats, PlaceErr, Placed, Scope, abacus_place, is_tall, legalize};

/// The size of a window and the limit of a move.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Window {
    /// Half the width of a window in x, in DBU: the cells within this distance of a changed cell's
    /// span join the window.
    pub width: i32,
    /// The number of rows above and below the changed cell's row that join the window, at most
    /// [`MAX_ROWS`].
    pub rows: u32,
    /// The weight of a changed cell (`e(i)` of (Abacus, p. 49, Table 1)); a cell of the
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
/// The most rows above and below a changed cell that a window may take.
pub const MAX_ROWS: u32 = 64;
/// The tile size doubles until a tile holds this many changed cells on average, so a task is
/// never tiny work.
pub const TILE_CELLS: usize = 16;
/// The objects one task of the scans takes.
const SCAN_CHUNK: usize = 4096;

impl Window {
    /// The proposed window for a library of `dbu_per_um` database units per micron: the width
    /// and rows of `WIDTH_UM` and `ROWS`, `WEIGHT`, and a limit equal to the width.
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

    /// Checks the sizes.
    ///
    /// # Errors
    /// `PLC0607` for a negative width or limit, a weight of 0 or more than [`MAX_ROWS`] rows.
    pub fn check(&self) -> Result<(), Diagnostic> {
        let bad = |what: String| Err(Diagnostic::new(WINDOW_PARAMS, what));
        if self.width < 0 || self.limit < 0 {
            return bad(format!(
                "the window width {} and limit {} must not be negative",
                self.width, self.limit
            ));
        }
        if self.weight == 0 {
            return bad("the weight of a changed cell must be 1 or more".to_owned());
        }
        if self.rows > MAX_ROWS {
            return bad(format!(
                "the window takes {} rows above and below, at most {MAX_ROWS} are allowed",
                self.rows
            ));
        }
        Ok(())
    }
}

/// The per-object flags of the scope.
#[derive(Copy, Clone)]
pub(super) struct Flags<'a> {
    pub changed: &'a [bool],
    pub held: &'a [bool],
}

/// A window interval `(row position, lo, hi)`.
type Iv = (usize, i64, i64);

/// One cell of the index: a single-row cell in a row, at its current place.
#[derive(Copy, Clone)]
struct Entry {
    x: i64,
    end: i64,
    id: u32,
    /// A cell that stays whatever the window (a held cell).
    hold: bool,
}

/// A cell that is not on a row position, at its real place. It is a block.
#[derive(Copy, Clone)]
struct Off {
    x0: i64,
    x1: i64,
    y0: i64,
    y1: i64,
}

/// The cells of one row position by x.
struct IdxLevel {
    lev: usize,
    ents: Vec<Entry>,
}

/// The movable single-row cells inside the windows by row position and x, and the cells off the
/// rows. Sized by the cells inside the windows.
struct Index {
    levs: Vec<IdxLevel>,
    /// Sorted by `x0`.
    off: Vec<Off>,
    off_w: i64,
}

/// The changes of one row position: (row position, removals, additions).
type Job3<'a> = (usize, &'a [(usize, u32)], &'a [(usize, Entry)]);

/// The kept items of one object of the scan.
enum Item {
    On(usize, Entry),
    Off(Off),
}

/// `f(i)` for the `i` in `0..n` that give a value, in order, by chunks in parallel.
fn scan<R: Send>(n: usize, f: impl Fn(usize) -> Option<R> + Sync) -> Vec<R> {
    let parts: Vec<Vec<R>> = map_range(n.div_ceil(SCAN_CHUNK), |c| {
        (c * SCAN_CHUNK..((c + 1) * SCAN_CHUNK).min(n))
            .filter_map(&f)
            .collect()
    });
    parts.into_iter().flatten().collect()
}

impl Index {
    /// The index of the cells that meet `cover` (merged intervals, sorted), without the changed
    /// cells.
    fn build(
        m: &PlaceModel,
        base: &Layout,
        flags: Flags,
        cover: &[Iv],
        pos: &[Point],
        wmax: i64,
    ) -> Index {
        let levels = &base.levels;
        let row_h = i64::from(m.rows.height);
        let hit = |lev: usize, x: i64, end: i64| {
            let k = cover.partition_point(|c| (c.0, c.2) <= (lev, x));
            cover.get(k).is_some_and(|c| c.0 == lev && c.1 < end)
        };
        // The box of the windows: a cell outside it needs no row search. A cell of a row is at
        // most a row high and `wmax` wide.
        let (mut bx0, mut bx1) = (i64::MAX, i64::MIN);
        for c in cover {
            bx0 = bx0.min(c.1);
            bx1 = bx1.max(c.2);
        }
        let by0 = cover.first().map_or(0, |c| levels[c.0].y);
        let by1 = cover.last().map_or(0, |c| levels[c.0].y + row_h);
        let items: Vec<Item> = scan(m.objs.len(), |i| {
            let (x, y) = (i64::from(pos[i].x), i64::from(pos[i].y));
            if x >= bx1 || x + wmax <= bx0 || y >= by1 || y + row_h <= by0 {
                return None;
            }
            if !m.objs.movable[i] || flags.changed[i] || is_tall(m, i) {
                return None;
            }
            let end = x + width(m, i);
            if let Ok(lev) = levels.binary_search_by_key(&y, |l| l.y) {
                return hit(lev, x, end).then_some(Item::On(
                    lev,
                    Entry {
                        x,
                        end,
                        id: u32::try_from(i).ok()?,
                        hold: flags.held[i],
                    },
                ));
            }
            let h = i64::from(m.objs.size(i, m.objs.orient[i]).1);
            let first = levels.partition_point(|l| l.y + row_h <= y);
            let last = levels.partition_point(|l| l.y < y + h);
            (first..last)
                .any(|lev| hit(lev, x, end))
                .then_some(Item::Off(Off {
                    x0: x,
                    x1: end,
                    y0: y,
                    y1: y + h,
                }))
        });
        let mut on: Vec<(usize, Entry)> = Vec::new();
        let mut off: Vec<Off> = Vec::new();
        for it in items {
            match it {
                Item::On(l, e) => on.push((l, e)),
                Item::Off(o) => off.push(o),
            }
        }
        sort_by_key(&mut on, |&(l, e)| (l, e.x, e.id));
        sort_by_key(&mut off, |o| (o.x0, o.y0, o.x1));
        // One row per row position of the cover, so a cell placed in a window finds its row.
        let mut levs: Vec<IdxLevel> = Vec::new();
        for c in cover {
            if levs.last().is_none_or(|l| l.lev != c.0) {
                levs.push(IdxLevel {
                    lev: c.0,
                    ents: Vec::new(),
                });
            }
        }
        let mut k = 0;
        for (l, e) in on {
            while levs[k].lev != l {
                k += 1;
            }
            levs[k].ents.push(e);
        }
        let off_w = off.iter().map(|o| o.x1 - o.x0).max().unwrap_or(0);
        Index { levs, off, off_w }
    }

    /// The cells of row position `lev` by x.
    fn level(&self, lev: usize) -> &[Entry] {
        self.levs
            .binary_search_by_key(&lev, |l| l.lev)
            .map_or(&[], |k| &self.levs[k].ents)
    }

    /// Takes the cells `removes` (row position, object) out and puts `adds` (row position,
    /// entry) in. Per row position in parallel; each row is rebuilt by one merge.
    fn update(&mut self, mut removes: Vec<(usize, u32)>, mut adds: Vec<(usize, Entry)>) {
        sort_by_key(&mut removes, |&r| r);
        sort_by_key(&mut adds, |&(l, e)| (l, e.x, e.id));
        let mut jobs: Vec<Job3> = Vec::new();
        let (mut r, mut a) = (0, 0);
        while r < removes.len() || a < adds.len() {
            let lev = match (removes.get(r), adds.get(a)) {
                (Some(x), Some(y)) => x.0.min(y.0),
                (Some(x), None) => x.0,
                (None, Some(y)) => y.0,
                (None, None) => break,
            };
            let r2 = r + removes[r..].partition_point(|x| x.0 == lev);
            let a2 = a + adds[a..].partition_point(|x| x.0 == lev);
            jobs.push((lev, &removes[r..r2], &adds[a..a2]));
            r = r2;
            a = a2;
        }
        let levs = &self.levs;
        let rebuilt: Vec<(usize, Vec<Entry>)> = map_range(jobs.len(), |j| {
            let (lev, rem, add) = jobs[j];
            let old: &[Entry] = levs
                .binary_search_by_key(&lev, |l| l.lev)
                .map_or(&[], |k| &levs[k].ents);
            let mut out: Vec<Entry> = Vec::with_capacity(old.len() + add.len());
            let mut it = add.iter().map(|x| x.1).peekable();
            for e in old {
                if rem.binary_search_by_key(&e.id, |x| x.1).is_ok() {
                    continue;
                }
                while let Some(n) = it.next_if(|n| (n.x, n.id) < (e.x, e.id)) {
                    out.push(n);
                }
                out.push(*e);
            }
            out.extend(it);
            (lev, out)
        });
        for (lev, ents) in rebuilt {
            if let Ok(k) = self.levs.binary_search_by_key(&lev, |l| l.lev) {
                self.levs[k].ents = ents;
            }
        }
    }
}

/// The width of a cell in the north orientation (the same in the rows of the south).
fn width(m: &PlaceModel, i: usize) -> i64 {
    i64::from(m.objs.size(i, Orient::N).0)
}

/// The widest single-row cell.
fn widest(m: &PlaceModel) -> i64 {
    let w = map_range(m.objs.len().div_ceil(SCAN_CHUNK), |c| {
        (c * SCAN_CHUNK..((c + 1) * SCAN_CHUNK).min(m.objs.len()))
            .filter(|&i| m.objs.movable[i] && !is_tall(m, i))
            .map(|i| width(m, i))
            .max()
            .unwrap_or(0)
    });
    w.into_iter().max().unwrap_or(0)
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
fn merge(iv: &[Iv]) -> Vec<Iv> {
    let mut out: Vec<Iv> = Vec::with_capacity(iv.len());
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
    flags: Flags<'a>,
    /// The changed cells, sorted by object.
    cells: &'a [usize],
    /// The changed cells with a grown window, sorted by object.
    grown: &'a [usize],
    win: Window,
    row_h: i64,
    wmax: i64,
}

/// What a tile gives back.
struct Done {
    placed: Vec<Placed>,
    /// The index changes: window cells that left (row position, object) and the cells that
    /// arrived (row position, entry).
    removes: Vec<(usize, u32)>,
    adds: Vec<(usize, Entry)>,
    /// The changed cells of the tile that are over the limit, or that fit no segment.
    bad: Vec<usize>,
}

/// A tile: its changed cells, sorted by object.
struct Tile {
    own: Vec<usize>,
}

impl Pass<'_> {
    fn is_changed(&self, i: usize) -> bool {
        self.cells.binary_search(&i).is_ok()
    }

    fn radius(&self, i: usize) -> i64 {
        i64::from(self.win.width)
            * if self.grown.binary_search(&i).is_ok() {
                2
            } else {
                1
            }
    }

    fn radius_max(&self) -> i64 {
        i64::from(self.win.width) * if self.grown.is_empty() { 1 } else { 2 }
    }

    /// The most a cell of a window may move (|dx| + |dy|, in DBU): the extent of the windows it
    /// can be in, the widened width of the largest window in x and two reaches of rows in y.
    fn neighbour_reach(&self) -> i64 {
        2 * (self.radius_max() + self.wmax) + 2 * i64::from(self.win.rows) * self.row_h
    }

    fn rows_reach(&self) -> usize {
        self.win.rows as usize
    }

    /// The row positions a changed cell at row position `r` touches.
    fn rows_of(&self, r: usize) -> std::ops::RangeInclusive<usize> {
        let last = self.base.levels.len().saturating_sub(1);
        r.saturating_sub(self.rows_reach())..=(r + self.rows_reach()).min(last)
    }

    /// The window intervals of the changed cell `i` at `cur`, widened by the widest cell on each
    /// side, one per row position it touches.
    fn wide_of(&self, i: usize, r: usize, cur: &[Point]) -> impl Iterator<Item = Iv> {
        let x = i64::from(cur[i].x);
        let rad = self.radius(i) + self.wmax;
        let w = width(self.m, i);
        self.rows_of(r).map(move |lev| (lev, x - rad, x + w + rad))
    }

    /// Places the changed cells `own` (sorted by object) and the cells of their windows. `cur` is
    /// the placement at the start of the colour and `idx` the index of it.
    #[allow(
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "coordinates; one step per stage of the window"
    )]
    fn tile(&self, own: &[usize], cur: &[Point], idx: &Index) -> Result<Done, Diagnostic> {
        let levels = &self.base.levels;
        // The windows of the changed cells: (row position, lo, hi).
        let mut iv: Vec<Iv> = Vec::new();
        for &i in own {
            let r = nearest_level(self.base, i64::from(cur[i].y));
            let rad = self.radius(i);
            let (x, w) = (i64::from(cur[i].x), width(self.m, i));
            for lev in self.rows_of(r) {
                iv.push((lev, x - rad, x + w + rad));
            }
        }
        iv.sort_unstable();
        let narrow = merge(&iv);
        // A window cell may reach out of its window by its own width: the segments reach that
        // far, and so do the obstacles.
        let widened: Vec<Iv> = narrow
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
                if !e.hold && mine.get(k).is_some_and(|n| n.1 < e.end) {
                    todo.push(e.id as usize);
                } else {
                    blocks.push((e.x, e.end));
                }
            }
            let l = levels[lev];
            // The cells off the rows that cover this row position.
            let o0 = idx.off.partition_point(|o| o.x0 < a - idx.off_w);
            for o in &idx.off[o0..] {
                if o.x0 >= b {
                    break;
                }
                if o.x1 > a && o.y0 < l.y + self.row_h && o.y1 > l.y {
                    blocks.push((o.x0, o.x1));
                }
            }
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
        let weight_of = |i: usize| {
            if self.flags.changed[i] {
                i64::from(self.win.weight)
            } else {
                1
            }
        };
        let mut bad: Vec<usize> = Vec::new();
        let placed = loop {
            // Algorithm 1 line 1: by x, then by object.
            todo.sort_unstable_by_key(|&i| (cur[i].x, i));
            let mut failed: Vec<usize> = Vec::new();
            let placed = match abacus_place(
                self.m,
                &local,
                &todo,
                cur,
                &weight_of,
                self.row_h,
                None,
                Some(&mut failed),
            ) {
                Ok(p) => p,
                Err(PlaceErr::Job(d)) => return Err(*d),
                Err(PlaceErr::NoFit(_)) => unreachable!("failures are collected"),
            };
            let (own_failed, mut win_failed): (Vec<usize>, Vec<usize>) =
                failed.iter().partition(|&&i| own.binary_search(&i).is_ok());
            let mut gave_up = !own_failed.is_empty();
            bad.extend(own_failed);
            if win_failed.is_empty() {
                // A window cell never leaves its window: a cell placed farther than the
                // extent of the windows is in the room of another window of the tile. The
                // first such cell (object order) is a failure, and the changed cell nearest
                // to it gives up, as for a cell that fits nowhere.
                let far = placed.iter().filter(|p| !self.is_changed(p.obj)).find(|p| {
                    (p.x - i64::from(cur[p.obj].x)).abs()
                        + (i64::from(p.y) - i64::from(cur[p.obj].y)).abs()
                        > self.neighbour_reach()
                });
                match far {
                    Some(p) => win_failed.push(p.obj),
                    None => break placed,
                }
            }
            // A window cell that fits nowhere: the changed cell nearest to it gives up its
            // place in this pass, and the tile runs again with more room. It also runs again
            // when more window cells failed than there are changed cells left: only a run with
            // no changed cell to take out shows that the window cells were not legal.
            for w in win_failed {
                let near = own
                    .iter()
                    .copied()
                    .filter(|i| !bad.contains(i))
                    .min_by_key(|&i| {
                        (
                            (i64::from(cur[i].x) - i64::from(cur[w].x)).abs()
                                + (i64::from(cur[i].y) - i64::from(cur[w].y)).abs(),
                            i,
                        )
                    });
                let Some(c) = near else {
                    if gave_up {
                        break;
                    }
                    return Err(Diagnostic::new(
                        NO_SEGMENT,
                        format!(
                            "cell `{}` of width {} fits in no row segment of its window: the cells that are not named must be legal",
                            self.m.objs.name[w],
                            width(self.m, w)
                        ),
                    ));
                };
                bad.push(c);
                gave_up = true;
            }
            todo.retain(|i| !bad.contains(i));
        };
        verify_local(&local, &placed)?;
        let limit = i64::from(self.win.limit);
        bad.extend(
            placed
                .iter()
                .filter(|p| own.binary_search(&p.obj).is_ok())
                .filter(|p| {
                    (p.x - i64::from(cur[p.obj].x)).abs()
                        + (i64::from(p.y) - i64::from(cur[p.obj].y)).abs()
                        > limit
                })
                .map(|p| p.obj),
        );
        bad.sort_unstable();
        bad.dedup();
        let row_of = |y: i64| levels.binary_search_by_key(&y, |l| l.y).ok();
        let mut removes: Vec<(usize, u32)> = Vec::new();
        let mut adds: Vec<(usize, Entry)> = Vec::new();
        for q in &placed {
            let id = u32::try_from(q.obj).unwrap_or(u32::MAX);
            if !self.is_changed(q.obj)
                && let Some(lev) = row_of(i64::from(cur[q.obj].y))
            {
                removes.push((lev, id));
            }
            if let Some(lev) = row_of(i64::from(q.y)) {
                adds.push((
                    lev,
                    Entry {
                        x: q.x,
                        end: q.x + q.w,
                        id,
                        hold: false,
                    },
                ));
            }
        }
        Ok(Done {
            placed,
            removes,
            adds,
            bad,
        })
    }

    /// The tiles of the changed cells at `pos`, in four colours, and the tiles per colour. The
    /// tile size is a function of the cells only. See the module comment.
    fn tiles(&self, pos: &[Point]) -> [Vec<Tile>; 4] {
        let reach = self.radius_max() + 3 * self.wmax;
        let tx0 = (2 * reach).max(1);
        let ty0 = i64::try_from((2 * self.rows_reach()).max(1))
            .unwrap_or(i64::MAX)
            .max((tx0 + self.row_h - 1) / self.row_h.max(1));
        let levs: Vec<usize> = map_range(self.cells.len(), |k| {
            nearest_level(self.base, i64::from(pos[self.cells[k]].y))
        });
        let key = |k: usize, s: i64| {
            (
                i64::try_from(levs[k])
                    .unwrap_or(i64::MAX)
                    .div_euclid(ty0 * s),
                i64::from(pos[self.cells[k]].x).div_euclid(tx0 * s),
            )
        };
        // The size doubles until a tile holds `TILE_CELLS` changed cells on average.
        let mut s = 1_i64;
        loop {
            let mut ks: Vec<(i64, i64)> = map_range(self.cells.len(), |k| key(k, s));
            sort_by_key(&mut ks, |&k| k);
            ks.dedup();
            if self.cells.len() >= TILE_CELLS * ks.len() || ks.len() <= 1 || s >= 1 << 30 {
                break;
            }
            s *= 2;
        }
        let mut order: Vec<(usize, i64, i64, usize)> = map_range(self.cells.len(), |k| {
            let (ty, tx) = key(k, s);
            let colour =
                usize::from(tx.rem_euclid(2) == 1) + 2 * usize::from(ty.rem_euclid(2) == 1);
            (colour, ty, tx, self.cells[k])
        });
        sort_by_key(&mut order, |&o| o);
        let mut out: [Vec<Tile>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        let mut last: Option<(usize, i64, i64)> = None;
        for (c, ty, tx, i) in order {
            if last == Some((c, ty, tx)) {
                if let Some(t) = out[c].last_mut() {
                    t.own.push(i);
                }
            } else {
                last = Some((c, ty, tx));
                out[c].push(Tile { own: vec![i] });
            }
        }
        out
    }
}

/// Checks the cells a tile placed against the free segments of the tile: each lies in one, on a
/// site, and no two overlap.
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

/// One pass over the tiles from the positions `pos`, by colour. Returns the placed cells, the
/// changed cells that are over the limit or had no room, and the number of tiles.
fn pass(
    p: &Pass,
    pos: &mut [Point],
    orient: &mut [Orient],
    job: &Job,
) -> Result<(Vec<usize>, Vec<usize>, u64), Diagnostic> {
    // The windows of all changed cells, merged: what the index covers.
    // Per chunk of cells: sorted and merged on its own, then the chunks together.
    let parts: Vec<Vec<Iv>> = map_range(p.cells.len().div_ceil(SCAN_CHUNK), |c| {
        let mut v: Vec<Iv> = Vec::new();
        for &i in &p.cells[c * SCAN_CHUNK..((c + 1) * SCAN_CHUNK).min(p.cells.len())] {
            let r = nearest_level(p.base, i64::from(pos[i].y));
            v.extend(p.wide_of(i, r, pos));
        }
        v.sort_unstable();
        merge(&v)
    });
    let mut cover: Vec<Iv> = parts.into_iter().flatten().collect();
    sort_by_key(&mut cover, |&c| c);
    let cover = merge(&cover);
    let mut idx = Index::build(p.m, p.base, p.flags, &cover, pos, p.wmax);
    drop(cover);
    let colours = p.tiles(pos);
    let mut tiles = 0_u64;
    let mut touched: Vec<usize> = Vec::new();
    let mut bad: Vec<usize> = Vec::new();
    for tiles_of in &colours {
        if tiles_of.is_empty() {
            continue;
        }
        tiles += tiles_of.len() as u64;
        job.check()?;
        let cur: &[Point] = pos;
        let done = try_map(tiles_of, |_, t| p.tile(&t.own, cur, &idx))?;
        let units: u64 = done.iter().map(|d| d.placed.len() as u64).sum();
        job.charge(units)?;
        let mut removes: Vec<(usize, u32)> = Vec::new();
        let mut adds: Vec<(usize, Entry)> = Vec::new();
        for mut d in done {
            for q in &d.placed {
                let old = pos[q.obj];
                pos[q.obj] = Point {
                    x: i32::try_from(q.x).unwrap_or(old.x),
                    y: q.y,
                };
                orient[q.obj] = q.orient;
                touched.push(q.obj);
            }
            removes.append(&mut d.removes);
            adds.append(&mut d.adds);
            bad.extend(d.bad);
        }
        idx.update(removes, adds);
    }
    sort_by_key(&mut touched, |&i| i);
    touched.dedup();
    bad.sort_unstable();
    Ok((touched, bad, tiles))
}

/// The window scope. See the module comment.
///
/// # Errors
/// `PLC0607` for sizes of the window out of range, `PLC0601` for a changed cell that fits no
/// segment even on the nearest-site fallback, `PLC0604` for an engine error, and the job
/// errors.
#[allow(clippy::too_many_arguments, reason = "the state `legalize` has built")]
pub(super) fn run(
    m: &PlaceModel,
    start: &[Point],
    base: &Layout,
    flags: Flags,
    win: Window,
    pos0: Vec<Point>,
    orient0: Vec<Orient>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, LgStats), Diagnostic> {
    win.check()?;
    let cells: Vec<usize> = scan(m.objs.len(), |i| {
        (flags.changed[i] && m.objs.movable[i] && !is_tall(m, i)).then_some(i)
    });
    if cells.is_empty() {
        return Ok((pos0, orient0, LgStats::default()));
    }
    let wmax = widest(m);
    let row_h = i64::from(m.rows.height);
    let mut stats = LgStats::default();
    let (mut pos, mut orient) = (pos0, orient0);

    let mut grown: Vec<usize> = Vec::new();
    for round in 0..2 {
        let p = Pass {
            m,
            base,
            flags,
            cells: &cells,
            grown: &grown,
            win,
            row_h,
            wmax,
        };
        let (mut touched, bad, tiles) = pass(&p, &mut pos, &mut orient, job)?;
        stats.tiles = tiles;
        if bad.is_empty() {
            let r = finish(start, pos, orient, &touched, stats);
            return Ok(r);
        }
        if round == 0 {
            stats.grown = bad.len() as u64;
            // The pass runs again from the start places, for the touched cells only.
            for &i in &touched {
                pos[i] = start[i];
                orient[i] = m.objs.orient[i];
            }
            grown = bad;
            continue;
        }
        // Still over the limit: the nearest free site, with the other cells where the pass left
        // them.
        stats.fallbacks = bad.len() as u64;
        let mut only = vec![false; m.objs.len()];
        for &i in &bad {
            pos[i] = start[i];
            only[i] = true;
        }
        let (fpos, mut forient, _) = legalize(m, &pos, Scope::Only(&only), job)?;
        // `legalize` starts from the orientations of the model: the cells the pass placed keep
        // the orientation of their new row.
        for (i, o) in forient.iter_mut().enumerate() {
            if !only[i] {
                *o = orient[i];
            }
        }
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
        stats.moved += u64::from(d > 0.0);
    }
    stats.cells = touched.len() as u64;
    if stats.cells > 0 {
        #[allow(clippy::cast_precision_loss, reason = "a count for reporting")]
        let c = stats.cells as f64;
        stats.mean_disp = total / c;
    }
    (pos, orient, stats)
}
