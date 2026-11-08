//! ABPlace: the macros left to place on an ellipse, one angle each (Re2MaP section II-C,
//! ReMaP section III-C).
//!
//! The ellipse is centred on the core with the semi-axes `a` and `b`. Each macro starts at the
//! angle of its prototype centre seen from the core centre (Re2MaP Eq. 2) and moves along the
//! ellipse to lower
//!
//! `sum_{i in U} sum_{j} A_ij dist(i, j) + lambda sum_{i != j in U} overlap(i, j)`
//!
//! (Re2MaP Eq. 3 and 4), where `U` are the macros left, `j` runs over all macros and the cell
//! clusters (the placed macros at their places, the clusters at their prototype centroids),
//! `dist` is Euclidean and `overlap` the area of the two boxes, with `|x|` smoothed to
//! `sqrt(x^2 + eps^2) - eps` and `eps = 1e-6`. Lengths are in microns.
//!
//! The papers minimise with automatic differentiation and do not name the optimiser; here it
//! is gradient descent in which the largest angle change of step `t` is `step (1 - t / steps)`
//! (ours). Serial and `O(steps |U| (macros + clusters))`: the macros of one design, small next
//! to the prototype.

/// Smoothing of the absolute value (Re2MaP section II-C3).
const EPS: f64 = 1e-6;

/// What ABPlace optimises over.
pub struct Problem<'a> {
    /// The macros left to place (indices of macros).
    pub left: &'a [usize],
    /// The centre of every macro relative to the core centre, in microns: the place of a
    /// placed macro; for a macro left, its prototype centre (only its angle is read).
    pub centre: &'a [[f64; 2]],
    /// The size of every macro with its keep-outs, in microns.
    pub size: &'a [[f64; 2]],
    /// The centroids of the cell clusters relative to the core centre, in microns.
    pub clusters: &'a [[f64; 2]],
    /// The normalised connections: macros by (macros + clusters), row-major.
    pub conn: &'a [f64],
    /// The semi-axes of the ellipse, in microns.
    pub axes: [f64; 2],
    /// The weight of the overlap.
    pub lambda: f64,
    /// The gradient steps.
    pub steps: usize,
    /// The largest angle change of the first step, in radians.
    pub step: f64,
}

fn sabs(x: f64) -> f64 {
    libm::sqrt(x * x + EPS * EPS) - EPS
}

fn dsabs(x: f64) -> f64 {
    x / libm::sqrt(x * x + EPS * EPS)
}

