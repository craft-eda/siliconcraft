//! FLUTE: a lookup-table Steiner tree, with net breaking above degree 9.
//!
//! Chu and Wong, "FLUTE: Fast Lookup Table Based Rectilinear Steiner Minimal Tree Algorithm
//! for VLSI Design", IEEE TCAD 27(1):70-83, 2008, doi 10.1109/TCAD.2007.907068 (FLUTE08; page
//! numbers are those of the author preprint).
//!
//! - Degree 2 and 3 nets are solved directly (the bounding box length; for degree 3 the
//!   Steiner point is the median point).
//! - Degree 4 to 9: the net's position sequence selects a group of the table. The group's
//!   POWVs are evaluated on the gap lengths of the net and the shortest wins; its POST is the
//!   tree (sections II and V, pp2-3 and p6). The result is optimal.
//! - Above degree 9: net breaking (section VI, pp6-8). Our choices where the paper is open:
//!   of several optimal breaks the most even one is taken; the pins that may be broken at are
//!   `delta n <= r <= n - delta n + 1` with `delta = 1/4` (measured); the local refinement
//!   runs at every accuracy. If a cluster at a corner of the
//!   bounding box has all its pins at one end of the other axis, the net is broken
//!   optimally there (theorems 3 and 4, pp6-7). Otherwise the `A` best-scoring pins by the
//!   score of section VI-B (p7) are tried, each with accuracy `max(A/2, 1)`, and the shortest
//!   tree wins (section VI-C, p8). The two trees are joined at the breaking pin, the
//!   redundant edges at the pin are removed and the tree around the pin is rebuilt from the
//!   table if it has at most 9 pins (p8).

#![allow(clippy::many_single_char_names)] // the notation of the paper

use super::lut::{self, Lut, MAX_DEGREE};
use super::raw::{Graph, P, Raw, VIRT, id32};

/// The accuracy `A` of the top net: FLUTE08 section VI-C, p8 ("the default value of A to 3").
pub const DEFAULT_ACCURACY: usize = 3;

/// The reciprocal of `delta` in `delta n <= r <= n - delta n + 1`, the range of pins at which a
/// net may be broken (FLUTE08 section VI-B, p7). The paper leaves `delta` open; the value is
/// measured, see `docs/site/src/content/docs/design/timing/steiner-trees.mdx`.
pub const DEFAULT_DELTA_DEN: usize = 4;

/// Weights of the breaking score: FLUTE08 section VI-B, p7 (`alpha = 0.3`,
/// `beta = 7.4 / (n + 10)`, `gamma = 4.8 / (n - 1)`).
const SCORE_ALPHA: f64 = 0.3;

/// The tables and a counter of work units.
pub(super) struct Ctx<'a> {
    pub lut: &'a Lut,
    /// `1 / delta` of the breaking range, see [`DEFAULT_DELTA_DEN`].
    pub delta_den: usize,
    /// Operations counted: sorting, table evaluation, scoring and overlap search.
    pub work: u64,
}

/// Counts `n log2 n` units for a sort of `n` items.
fn sort_work(n: usize) -> u64 {
    let n = n as u64;
    n * u64::from(64 - n.max(1).leading_zeros())
}

/// A tree over `pts` (pins and bridge points) with the given accuracy.
pub(super) fn solve(pts: &[P], acc: usize, ctx: &mut Ctx<'_>) -> Raw {
    let n = pts.len();
    if n <= 3 {
        return small(pts);
    }
    let mut q = pts.to_vec();
    q.sort_by_key(|p| p.key());
    ctx.work += sort_work(n);
    let order = y_order(&q);
    if n <= MAX_DEGREE {
        lookup(&q, &order, ctx)
    } else {
        break_net(&q, &order, acc, ctx)
    }
}

