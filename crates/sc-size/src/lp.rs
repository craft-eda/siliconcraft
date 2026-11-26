//! A small dense linear program for the plane fits: `max c.w` subject to `A w <= t`, with a few
//! free variables `w` (the plane coefficients) and many rows (the samples).
//!
//! It solves the dual, `min t.l` subject to `A^T l = c`, `l >= 0`, with the revised simplex
//! method on a basis of `m` columns (`m` is the number of variables, at most 4), phase 1 with one
//! artificial column per row, the most negative reduced cost for the entering column and Bland's rule (first index) once 30
//! pivots in a row do not move, and for the leaving column on ties (no cycling).
//! The plane `w` is the vector of prices of the optimal basis. Plain `f64`, serial, no clock, no
//! random: the same input gives the same bits.

/// What a solve can end with other than a solution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LpError {
    /// The dual has no feasible point (cannot happen when the rows of `c` are among the rows of `A`).
    Infeasible,
    /// The dual has no least value: the primal has no feasible point.
    Unbounded,
    /// The pivot limit was reached.
    Iterations,
}

const EPS: f64 = 1e-9;
const PIVOT: f64 = 1e-9;
/// Pivots without progress after which the entering column is chosen by Bland's rule.
const STALL: usize = 30;

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

struct Basis {
    m: usize,
    /// `B^-1`, row major.
    binv: Vec<f64>,
    /// The column index of each basic variable: `< n` a row of `A`, `>= n` an artificial.
    basic: Vec<usize>,
    /// The value of each basic variable.
    xb: Vec<f64>,
}

impl Basis {
    /// `B^-1 a` for a column `a`.
    fn direction(&self, a: &[f64]) -> Vec<f64> {
        (0..self.m)
            .map(|i| dot(&self.binv[i * self.m..(i + 1) * self.m], a))
            .collect()
    }

    fn pivot(&mut self, r: usize, q: usize, d: &[f64]) {
        let m = self.m;
        let p = d[r];
        for k in 0..m {
            self.binv[r * m + k] /= p;
        }
        self.xb[r] /= p;
        for i in 0..m {
            if i != r && d[i] != 0.0 {
                let f = d[i];
                for k in 0..m {
                    let v = self.binv[r * m + k];
                    self.binv[i * m + k] -= f * v;
                }
                self.xb[i] -= f * self.xb[r];
            }
        }
        self.basic[r] = q;
    }

    /// The prices `cb B^-1` for the basic costs.
    fn prices(&self, cost: &dyn Fn(usize) -> f64) -> Vec<f64> {
        let m = self.m;
        let cb: Vec<f64> = self.basic.iter().map(|&j| cost(j)).collect();
        (0..m)
            .map(|k| (0..m).map(|i| cb[i] * self.binv[i * m + k]).sum())
            .collect()
    }
}

