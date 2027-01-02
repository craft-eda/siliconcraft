//! Global swap: the proposal of one cell.
//!
//! Pan, Viswanathan, Chu, ICCAD 2005, section III-A (pp. 2 to 4). The optimal region of the
//! cell is the median of the bounding boxes of its nets without it (p. 2). The candidates in
//! it are the cells (a swap) and the spaces (a move). The benefit is Eq. 2 (p. 4), `B = (W1 -
//! W2) - P1 - P2`, with `W1` and `W2` the exact wirelength of the nets of the moved cells
//! before and after. The penalties `P1` and `P2` of Eq. 1 (p. 3) price the overlap that a swap
//! may create; here a swap is a candidate only when it creates none, so they are 0.
//!
//! A candidate cell `j` is a swap partner when `i` fits the slot of `j` (the free interval
//! between the neighbours of `j`) and `j` fits the slot of `i`. `i` goes to the site of its
//! new slot nearest to the optimal region; `j` goes to the site of the slot of `i` nearest to
//! the old place of `i`. A space is a free interval between two neighbours, or the slot of `i`
//! itself.
//!
//! The optimal region can be long: a cell between two far ends of a wire has the same length
//! anywhere along the wire. So the candidates are tried nearest first (the rows, the segments
//! of a row and the places of a segment), the limit on candidates stops near the cell, and among
//! equal gains the smaller displacement wins. The paper takes the first candidate with a
//! positive benefit and gives no order inside the region.

use craft_core::geom::Point;

use super::{Move, NONE, Prop, Seg, Sh};

/// The search of one cell.
struct Search<'a> {
    sh: &'a Sh<'a>,
    i: usize,
    ik: usize,
    s_i: usize,
    cur: Point,
    /// The x of the cell, limited to the optimal region.
    want_x: i64,
    cap: u64,
    local: u64,
    evals: &'a mut u64,
    /// The gain, the summed displacement and the moves of the best candidate so far.
    best: Option<(i64, i64, Vec<Move>)>,
}

