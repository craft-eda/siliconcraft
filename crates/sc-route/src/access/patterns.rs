//! Step 2: the conflict graph of a unique instance and its access patterns.
//!
//! The conflict graph holds every pair of points of different pins whose primary vias break a
//! rule when both are placed `[@fastpass24, p. 1570]`. A check is made only for pairs within reach,
//! so its size follows the local density of the cell.
//!
//! Patterns follow `[@pao20, pp. 3-4, Algorithms 2 and 3]`: pins in the order `x + alpha * y` of
//! the mean of their points, a dynamic program over the points of each pin in that order with an
//! edge cost from the coordinate types, a violation between neighbours in the order or between a
//! point and the point before its neighbour, and a penalty on points of the first and last pin
//! that an earlier pattern used, so that the patterns differ at the cell boundary and neighbours
//! have a choice. The costs add up here (the paper's edge cost takes the first case that
//! applies), so a penalised edge still sees a violation. A pattern is kept only after a check of
//! all its vias together, which finds what the program does not see.

use std::borrow::Cow;

use sc_core::geom::{Dbu, Rect};

use super::data::{AccessPoint, NO_POINT, NO_VIA};
use super::geom::{gaps, shift};
use super::model::Piece;
use super::points::{Points, stub};
use super::rules::Item;
use super::unique::{Frame, Prep};

/// The cost of a violation: more than any sum of costs of points and penalties.
pub(crate) const DRC_COST: u64 = 1 << 40;
/// The cost of a point of the first or last pin that an earlier pattern used: more than the cost
/// of any set of points of a pin, less than a violation. Our own value: the paper gives none.
const PENALTY: u64 = 1 << 20;

/// The tries per wanted pattern: a try can repeat an earlier pattern.
const TRIES_PER_PATTERN: usize = 3;

/// The cost of a point: its two coordinate types, the one of the outer loop of the search
/// weighted 4 `[@pao20, p. 2]`, as the published router's `typeL + 4 * typeH`.
#[must_use]
pub(crate) fn point_cost(p: &AccessPoint) -> u64 {
    u64::from(p.t0) + 4 * u64::from(p.t1)
}

/// The conflicts of the points of one unique instance: a sorted neighbour list per point.
#[derive(Clone, Debug, Default)]
pub(crate) struct Conflicts {
    off: Vec<u32>,
    adj: Vec<u32>,
}

impl Conflicts {
    /// True when points `a` and `b` conflict.
    pub(crate) fn has(&self, a: u32, b: u32) -> bool {
        self.of(a).binary_search(&b).is_ok()
    }

    /// The points that conflict with `a`.
    pub(crate) fn of(&self, a: u32) -> &[u32] {
        let (s, e) = (self.off[a as usize], self.off[a as usize + 1]);
        &self.adj[s as usize..e as usize]
    }

    /// The number of points.
    pub(crate) fn points(&self) -> usize {
        self.off.len().saturating_sub(1)
    }

    /// The number of conflicting pairs.
    pub(crate) fn pairs(&self) -> usize {
        self.adj.len() / 2
    }
}

/// What a point places: its primary via, or the first clean planar stub of a point without one.
pub(crate) fn route_pieces<'a>(prep: &'a Prep<'_>, p: &AccessPoint) -> Cow<'a, [Piece]> {
    if p.via != NO_VIA {
        return prep
            .input
            .vias
            .get(usize::from(p.via))
            .map_or(Cow::Owned(Vec::new()), |v| Cow::Borrowed(&v.pieces));
    }
    let dir = p.dirs & p.dirs.wrapping_neg();
    if dir == 0 {
        return Cow::Owned(Vec::new());
    }
    Cow::Owned(vec![Piece {
        layer: p.layer,
        rect: stub(prep, p.layer, 0, 0, dir),
    }])
}

/// The box of what a point places, with the largest reach of its layers.
pub(crate) fn via_box(prep: &Prep<'_>, p: &AccessPoint) -> Option<(Rect, Dbu)> {
    let (mut b, mut reach): (Option<Rect>, Dbu) = (None, 0);
    for q in route_pieces(prep, p).iter() {
        let r = shift(q.rect, p.x, p.y);
        b = Some(b.map_or(r, |x: Rect| x.union(&r)));
        reach = reach.max(prep.rules.reach(q.layer));
    }
    b.map(|b| (b, reach))
}

