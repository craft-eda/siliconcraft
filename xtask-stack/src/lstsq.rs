//! Linear least squares: the normal equations on columns scaled to unit largest value, solved by
//! Gaussian elimination with partial pivoting. Shared by the fits of the helpers (`sram`,
//! `wire-rc-fit`).

/// Solves `a x = b` by Gaussian elimination with partial pivoting. `None` if singular.
#[allow(clippy::many_single_char_names, reason = "matrix indices and rows")]
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for r in col + 1..n {
            let f = a[r][col] / a[col][col];
            let pivot_row = a[col].clone();
            for (x, p) in a[r].iter_mut().zip(&pivot_row).skip(col) {
                *x -= f * p;
            }
            let v = b[col];
            b[r] -= f * v;
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let s: f64 = (r + 1..n).map(|c| a[r][c] * x[c]).sum();
        x[r] = (b[r] - s) / a[r][r];
    }
    Some(x)
}

/// The coefficients `x` that minimise the sum of `(rows[k] . x - y[k])^2`: the normal equations
/// on columns scaled to unit largest value, so the matrix is well conditioned. `None` when the
/// system is singular (a column of zeros, or two columns that are proportional).
#[must_use]
pub fn lstsq(rows: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let n = rows.first().map_or(0, Vec::len);
    let scale: Vec<f64> = (0..n)
        .map(|c| {
            rows.iter()
                .map(|r| r[c].abs())
                .fold(0.0_f64, f64::max)
                .max(f64::MIN_POSITIVE)
        })
        .collect();
    let mut ata = vec![vec![0.0; n]; n];
    let mut atb = vec![0.0; n];
    for (r, &y) in rows.iter().zip(y) {
        for i in 0..n {
            atb[i] += r[i] / scale[i] * y;
            for j in 0..n {
                ata[i][j] += r[i] / scale[i] * r[j] / scale[j];
            }
        }
    }
    let x = solve(ata, atb)?;
    Some(x.iter().zip(&scale).map(|(x, s)| x / s).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_line_is_found_and_a_singular_system_is_none() {
        // y = 2 a + 3 b on points that are not on one line.
        let rows = vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![2.0, 5.0]];
        let y = [2.0, 3.0, 19.0];
        let x = lstsq(&rows, &y).unwrap();
        assert!(
            (x[0] - 2.0).abs() < 1e-12 && (x[1] - 3.0).abs() < 1e-12,
            "{x:?}"
        );
        let flat = vec![vec![1.0, 2.0], vec![2.0, 4.0]];
        assert!(lstsq(&flat, &[1.0, 2.0]).is_none());
    }
}