impl Search<'_> {
    fn done(&self) -> bool {
        self.local >= self.cap
    }

    /// The footprint of cell `obj` in `seg`: its width there in whole sites, if it fits the
    /// height of the row.
    fn foot(&self, obj: usize, seg: &Seg) -> Option<i64> {
        let (w, h) = self.sh.m.objs.size(obj, seg.orient);
        let (w, h) = (i64::from(w), i64::from(h));
        (w > 0 && h > 0 && h <= i64::from(self.sh.m.rows.height)).then(|| seg.sites_of(w))
    }

    fn mv(&self, obj: usize, x: i64, seg: usize, w: i64) -> Option<Move> {
        let s = self.sh.occ.segs[seg];
        Some(Move {
            obj: u32::try_from(obj).ok()?,
            to: Point {
                x: i32::try_from(x).ok()?,
                y: i32::try_from(s.y).ok()?,
            },
            orient: s.orient,
            to_seg: seg,
            to_w: w,
        })
    }

    fn consider(&mut self, moves: Vec<Move>) {
        self.local += 1;
        *self.evals += 1;
        if !self.sh.bound.allows_all(&moves) {
            return;
        }
        let g = self.sh.gain2(&moves);
        if g <= 0 {
            return;
        }
        // Among equal gains the smaller displacement: a cell on a long wire gains the same
        // anywhere along it, and nothing is won by moving it further.
        let d: i64 = moves.iter().map(|m| self.sh.displacement(m)).sum();
        if self
            .best
            .as_ref()
            .is_none_or(|b| g > b.0 || (g == b.0 && d < b.1))
        {
            self.best = Some((g, d, moves));
        }
    }

    /// `i` moves inside its own slot.
    fn shift(&mut self) {
        let occ = self.sh.occ;
        let seg = occ.segs[self.s_i];
        let w = occ.entries[self.ik].w;
        let (lo, hi) = occ.slot(self.ik, self.s_i);
        if let Some((a, b)) = seg.range(lo, hi, w) {
            let x = seg.pick(a, b, self.want_x);
            if x != i64::from(self.cur.x)
                && let Some(mv) = self.mv(self.i, x, self.s_i, w)
            {
                self.consider(vec![mv]);
            }
        }
    }

    /// `i` moves into the free interval `[g0, g1)` of segment `s`.
    fn gap(&mut self, s: usize, g0: i64, g1: i64, w: i64) {
        let seg = self.sh.occ.segs[s];
        if let Some((a, b)) = seg.range(g0, g1, w) {
            let x = seg.pick(a, b, self.want_x);
            if let Some(mv) = self.mv(self.i, x, s, w) {
                self.consider(vec![mv]);
            }
        }
    }

    /// `i` and the cell of entry `jk` of segment `s_j` swap.
    fn occupant(&mut self, s_j: usize, jk: usize) {
        let occ = self.sh.occ;
        let e_j = occ.entries[jk];
        if !e_j.cell || e_j.obj as usize == self.i {
            return;
        }
        // Neighbours in one segment are the business of local re-ordering: their slots
        // overlap.
        if s_j == self.s_i && (jk + 1 == self.ik || self.ik + 1 == jk) {
            return;
        }
        let (seg_i, seg_j) = (occ.segs[self.s_i], occ.segs[s_j]);
        let j = e_j.obj as usize;
        let (Some(wi), Some(wj)) = (self.foot(self.i, &seg_j), self.foot(j, &seg_i)) else {
            return;
        };
        let (lj, rj) = occ.slot(jk, s_j);
        let (li, ri) = occ.slot(self.ik, self.s_i);
        let (Some((a, b)), Some((c, d))) = (seg_j.range(lj, rj, wi), seg_i.range(li, ri, wj))
        else {
            return;
        };
        let xi = seg_j.pick(a, b, self.want_x);
        let xj = seg_i.pick(c, d, i64::from(self.cur.x));
        if let (Some(mi), Some(mj)) = (self.mv(self.i, xi, s_j, wi), self.mv(j, xj, self.s_i, wj)) {
            self.consider(vec![mi, mj]);
        }
    }

    /// The candidates in segment `s`, for the window `[wl, wr)` of lower-left corners, nearest
    /// to `want_x` first: with a limit on the candidates, a walk from one end of a wide region
    /// would stop far from the cell. A place `2 k` is the free interval before entry `k`, a
    /// place `2 k + 1` is entry `k`.
    fn segment(&mut self, s: usize, rxl: i64, rxu: i64) {
        let occ = self.sh.occ;
        let seg = occ.segs[s];
        let Some(w) = self.foot(self.i, &seg) else {
            return;
        };
        let (wl, wr) = (rxl, rxu + w);
        let entries = occ.of(s);
        let base = occ.start[s];
        let lo = entries.partition_point(|e| e.end() <= wl);
        let hi = entries.partition_point(|e| e.x < wr);
        let at = entries
            .partition_point(|e| e.end() <= self.want_x)
            .clamp(lo, hi);
        let want = self.want_x;
        let gap = |k: usize| {
            let prev_end = if k > 0 {
                entries[k - 1].end()
            } else {
                seg.x_lo
            };
            let next_start = entries.get(k).map_or(seg.x_hi, |e| e.x);
            (prev_end, next_start)
        };
        let dist = |place: usize| {
            let k = place / 2;
            if place % 2 == 1 {
                return (entries[k].x - want).abs();
            }
            let (prev_end, next_start) = gap(k);
            (prev_end - want).max(want - (next_start - w)).max(0)
        };
        let (mut left, mut right) = (2 * at, 2 * at);
        let (first, last) = (2 * lo, 2 * hi);
        while !self.done() && (left > first || right <= last) {
            let go_right = right <= last && (left == first || dist(right) <= dist(left - 1));
            let place = if go_right {
                right += 1;
                right - 1
            } else {
                left -= 1;
                left
            };
            let k = place / 2;
            if place % 2 == 1 {
                self.occupant(s, base + k);
            } else {
                let (prev_end, next_start) = gap(k);
                if next_start - prev_end >= w && next_start >= wl && prev_end <= wr {
                    self.gap(s, prev_end, next_start, w);
                }
            }
        }
    }
}