/// `max c.w` subject to `a_p.w <= t_p` for every row `p` of `a` (row major, `m` columns).
///
/// # Errors
/// [`LpError`] when the dual is infeasible or unbounded or the pivot limit is reached.
pub fn max_below(a: &[f64], t: &[f64], m: usize, c: &[f64]) -> Result<Vec<f64>, LpError> {
    let n = t.len();
    debug_assert_eq!(a.len(), n * m);
    debug_assert_eq!(c.len(), m);
    let row = |j: usize| &a[j * m..(j + 1) * m];
    let mut bs = Basis {
        m,
        binv: vec![0.0; m * m],
        basic: (n..n + m).collect(),
        xb: vec![0.0; m],
    };
    for i in 0..m {
        bs.binv[i * m + i] = if c[i] < 0.0 { -1.0 } else { 1.0 };
        bs.xb[i] = c[i].abs();
    }
    let limit = 50 * (n + m) + 2000;
    let mut iters = 0_usize;
    for phase in 1..=2 {
        let cost = |j: usize| -> f64 {
            match (phase, j < n) {
                (1, true) | (2, false) => 0.0,
                (1, false) => 1.0,
                _ => t[j],
            }
        };
        let mut stall = 0_usize;
        loop {
            iters += 1;
            if iters > limit {
                return Err(LpError::Iterations);
            }
            let pi = bs.prices(&cost);
            // The most negative reduced cost, or the first one while the last pivots did not
            // move (Bland's rule ends a stall).
            let entering = if stall > STALL {
                (0..n).find(|&j| cost(j) - dot(&pi, row(j)) < -EPS)
            } else {
                let mut best: Option<(usize, f64)> = None;
                for j in 0..n {
                    let rc = cost(j) - dot(&pi, row(j));
                    if rc < -EPS && best.is_none_or(|(_, b)| rc < b) {
                        best = Some((j, rc));
                    }
                }
                best.map(|b| b.0)
            };
            let Some(q) = entering else {
                break;
            };
            let d = bs.direction(row(q));
            let mut leave: Option<(usize, f64)> = None;
            for i in 0..m {
                let artificial = bs.basic[i] >= n;
                let ratio = if phase == 2 && artificial && d[i].abs() > PIVOT {
                    // An artificial at level 0 stays at 0: it blocks at once, whatever the sign.
                    0.0
                } else if d[i] > PIVOT {
                    bs.xb[i] / d[i]
                } else {
                    continue;
                };
                let better = match leave {
                    None => true,
                    Some((r, best)) => {
                        ratio < best - 1e-12 || (ratio <= best + 1e-12 && bs.basic[i] < bs.basic[r])
                    }
                };
                if better {
                    leave = Some((i, ratio));
                }
            }
            let Some((r, step)) = leave else {
                return Err(LpError::Unbounded);
            };
            stall = if step < 1e-12 { stall + 1 } else { 0 };
            bs.pivot(r, q, &d);
        }
        if phase == 1 {
            let level: f64 = (0..m).filter(|&i| bs.basic[i] >= n).map(|i| bs.xb[i]).sum();
            if level > 1e-7 * (1.0 + c.iter().map(|v| v.abs()).sum::<f64>()) {
                return Err(LpError::Infeasible);
            }
            // Drive the artificials out of the basis where a row of `A` can take their place.
            for r in 0..m {
                if bs.basic[r] < n {
                    continue;
                }
                let found = (0..n).find_map(|j| {
                    if bs.basic.contains(&j) {
                        return None;
                    }
                    let d = bs.direction(row(j));
                    (d[r].abs() > 1e-7).then_some((j, d))
                });
                if let Some((j, d)) = found {
                    bs.pivot(r, j, &d);
                }
            }
        }
    }
    Ok(bs.prices(&|j: usize| if j < n { t[j] } else { 0.0 }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]
    use super::*;

    #[test]
    fn a_one_variable_program_is_the_least_row() {
        // max w s.t. w <= 3, w <= 5, -w <= 2.
        let w = max_below(&[1.0, 1.0, -1.0], &[3.0, 5.0, 2.0], 1, &[1.0]).unwrap();
        assert!((w[0] - 3.0).abs() < 1e-12, "{w:?}");
        let w = max_below(&[1.0, 1.0, -1.0], &[3.0, 5.0, 2.0], 1, &[-1.0]).unwrap();
        assert!((w[0] + 2.0).abs() < 1e-12, "{w:?}");
    }

    #[test]
    fn a_line_below_three_points_has_the_best_sum_of_heights() {
        // Rows (1, x) with the points (0, 1), (1, 0), (2, 3); the objective is the sum of the
        // three heights. A line through (0,1) and (1,0) gives 1 + 0 - 1 = 0; one through (1,0)
        // and (2,3) gives -3 + 0 + 3 = 0; one through (0,1) and (2,3) is above (1,0).
        let a = [1.0, 0.0, 1.0, 1.0, 1.0, 2.0];
        let t = [1.0, 0.0, 3.0];
        let w = max_below(&a, &t, 2, &[3.0, 3.0]).unwrap();
        for p in 0..3 {
            assert!(w[0] * a[2 * p] + w[1] * a[2 * p + 1] <= t[p] + 1e-9);
        }
        assert!((3.0 * w[0] + 3.0 * w[1]).abs() < 1e-9, "{w:?}");
    }

    fn solve3(m: [[f64; 3]; 3], r: [f64; 3]) -> Option<[f64; 3]> {
        let det = |m: &[[f64; 3]; 3]| {
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        let d = det(&m);
        if d.abs() < 1e-9 {
            return None;
        }
        let mut w = [0.0; 3];
        for (c, wc) in w.iter_mut().enumerate() {
            let mut mm = m;
            for i in 0..3 {
                mm[i][c] = r[i];
            }
            *wc = det(&mm) / d;
        }
        Some(w)
    }

    #[test]
    fn random_programs_equal_the_best_vertex() {
        let mut s = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1_u64 << 53) as f64
        };
        for _ in 0..60 {
            let n = 14;
            let mut a = Vec::new();
            let mut t = Vec::new();
            for _ in 0..n {
                a.extend([1.0, next() * 4.0, next() * 4.0]);
                t.push(next() * 10.0 + 1.0);
            }
            // The objective is the sum of the first four rows, so the program is bounded.
            let mut c = [0.0; 3];
            for p in 0..4 {
                for k in 0..3 {
                    c[k] += a[p * 3 + k];
                }
            }
            let got = max_below(&a, &t, 3, &c).unwrap();
            assert!((0..n).all(|p| dot(&a[p * 3..p * 3 + 3], &got) <= t[p] + 1e-7));
            let mut best = f64::NEG_INFINITY;
            for i in 0..n {
                for j in i + 1..n {
                    for k in j + 1..n {
                        let row = |p: usize| [a[p * 3], a[p * 3 + 1], a[p * 3 + 2]];
                        let Some(w) = solve3([row(i), row(j), row(k)], [t[i], t[j], t[k]]) else {
                            continue;
                        };
                        if (0..n).all(|p| dot(&a[p * 3..p * 3 + 3], &w) <= t[p] + 1e-9) {
                            best = best.max(dot(&c, &w));
                        }
                    }
                }
            }
            assert!(best.is_finite());
            assert!(
                (dot(&c, &got) - best).abs() < 1e-6 * (1.0 + best.abs()),
                "{} {best}",
                dot(&c, &got)
            );
        }
    }
}