/// Degree 0 to 3.
fn small(pts: &[P]) -> Raw {
    let mut q = pts.to_vec();
    q.sort_by_key(|p| p.key());
    match q.len() {
        0 => Raw::default(),
        1 => Raw::single(q[0]),
        2 => Raw {
            nodes: q,
            edges: vec![(0, 1)],
        },
        _ => {
            let mut ys = [q[0].y, q[1].y, q[2].y];
            ys.sort_unstable();
            let m = (q[1].x, ys[1]);
            if let Some(j) = q.iter().position(|p| p.xy() == m) {
                let edges = (0..3)
                    .filter(|&i| i != j)
                    .map(|i| (id32(j), id32(i)))
                    .collect();
                Raw { nodes: q, edges }
            } else {
                q.push(P::virt(m.0, m.1));
                Raw {
                    nodes: q,
                    edges: vec![(0, 3), (1, 3), (2, 3)],
                }
            }
        }
    }
}

/// The indices of `q` in ascending y, ties by x (the order of `q`).
fn y_order(q: &[P]) -> Vec<usize> {
    let mut o: Vec<usize> = (0..q.len()).collect();
    o.sort_by_key(|&i| (q[i].y, i));
    o
}

/// The tree of a net with 4 to 9 pins from the table. `q` is sorted by x, `order` by y.
///
/// The group index, the horizontal flip, the numbering of the gaps and nodes and the swap of
/// the neighbours of the two lowest and the two highest pins follow `OpenROAD` `flute.cpp`
/// (BSD-3-Clause, `src/stt/src/flt`), function `flutes_low_degree` (`flutes_LD` in FLUTE
/// 3.1), which defines how the tables are read. FLUTE08 sections II, IV and V give the
/// meaning of the vectors and the group index.
#[allow(clippy::expect_used)] // an empty group is a parser bug, see below
fn lookup(q: &[P], order: &[usize], ctx: &mut Ctx<'_>) -> Raw {
    let d = q.len();
    // s[j] is the x rank of the j-th pin in y order: the position sequence of the net.
    let s = order;
    let xs: Vec<i64> = q.iter().map(|p| i64::from(p.x)).collect();
    let ys: Vec<i64> = order.iter().map(|&i| i64::from(q[i].y)).collect();

    // The group index (section IV, p5): the Lehmer-style code of the sequence, with the second
    // element left out because the table stores a group once for both of its orders.
    let mut k = usize::from(s[0] < s[2]) + usize::from(s[1] < s[2]);
    for i in 3..d {
        let before = s[..i].iter().filter(|&&v| v < s[i]).count();
        k = before + (i + 1) * k;
    }
    // Groups past the stored half are the horizontal mirror of a stored group (Lemma 8).
    let stored = lut::groups(d);
    let flip = k >= stored;
    if flip {
        k = 2 * stored - 1 - k;
    }

    // Gap lengths: 1..=d-3 vertical, d..=2d-4 horizontal. The outer gaps are in the HPWL.
    let mut gap = vec![0_i64; 2 * d];
    for i in 1..d - 2 {
        gap[i] = ys[i + 1] - ys[i];
        gap[d - 1 + i] = if flip {
            xs[d - 1 - i] - xs[d - 2 - i]
        } else {
            xs[i + 1] - xs[i]
        };
    }
    let hpwl = xs[d - 1] - xs[0] + ys[d - 1] - ys[0];

    // The wirelength of every POWV from its parent (section V, p6); the shortest wins.
    let mut len = vec![hpwl];
    let mut best: Option<(i64, lut::Solution<'_>)> = None;
    for (t, sol) in ctx.lut.group(d, k).enumerate() {
        let base = if t == 0 { hpwl } else { len[sol.parent] };
        let l = base + sol.adds.iter().map(|&g| gap[usize::from(g)]).sum::<i64>()
            - sol.subs.iter().map(|&g| gap[usize::from(g)]).sum::<i64>();
        ctx.work += 1 + (sol.adds.len() + sol.subs.len()) as u64;
        len.push(l);
        if best.is_none_or(|(b, _)| l < b) {
            best = Some((l, sol));
        }
    }
    let (_, sol) = best.expect("the parser gives every group at least one solution");

    let mut nodes: Vec<P> = order.iter().map(|&i| q[i]).collect();
    for &rc in sol.rowcol {
        let (row, col) = (usize::from(rc / 16), usize::from(rc % 16));
        let col = if flip { d - 1 - col } else { col };
        // The table's rows and columns are below d by the parser; ranks index the net.
        nodes.push(P::virt(
            i32::try_from(xs[col]).unwrap_or(0),
            i32::try_from(ys[row]).unwrap_or(0),
        ));
    }
    // The table stores the two lowest pins and the two highest pins in the order of their x
    // rank; swap their neighbours if the net has them the other way round.
    let mut nb: Vec<usize> = sol.nbr.iter().map(|&v| usize::from(v)).collect();
    if (s[0] < s[1]) != flip {
        nb.swap(0, 1);
    }
    if (s[d - 2] < s[d - 1]) != flip {
        nb.swap(d - 2, d - 1);
    }
    let mut edges: Vec<(u32, u32)> = (0..nodes.len())
        .filter(|&i| nb[i] != i)
        .map(|i| (id32(i.min(nb[i])), id32(i.max(nb[i]))))
        .collect();
    edges.sort_unstable();
    edges.dedup();
    Raw { nodes, edges }
}

/// The tree of a net with more than 9 pins. `q` is sorted by x, `order` by y.
fn break_net(q: &[P], order: &[usize], acc: usize, ctx: &mut Ctx<'_>) -> Raw {
    break_optimal(q, order, acc, ctx).unwrap_or_else(|| break_heuristic(q, order, acc, ctx))
}

/// Breaks the net optimally if a cluster at a corner allows it.
fn break_optimal(q: &[P], order: &[usize], acc: usize, ctx: &mut Ctx<'_>) -> Option<Raw> {
    let n = q.len();
    // Optimal breaking (theorems 3 and 4, pp6-7): the lowest r pins are the r leftmost pins
    // (theorem 3) or the r rightmost (theorem 4), 2 <= r <= n-2. Of several r take the one
    // that splits the net most evenly.
    let mut best_opt: Option<(usize, usize, bool)> = None;
    let (mut max_s, mut min_s) = (0, usize::MAX);
    for (j, &sj) in order.iter().enumerate() {
        max_s = max_s.max(sj);
        min_s = min_s.min(sj);
        let r = j + 1;
        if r < 2 || r > n - 2 {
            continue;
        }
        let left = max_s < r;
        let right = min_s >= n - r;
        for (hit, is_left) in [(left, true), (right, false)] {
            let skew = (2 * r).abs_diff(n);
            if hit && best_opt.is_none_or(|(s, _, _)| skew < s) {
                best_opt = Some((skew, r, is_left));
            }
        }
    }
    ctx.work += n as u64;
    let (_, r, is_left) = best_opt?;
    let corner_x = if is_left { q[r - 1].x } else { q[n - r].x };
    let c = P::bridge(corner_x, q[order[r - 1]].y);
    let mut lo: Vec<P> = order[..r].iter().map(|&i| q[i]).collect();
    let mut hi: Vec<P> = order[r..].iter().map(|&i| q[i]).collect();
    lo.push(c);
    hi.push(c);
    let a = solve(&lo, acc, ctx);
    let b = solve(&hi, acc, ctx);
    let mut t = join(a, &b, &lo, &hi, c);
    if let Some(i) = t.find(c) {
        let mut g = Graph::from_raw(&t);
        ctx.work += g.steinerize_at(i);
        t = g.into_raw();
    }
    Some(t)
}

/// Joins the trees `a` of the sub-net `lo` and `b` of the sub-net `hi` at the terminal `shared`
/// that both sub-nets hold.
///
/// A pin is one node of both trees and joins them. A bridge point is identified by its place,
/// and [`Raw::coalesce`] merges it into the lowest pin at that place: when pins of both
/// sub-nets lie there, each sub-net (or a break inside it) has merged the bridge point into a
/// pin of its own, and the two trees share no node. The lowest such pin of each sub-net is
/// then joined by an edge of length zero; where it closes a cycle, `coalesce` drops it. A net
/// whose pins lie on different places never takes this path.
fn join(a: Raw, b: &Raw, lo: &[P], hi: &[P], shared: P) -> Raw {
    let mut t = a.union(b);
    if !shared.is_pin() {
        let lowest = |q: &[P]| {
            q.iter()
                .filter(|p| p.is_pin() && p.xy() == shared.xy())
                .min_by_key(|p| p.id)
                .copied()
        };
        if let (Some(x), Some(y)) = (lowest(lo), lowest(hi))
            && x.id != y.id
            && let (Some(i), Some(j)) = (t.find(x), t.find(y))
        {
            t.edges.push((id32(i), id32(j)));
        }
    }
    t.coalesce();
    t
}

/// Breaks the net at the best-scoring pins and keeps the shortest result.
#[allow(clippy::expect_used)] // see the last line
fn break_heuristic(q: &[P], order: &[usize], acc: usize, ctx: &mut Ctx<'_>) -> Raw {
    // Heuristic breaking (section VI-B, p7), along y and along x.
    let n = q.len();
    let xs: Vec<i64> = q.iter().map(|p| i64::from(p.x)).collect();
    let ys_sorted: Vec<i64> = order.iter().map(|&i| i64::from(q[i].y)).collect();
    let y_rank: Vec<usize> = {
        let mut r = vec![0; n];
        for (j, &i) in order.iter().enumerate() {
            r[i] = j;
        }
        r
    };
    let by_y = Axis {
        prim: ys_sorted.clone(),
        sec_sorted: xs.clone(),
        sec: order.iter().map(|&i| i64::from(q[i].x)).collect(),
        rank: order.to_vec(),
    };
    let by_x = Axis {
        prim: xs,
        sec_sorted: ys_sorted,
        sec: q.iter().map(|p| i64::from(p.y)).collect(),
        rank: y_rank,
    };
    let mut cands: Vec<(f64, bool, usize)> = Vec::new();
    for (is_x, ax) in [(false, &by_y), (true, &by_x)] {
        cands.extend(
            ax.scores(ctx.delta_den)
                .into_iter()
                .map(|(sc, r)| (sc, is_x, r)),
        );
    }
    ctx.work += 2 * n as u64;
    cands.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    cands.truncate(acc.max(1));

    let sub_acc = (acc / 2).max(1);
    let mut best: Option<(i64, Raw)> = None;
    for (_, is_x, r) in cands {
        // Pins 1..=r form the lower net and pins r..=n the upper net: pin r is in both.
        let ord: Vec<usize> = if is_x {
            (0..n).collect()
        } else {
            order.to_vec()
        };
        let pin = q[ord[r - 1]];
        let lo: Vec<P> = ord[..r].iter().map(|&i| q[i]).collect();
        let hi: Vec<P> = ord[r - 1..].iter().map(|&i| q[i]).collect();
        let a = solve(&lo, sub_acc, ctx);
        let b = solve(&hi, sub_acc, ctx);
        let mut t = join(a, &b, &lo, &hi, pin);
        if let Some(i) = t.find(pin) {
            let mut g = Graph::from_raw(&t);
            ctx.work += g.steinerize_at(i);
            t = g.into_raw();
            refine(&mut t, pin, ctx);
        }
        let l = t.length();
        if best.as_ref().is_none_or(|(b, _)| l < *b) {
            best = Some((l, t));
        }
    }
    best.expect("the breaking range holds a pin for a net of 10 pins or more")
        .1
}

/// One axis of a net for scoring a break: pins in ascending order of the primary coordinate.
struct Axis {
    /// The primary coordinate of each pin in primary order.
    prim: Vec<i64>,
    /// The secondary coordinates in ascending order.
    sec_sorted: Vec<i64>,
    /// The secondary coordinate of each pin in primary order.
    sec: Vec<i64>,
    /// The rank of each pin in the secondary order, in primary order.
    rank: Vec<usize>,
}

impl Axis {
    /// The score of breaking at each pin `r` (1-based) with `3 <= r <= n-2`:
    /// `S1 - alpha S2 - beta S3 - gamma S4` of FLUTE08 section VI-B, p7.
    #[allow(clippy::cast_precision_loss)]
    fn scores(&self, delta_den: usize) -> Vec<(f64, usize)> {
        let n = self.prim.len();
        let nf = n as f64;
        let (beta, gamma) = (7.4 / (nf + 10.0), 4.8 / (nf - 1.0));
        // 1-based accessors as in the paper.
        let (y, x) = (
            |i: usize| self.prim[i - 1],
            |i: usize| self.sec_sorted[i - 1],
        );
        let hbar = (x(n - 1) - x(2)) as f64 / (nf - 3.0);
        let vbar = (y(n - 1) - y(2)) as f64 / (nf - 3.0);
        // Half perimeter of the pins 1..=r and of the pins r..=n.
        let mut lo_box = vec![0_i64; n + 1];
        let mut hi_box = vec![0_i64; n + 2];
        let (mut mn, mut mx) = (i64::MAX, i64::MIN);
        for (j, &c) in self.sec.iter().enumerate() {
            let r = j + 1;
            mn = mn.min(c);
            mx = mx.max(c);
            lo_box[r] = mx - mn + y(r) - y(1);
        }
        let (mut mn, mut mx) = (i64::MAX, i64::MIN);
        for (j, &c) in self.sec.iter().enumerate().rev() {
            let r = j + 1;
            mn = mn.min(c);
            mx = mx.max(c);
            hi_box[r] = mx - mn + y(n) - y(r);
        }
        // `delta n <= r <= n - delta n + 1` of section VI-B; the experiments of section VII
        // also never break below pin 3 or above pin n - 2.
        let edge = n.div_ceil(delta_den.max(2));
        (edge.max(3)..=(n + 1 - edge).min(n - 2))
            .map(|r| {
                let sr = self.rank[r - 1] + 1;
                let s1 = (y(r + 1) - y(r - 1)) as f64;
                let s2 = (if sr <= 2 {
                    2 * (x(3) - x(2))
                } else if sr + 2 <= n {
                    x(sr + 1) - x(sr - 1)
                } else {
                    2 * (x(n - 1) - x(n - 2))
                }) as f64;
                let centre = f64::midpoint(nf, 1.0);
                let s3 = (sr as f64 - centre).abs() * hbar + (r as f64 - centre).abs() * vbar;
                let s4 = (lo_box[r] + hi_box[r]) as f64;
                (s1 - SCORE_ALPHA * s2 - beta * s3 - gamma * s4, r)
            })
            .collect()
    }
}

/// Rebuilds the tree around the breaking pin `pin` from the table if it is small: the pins
/// that are reachable from `pin` without passing another pin are connected optimally
/// (FLUTE08 section VI-B, Fig. 12(c), p8). The old connection is a tree over the same pins,
/// so the new one is never longer.
fn refine(t: &mut Raw, pin: P, ctx: &mut Ctx<'_>) {
    let Some(start) = t.find(pin) else { return };
    let adj = t.adjacency();
    let mut region = vec![start];
    let mut seen = vec![false; t.nodes.len()];
    seen[start] = true;
    let mut pins = vec![start];
    let mut i = 0;
    while i < region.len() {
        for &w in &adj[region[i]] {
            let w = w as usize;
            if seen[w] {
                continue;
            }
            seen[w] = true;
            if t.nodes[w].id == VIRT {
                region.push(w);
            } else {
                // A pin or a bridge point: a terminal that stays.
                pins.push(w);
            }
        }
        i += 1;
    }
    // A region with only the pin itself has nothing to rebuild.
    if region.len() == 1 || pins.len() > MAX_DEGREE || pins.len() < 3 {
        return;
    }
    let pts: Vec<P> = pins.iter().map(|&i| t.nodes[i]).collect();
    let new = solve(&pts, 1, ctx);
    let in_region: Vec<bool> = {
        let mut v = vec![false; t.nodes.len()];
        for &r in &region {
            v[r] = true;
        }
        v
    };
    t.edges
        .retain(|&(a, b)| !in_region[a as usize] && !in_region[b as usize]);
    // Dead Steiner points of the region keep no edge; `prune` removes them.
    let mut map = Vec::with_capacity(new.nodes.len());
    for p in &new.nodes {
        if p.id == VIRT {
            t.nodes.push(*p);
            map.push(id32(t.nodes.len() - 1));
        } else {
            let at = pins
                .iter()
                .find(|&&i| t.nodes[i].id == p.id && t.nodes[i].xy() == p.xy())
                .copied();
            map.push(id32(at.unwrap_or(start)));
        }
    }
    t.edges.extend(
        new.edges
            .iter()
            .map(|&(a, b)| (map[a as usize], map[b as usize])),
    );
    t.coalesce();
}