impl Problem<'_> {
    /// The angle of each macro left, from its prototype centre.
    #[must_use]
    pub fn start(&self) -> Vec<f64> {
        self.left
            .iter()
            .map(|&i| {
                let [x, y] = self.centre[i];
                // The polar angle of the centre (Re2MaP Eq. 2).
                libm::atan2(y, x)
            })
            .collect()
    }

    /// The point of angle `t` on the ellipse.
    #[must_use]
    pub fn point(&self, t: f64) -> [f64; 2] {
        [self.axes[0] * libm::cos(t), self.axes[1] * libm::sin(t)]
    }

    /// The cost at the angles `theta` of the macros left, and its gradient.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "the two terms of the cost and their gradient"
    )]
    pub fn cost(&self, theta: &[f64]) -> (f64, Vec<f64>) {
        let n = self.centre.len();
        let cols = n + self.clusters.len();
        let mut pos: Vec<[f64; 2]> = self.centre.to_vec();
        let mut slot = vec![usize::MAX; n];
        for (k, &i) in self.left.iter().enumerate() {
            pos[i] = self.point(theta[k]);
            slot[i] = k;
        }
        // d pos / d theta of each macro left.
        let dp: Vec<[f64; 2]> = theta
            .iter()
            .map(|&t| [-self.axes[0] * libm::sin(t), self.axes[1] * libm::cos(t)])
            .collect();
        let mut f = 0.0;
        let mut g = vec![0.0; theta.len()];
        for (k, &i) in self.left.iter().enumerate() {
            for j in 0..cols {
                let a = self.conn[i * cols + j];
                if a == 0.0 || j == i {
                    continue;
                }
                let q = if j < n { pos[j] } else { self.clusters[j - n] };
                let (dx, dy) = (pos[i][0] - q[0], pos[i][1] - q[1]);
                let d = libm::sqrt(dx * dx + dy * dy + EPS * EPS);
                f += a * d;
                let (gx, gy) = (a * dx / d, a * dy / d);
                g[k] += gx * dp[k][0] + gy * dp[k][1];
                if j < n && slot[j] != usize::MAX {
                    let kj = slot[j];
                    g[kj] -= gx * dp[kj][0] + gy * dp[kj][1];
                }
            }
        }
        for (k, &i) in self.left.iter().enumerate() {
            for (kj, &j) in self.left.iter().enumerate() {
                if kj == k {
                    continue;
                }
                let (dx, dy) = (pos[i][0] - pos[j][0], pos[i][1] - pos[j][1]);
                let ox = f64::midpoint(self.size[i][0], self.size[j][0]) - sabs(dx);
                let oy = f64::midpoint(self.size[i][1], self.size[j][1]) - sabs(dy);
                if ox <= 0.0 || oy <= 0.0 {
                    continue;
                }
                f += self.lambda * ox * oy;
                // d/dpos_i of ox * oy; pos_j gets the opposite.
                let gx = -self.lambda * oy * dsabs(dx);
                let gy = -self.lambda * ox * dsabs(dy);
                g[k] += gx * dp[k][0] + gy * dp[k][1];
                g[kj] -= gx * dp[kj][0] + gy * dp[kj][1];
            }
        }
        (f, g)
    }

    /// The angles after the gradient steps, from [`Problem::start`].
    #[must_use]
    pub fn solve(&self) -> Vec<f64> {
        let mut theta = self.start();
        #[allow(clippy::cast_precision_loss, reason = "a step count")]
        let steps = self.steps as f64;
        for t in 0..self.steps {
            let (_, g) = self.cost(&theta);
            let top = g.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            if top == 0.0 || !top.is_finite() {
                break;
            }
            #[allow(clippy::cast_precision_loss, reason = "a step count")]
            let eta = self.step * (1.0 - t as f64 / steps);
            for (th, gk) in theta.iter_mut().zip(&g) {
                *th -= eta * gk / top;
            }
        }
        theta
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, reason = "exact hand values")]

    use super::*;

    /// The gradient matches the change of the cost over a small angle step.
    #[test]
    fn the_gradient_is_the_slope_of_the_cost() {
        let centre = [[30.0, 5.0], [-20.0, 10.0], [0.0, -40.0]];
        let size = [[30.0, 10.0], [25.0, 12.0], [10.0, 10.0]];
        let clusters = [[5.0, 5.0], [-15.0, -10.0]];
        let conn = [
            0.0, 0.5, 0.2, 1.0, 0.1, //
            0.5, 0.0, 0.0, 0.3, 0.7, //
            0.2, 0.0, 0.0, 0.0, 0.4,
        ];
        let p = Problem {
            left: &[0, 1],
            centre: &centre,
            size: &size,
            clusters: &clusters,
            conn: &conn,
            axes: [40.0, 25.0],
            lambda: 0.02,
            steps: 50,
            step: 0.05,
        };
        let theta = [0.3, 2.9];
        let (f, g) = p.cost(&theta);
        for k in 0..2 {
            let h = 1e-6;
            let mut t2 = theta;
            t2[k] += h;
            let (f2, _) = p.cost(&t2);
            let num = (f2 - f) / h;
            assert!(
                (num - g[k]).abs() < 1e-3 * (1.0 + g[k].abs()),
                "{k}: {num} against {}",
                g[k]
            );
        }
        // The steps lower the cost.
        let end = p.solve();
        assert!(p.cost(&end).0 < p.cost(&p.start()).0);
    }

    /// Two macros of one place on the ellipse and no connection: the overlap term pushes them
    /// apart along the ellipse; without it they stay.
    #[test]
    fn overlap_spreads_macros_and_lambda_zero_keeps_them() {
        let centre = [[10.0, 1.0], [10.0, -1.0]];
        let size = [[8.0, 8.0], [8.0, 8.0]];
        let conn = [0.0; 4];
        let mut p = Problem {
            left: &[0, 1],
            centre: &centre,
            size: &size,
            clusters: &[],
            conn: &conn,
            axes: [20.0, 20.0],
            lambda: 1.0,
            steps: 100,
            step: 0.05,
        };
        let a = p.solve();
        let pa = (p.point(a[0]), p.point(a[1]));
        let gap = (pa.0[1] - pa.1[1]).abs();
        assert!(gap >= 7.9, "{gap}");
        p.lambda = 0.0;
        assert_eq!(p.solve(), p.start());
    }
}