/// The best proposal for cell `i`: a move into a space or a swap with a cell in its optimal
/// region, or a shift inside its slot. `evals` counts the candidates evaluated. `None` when no
/// candidate has a positive benefit, when the cell has no net that counts, or when it is
/// already in its optimal region.
pub(crate) fn propose(sh: &Sh<'_>, i: usize, cap: u64, evals: &mut u64) -> Option<Prop> {
    let occ = sh.occ;
    let ik = occ.idx_of[i];
    if ik == NONE {
        return None;
    }
    let ik = ik as usize;
    let s_i = occ.seg_of[i] as usize;
    let reg = sh.region(i)?;
    let (w, h) = sh.m.objs.size(i, sh.orient[i]);
    let (w, h) = (i64::from(w), i64::from(h));
    // Lower-left corners that put the centre in the region.
    let (rxl, rxu) = ((reg[0] - w).div_euclid(2), (reg[1] - w).div_euclid(2));
    let (ryl, ryu) = ((reg[2] - h).div_euclid(2), (reg[3] - h).div_euclid(2));
    let cur = sh.pos[i];
    let (cx, cy) = (i64::from(cur.x), i64::from(cur.y));
    if (rxl..=rxu).contains(&cx) && (ryl..=ryu).contains(&cy) {
        return None;
    }
    let mut s = Search {
        sh,
        i,
        ik,
        s_i,
        cur,
        want_x: cx.clamp(rxl, rxu),
        cap,
        local: 0,
        evals,
        best: None,
    };
    s.shift();
    // The rows of the region, nearest to the cell first (the row above before the one below).
    let levels = &occ.levels;
    let want_y = cy.clamp(ryl, ryu);
    let up = levels.partition_point(|l| l.y < want_y);
    let k0 = match (up.checked_sub(1), levels.get(up)) {
        (Some(d), Some(u)) => {
            if want_y - levels[d].y <= u.y - want_y {
                d
            } else {
                up
            }
        }
        (Some(d), None) => d,
        (None, Some(_)) => up,
        (None, None) => return None,
    };
    let in_range = |k: usize| (ryl..=ryu).contains(&levels[k].y);
    let mut order = vec![k0];
    for d in 1..levels.len() {
        let (u, l) = (k0 + d, k0.checked_sub(d));
        let (u_ok, l_ok) = (u < levels.len() && in_range(u), l.is_some_and(in_range));
        if !u_ok && !l_ok {
            break;
        }
        if u_ok {
            order.push(u);
        }
        if let (true, Some(l)) = (l_ok, l) {
            order.push(l);
        }
    }
    'levels: for k in order {
        if s.done() {
            break;
        }
        let l = levels[k];
        // The segments of the row in the window, nearest to the x the cell wants first.
        let segs = &occ.segs[l.lo..l.hi];
        let first = segs.partition_point(|g| g.x_hi < rxl);
        let last = segs.partition_point(|g| g.x_lo <= rxu + w + g.pitch);
        let want_x = s.want_x;
        let mut right = segs.partition_point(|g| g.x_hi < want_x).clamp(first, last);
        let mut left = right;
        while left > first || right < last {
            let go_right = right < last
                && (left == first || segs[right].x_lo - want_x <= want_x - segs[left - 1].x_hi);
            let sg = if go_right {
                right += 1;
                right - 1
            } else {
                left -= 1;
                left
            };
            s.segment(l.lo + sg, rxl, rxu);
            if s.done() {
                break 'levels;
            }
        }
    }
    let (gain2, _, moves) = s.best?;
    Some(sh.prop(moves, gain2, i as u64))
}