/// Adds the routed shapes of `p` ([`route_pieces`]) for `owner` at offset `dx`, with the fixed
/// shapes of the pin `pin` near them, to `items`.
pub(crate) fn add_via(
    prep: &Prep<'_>,
    frame: &Frame,
    p: &AccessPoint,
    owner: u32,
    pin: u32,
    dx: Dbu,
    items: &mut Vec<Item>,
) {
    for q in route_pieces(prep, p).iter() {
        let rect = shift(q.rect, p.x, p.y);
        items.push(Item {
            layer: q.layer,
            owner,
            rect: shift(rect, dx, 0),
            routed: true,
        });
        let start = items.len();
        frame.near(
            q.layer,
            rect,
            prep.rules.reach(q.layer),
            |i| i.owner == pin,
            items,
        );
        for i in &mut items[start..] {
            i.owner = owner;
            i.rect = shift(i.rect, dx, 0);
        }
    }
}

/// The conflict graph of `points`. Work: the pairs of points within reach, by a sweep along x
/// `[@fastpass24, p. 1570]`.
pub(crate) fn conflicts(prep: &Prep<'_>, frame: &Frame, points: &Points) -> Conflicts {
    let n = points.points.len();
    let mut pin_of = vec![0u32; n];
    for (pin, w) in points.pin_off.windows(2).enumerate() {
        for a in w[0]..w[1] {
            pin_of[a as usize] = u32::try_from(pin).unwrap_or(u32::MAX);
        }
    }
    let mut boxes: Vec<(Rect, Dbu, u32)> = Vec::with_capacity(n);
    for (i, p) in points.points.iter().enumerate() {
        if let Some((b, r)) = via_box(prep, p) {
            boxes.push((b, r, u32::try_from(i).unwrap_or(u32::MAX)));
        }
    }
    boxes.sort_unstable_by_key(|x| (x.0.lo.x, x.2));
    let most = i64::from(boxes.iter().map(|x| x.1).max().unwrap_or(0));
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut items: Vec<Item> = Vec::with_capacity(32);
    for (i, &(ba, ra, a)) in boxes.iter().enumerate() {
        for &(bb, rb, b) in &boxes[i + 1..] {
            if i64::from(bb.lo.x) - i64::from(ba.hi.x) > most {
                break;
            }
            let reach = i64::from(ra.max(rb));
            let (gx, gy) = gaps(ba, bb);
            if gx > reach || gy > reach || pin_of[a as usize] == pin_of[b as usize] {
                continue;
            }
            items.clear();
            let (pa, pb) = (pin_of[a as usize], pin_of[b as usize]);
            add_via(
                prep,
                frame,
                &points.points[a as usize],
                pa,
                pa,
                0,
                &mut items,
            );
            add_via(
                prep,
                frame,
                &points.points[b as usize],
                pb,
                pb,
                0,
                &mut items,
            );
            items.sort_unstable();
            items.dedup();
            if prep.rules.first_violation(&items).is_some() {
                pairs.push((a, b));
                pairs.push((b, a));
            }
        }
    }
    pairs.sort_unstable();
    let mut off = Vec::with_capacity(n + 1);
    let mut adj = Vec::with_capacity(pairs.len());
    let mut k = 0;
    off.push(0);
    for a in 0..n {
        while k < pairs.len() && pairs[k].0 as usize == a {
            adj.push(pairs[k].1);
            k += 1;
        }
        off.push(u32::try_from(adj.len()).unwrap_or(u32::MAX));
    }
    Conflicts { off, adj }
}

/// The patterns of a unique instance.
#[derive(Clone, Debug, Default)]
pub(crate) struct Patterns {
    /// Per pattern, per pin of the master, the point of the pin (from its first point), or
    /// [`NO_POINT`].
    pub rows: Vec<Vec<u16>>,
    /// True when no pattern passed the check: the row is the one with the least violation.
    pub dirty: bool,
}

