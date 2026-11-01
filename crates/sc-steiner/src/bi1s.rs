//! The Batched Iterated 1-Steiner heuristic, an oracle for the Steiner trees of this crate.
//!
//! Kahng and Robins, "A new class of iterative Steiner tree heuristics with good performance",
//! IEEE TCAD 11(7):893-902, 1992, doi 10.1109/43.144853 (KR92), section III-B (p898-899).
//!
//! Each round computes, for every Hanan grid point `x` that is not in the set `P`, the saving
//! `dMST(P, x) = MST(P) - MST(P + x)`. The candidates with a positive saving are taken in order
//! of decreasing saving, and one is added if its saving has not shrunk by the points added
//! earlier in the round. Rounds repeat until none adds a point. Steiner points of degree 2 or
//! less in the final MST are dropped (section III-A, p898). The code is the plain `O(n^2)`
//! MST per candidate, not the planar-subdivision speed-up of the paper: it is only a
//! reference for nets of up to a few dozen pins.
//!
//! Only tests build this module.

use std::collections::BTreeSet;

/// A point as `(x, y)`.
pub type Pt = (i64, i64);

fn dist(a: Pt, b: Pt) -> i64 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs()
}

/// The length of the rectilinear minimum spanning tree (Prim, `O(n^2)`), and the degree of
/// each point in it.
fn mst(p: &[Pt]) -> (i64, Vec<usize>) {
    let n = p.len();
    let mut deg = vec![0; n];
    if n < 2 {
        return (0, deg);
    }
    let mut in_tree = vec![false; n];
    let mut best = vec![i64::MAX; n];
    let mut from = vec![0; n];
    in_tree[0] = true;
    for j in 1..n {
        best[j] = dist(p[0], p[j]);
    }
    let mut total = 0;
    for _ in 1..n {
        let Some(v) = (0..n)
            .filter(|&i| !in_tree[i])
            .min_by_key(|&i| (best[i], i))
        else {
            break;
        };
        total += best[v];
        deg[v] += 1;
        deg[from[v]] += 1;
        in_tree[v] = true;
        for w in 0..n {
            if !in_tree[w] {
                let d = dist(p[v], p[w]);
                if d < best[w] {
                    best[w] = d;
                    from[w] = v;
                }
            }
        }
    }
    (total, deg)
}

/// The length of the tree that BI1S builds on `pins`.
#[must_use]
pub fn length(pins: &[Pt]) -> i64 {
    let mut base: Vec<Pt> = pins.to_vec();
    base.sort_unstable();
    base.dedup();
    let n_pins = base.len();
    if n_pins < 3 {
        return mst(&base).0;
    }
    let xs: BTreeSet<i64> = base.iter().map(|p| p.0).collect();
    let ys: BTreeSet<i64> = base.iter().map(|p| p.1).collect();
    let mut p = base.clone();
    loop {
        let cur = mst(&p).0;
        let have: BTreeSet<Pt> = p.iter().copied().collect();
        let mut cands: Vec<(i64, Pt)> = Vec::new();
        for &x in &xs {
            for &y in &ys {
                if have.contains(&(x, y)) {
                    continue;
                }
                p.push((x, y));
                let gain = cur - mst(&p).0;
                p.pop();
                if gain > 0 {
                    cands.push((gain, (x, y)));
                }
            }
        }
        if cands.is_empty() {
            break;
        }
        // Decreasing saving, ties by position.
        cands.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut added = false;
        let mut q = p.clone();
        for (gain, c) in cands {
            let now = mst(&q).0;
            q.push(c);
            if now - mst(&q).0 >= gain {
                added = true;
            } else {
                q.pop();
            }
        }
        if !added {
            break;
        }
        p = q;
        // Drop the Steiner points that no longer help.
        loop {
            let (_, deg) = mst(&p);
            let Some(i) = (n_pins..p.len()).find(|&i| deg[i] <= 2) else {
                break;
            };
            p.remove(i);
        }
    }
    mst(&p).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plus_of_four_points_gets_its_centre() {
        // The plus of KR92 Fig. 4: the MST is 3 * 4 = 12 long; the centre brings it to 8.
        let pins = [(0, 2), (4, 2), (2, 0), (2, 4)];
        assert_eq!(mst(&pins).0, 12);
        assert_eq!(length(&pins), 8);
    }

    #[test]
    fn three_points_are_optimal() {
        // KR92 theorem 4: optimal for up to four points.
        assert_eq!(length(&[(0, 0), (10, 0), (5, 8)]), 18);
    }

    #[test]
    fn points_on_a_line_need_no_steiner_point() {
        assert_eq!(length(&[(0, 0), (3, 0), (9, 0), (4, 0)]), 9);
    }
}