/// The patterns of `points` by the dynamic program, at most `wanted`.
pub(crate) fn patterns(
    prep: &Prep<'_>,
    frame: &Frame,
    points: &Points,
    conf: &Conflicts,
    wanted: usize,
    alpha: f64,
) -> Patterns {
    let npins = frame.pins.len();
    // The pins with points, in the order of the paper; ties by pin index.
    let mut order: Vec<(f64, usize)> = Vec::new();
    for pin in 0..npins {
        let (s, e) = (
            points.pin_off[pin] as usize,
            points.pin_off[pin + 1] as usize,
        );
        if s == e {
            continue;
        }
        let (mut sx, mut sy) = (0.0, 0.0);
        for p in &points.points[s..e] {
            sx += f64::from(p.x);
            sy += f64::from(p.y);
        }
        #[allow(clippy::cast_precision_loss, reason = "a few points")]
        let n = (e - s) as f64;
        order.push(((sx + alpha * sy) / n, pin));
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut out = Patterns::default();
    if order.is_empty() {
        return out;
    }
    let first = order[0].1;
    let last = order[order.len() - 1].1;
    let mut used = vec![false; points.points.len()];
    let mut dirty_row: Option<Vec<u16>> = None;
    for _ in 0..wanted.max(1) * TRIES_PER_PATTERN {
        if out.rows.len() >= wanted.max(1) {
            break;
        }
        let row = one_pattern(points, conf, &order, &used, first, last, npins);
        let mut fresh = false;
        for (pin, &c) in row.iter().enumerate() {
            if c != NO_POINT && (pin == first || pin == last) {
                let a = points.pin_off[pin] as usize + usize::from(c);
                fresh |= !used[a];
                used[a] = true;
            }
        }
        if out.rows.contains(&row) || dirty_row.as_ref() == Some(&row) {
            if !fresh {
                break;
            }
            continue;
        }
        if clean(prep, frame, points, conf, &row) {
            out.rows.push(row);
        } else if dirty_row.is_none() {
            dirty_row = Some(row);
        }
    }
    if out.rows.is_empty()
        && let Some(row) = dirty_row
    {
        out.rows.push(row);
        out.dirty = true;
    }
    out
}

fn one_pattern(
    points: &Points,
    conf: &Conflicts,
    order: &[(f64, usize)],
    used: &[bool],
    first: usize,
    last: usize,
    npins: usize,
) -> Vec<u16> {
    // Per pin in the order, per point: the cost so far and the point before it (global index).
    let mut dp: Vec<Vec<(u64, u32)>> = Vec::with_capacity(order.len());
    let range = |pin: usize| (points.pin_off[pin], points.pin_off[pin + 1]);
    let vertex = |a: u32, pin: usize| {
        let p = &points.points[a as usize];
        let boundary = pin == first || pin == last;
        point_cost(p)
            + if boundary && used[a as usize] {
                PENALTY
            } else {
                0
            }
    };
    for (m, &(_, pin)) in order.iter().enumerate() {
        let (s, e) = range(pin);
        let mut row = Vec::with_capacity((e - s) as usize);
        for a in s..e {
            let own = vertex(a, pin);
            if m == 0 {
                row.push((own, u32::MAX));
                continue;
            }
            let (ps, _) = range(order[m - 1].1);
            let mut best = (u64::MAX, u32::MAX);
            for (k, &(cost, before)) in dp[m - 1].iter().enumerate() {
                let prev = ps + u32::try_from(k).unwrap_or(u32::MAX);
                let mut edge = own;
                if conf.has(prev, a) {
                    edge = edge.saturating_add(DRC_COST);
                }
                // The point before `prev` on its best path: the history of the paper.
                if before != u32::MAX && conf.has(before, a) {
                    edge = edge.saturating_add(DRC_COST);
                }
                let total = cost.saturating_add(edge);
                if total < best.0 {
                    best = (total, prev);
                }
            }
            row.push(best);
        }
        dp.push(row);
    }
    // Trace back from the cheapest point of the last pin; the first on a tie.
    let mut chosen = vec![NO_POINT; npins];
    let m = order.len() - 1;
    let (mut cost, mut k) = (u64::MAX, 0usize);
    for (i, &(c, _)) in dp[m].iter().enumerate() {
        if c < cost {
            cost = c;
            k = i;
        }
    }
    let mut at = range(order[m].1).0 + u32::try_from(k).unwrap_or(u32::MAX);
    for m in (0..=m).rev() {
        let pin = order[m].1;
        let (s, _) = range(pin);
        chosen[pin] = u16::try_from(at - s).unwrap_or(NO_POINT);
        let prev = dp[m][(at - s) as usize].1;
        if prev == u32::MAX {
            break;
        }
        at = prev;
    }
    chosen
}

/// True when the points of `row` have no conflict in pairs and no broken rule all together.
fn clean(prep: &Prep<'_>, frame: &Frame, points: &Points, conf: &Conflicts, row: &[u16]) -> bool {
    let chosen: Vec<(u32, u32)> = row
        .iter()
        .enumerate()
        .filter(|(_, c)| **c != NO_POINT)
        .map(|(pin, &c)| {
            (
                u32::try_from(pin).unwrap_or(u32::MAX),
                points.pin_off[pin] + u32::from(c),
            )
        })
        .collect();
    for (i, &(_, a)) in chosen.iter().enumerate() {
        for &(_, b) in &chosen[i + 1..] {
            if conf.has(a, b) {
                return false;
            }
        }
    }
    let mut items: Vec<Item> = Vec::new();
    for &(pin, a) in &chosen {
        add_via(
            prep,
            frame,
            &points.points[a as usize],
            pin,
            pin,
            0,
            &mut items,
        );
    }
    items.sort_unstable();
    items.dedup();
    prep.rules.first_violation(&items).is_none()
}
