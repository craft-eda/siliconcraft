//! Least squares fits of the SRAM model, with in-sample and leave-one-out errors.
//!
//! Each quantity has a list of candidate forms. The fit takes, among the candidates with at
//! most the allowed number of terms, the one with the smallest leave-one-out error: with seven
//! points, a form that only wins in sample overfits. Errors are relative, in percent.

use super::data::Point;

/// A term of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Term {
    /// The constant 1.
    One,
    /// Stored bits.
    Bits,
    /// Bits per word.
    Width,
    /// Words.
    Words,
    /// Array rows.
    Rows,
    /// Array columns.
    Cols,
    /// Rows plus columns.
    RowsPlusCols,
    /// Array rows times columns.
    Cells,
    /// `log2(words)`.
    Log2Words,
    /// `log2(bits per word)`.
    Log2Width,
    /// `log2(rows)`.
    Log2Rows,
    /// `log2(columns)`.
    Log2Cols,
    /// `log2(stored bits)`.
    Log2Bits,
}

impl Term {
    /// The value of the term at a point.
    #[must_use]
    pub fn eval(self, p: &Point) -> f64 {
        match self {
            Term::One => 1.0,
            Term::Bits => p.total_bits(),
            Term::Width => f64::from(p.bits),
            Term::Words => f64::from(p.words),
            Term::Rows => p.rows(),
            Term::Cols => p.cols(),
            Term::RowsPlusCols => p.rows() + p.cols(),
            Term::Cells => p.rows() * p.cols(),
            Term::Log2Words => f64::from(p.words).log2(),
            Term::Log2Width => f64::from(p.bits).log2(),
            Term::Log2Rows => p.rows().log2(),
            Term::Log2Cols => p.cols().log2(),
            Term::Log2Bits => p.total_bits().log2(),
        }
    }

    /// A short name for tables.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Term::One => "1",
            Term::Bits => "bits",
            Term::Width => "width",
            Term::Words => "words",
            Term::Rows => "rows",
            Term::Cols => "cols",
            Term::RowsPlusCols => "rows+cols",
            Term::Cells => "rows*cols",
            Term::Log2Words => "log2(words)",
            Term::Log2Width => "log2(width)",
            Term::Log2Rows => "log2(rows)",
            Term::Log2Cols => "log2(cols)",
            Term::Log2Bits => "log2(bits)",
        }
    }
}

/// A quantity that is fitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantity {
    /// Liberty area.
    Area,
    /// LEF height.
    Height,
    /// Clock to output.
    Tcq,
    /// Cell leakage.
    Leakage,
}

impl Quantity {
    /// The value at a point.
    #[must_use]
    pub fn value(self, p: &Point) -> f64 {
        match self {
            Quantity::Area => p.area_um2,
            Quantity::Height => p.height_um,
            Quantity::Tcq => p.tcq_ns,
            Quantity::Leakage => p.leakage_mw,
        }
    }

    /// The name used in the profile.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Quantity::Area => "area",
            Quantity::Height => "height",
            Quantity::Tcq => "clock_to_q",
            Quantity::Leakage => "leakage",
        }
    }

    /// The most terms of the chosen form, and the candidate forms.
    #[must_use]
    pub fn candidates(self) -> (usize, Vec<Vec<Term>>) {
        use Term::{
            Bits, Cells, Cols, Log2Bits, Log2Cols, Log2Rows, Log2Width, Log2Words, One, Rows,
            RowsPlusCols, Width, Words,
        };
        match self {
            Quantity::Area => (
                2,
                vec![
                    vec![Bits],
                    vec![Bits, One],
                    vec![Bits, Width],
                    vec![Bits, Words],
                    vec![Bits, Rows],
                    vec![Bits, Cols],
                    vec![Bits, RowsPlusCols],
                    vec![Cells, Rows],
                    vec![Cells, RowsPlusCols],
                    vec![Bits, Width, Rows],
                    vec![Cells, Rows, Cols],
                ],
            ),
            Quantity::Height => (
                2,
                vec![
                    vec![Rows],
                    vec![Rows, One],
                    vec![Rows, Cols],
                    vec![Rows, Cols, One],
                ],
            ),
            Quantity::Tcq => (
                3,
                vec![
                    vec![Log2Bits, One],
                    vec![Log2Words, Log2Width, One],
                    vec![Log2Rows, Log2Cols, One],
                    vec![Log2Rows, Log2Width, One],
                ],
            ),
            Quantity::Leakage => (
                2,
                vec![
                    vec![Bits],
                    vec![Bits, One],
                    vec![Bits, Width],
                    vec![Cells, Cols],
                ],
            ),
        }
    }
}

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

/// Least squares coefficients of `terms` for `q` on `points`: the normal equations on columns
/// scaled to unit largest value, so the matrix is well conditioned.
#[must_use]
pub fn lstsq(points: &[Point], q: Quantity, terms: &[Term]) -> Option<Vec<f64>> {
    let n = terms.len();
    let rows: Vec<Vec<f64>> = points
        .iter()
        .map(|p| terms.iter().map(|t| t.eval(p)).collect())
        .collect();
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
    for (r, p) in rows.iter().zip(points) {
        let y = q.value(p);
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

/// The value of a fitted form at a point.
#[must_use]
pub fn predict(terms: &[Term], coef: &[f64], p: &Point) -> f64 {
    terms.iter().zip(coef).map(|(t, c)| t.eval(p) * c).sum()
}

/// A fitted form with its errors.
#[derive(Clone, Debug)]
pub struct Fitted {
    /// The terms.
    pub terms: Vec<Term>,
    /// The coefficients.
    pub coef: Vec<f64>,
    /// Relative error in percent of each point, on the full fit.
    pub in_sample: Vec<f64>,
    /// Relative error in percent of each point, predicted by the fit without it.
    pub loo: Vec<f64>,
}

impl Fitted {
    /// Largest absolute in-sample error.
    #[must_use]
    pub fn in_sample_max(&self) -> f64 {
        self.in_sample.iter().fold(0.0, |m, e| m.max(e.abs()))
    }

    /// Largest absolute leave-one-out error.
    #[must_use]
    pub fn loo_max(&self) -> f64 {
        self.loo.iter().fold(0.0, |m, e| m.max(e.abs()))
    }

    /// The model in words, such as `0.5 * bits + 3 * width`.
    #[must_use]
    pub fn describe(&self) -> String {
        self.terms
            .iter()
            .zip(&self.coef)
            .map(|(t, c)| format!("{c:.6e} * {}", t.name()))
            .collect::<Vec<_>>()
            .join(" + ")
    }
}

/// Fits one form. `None` if the system is singular, or leaves a point out so that it is.
#[must_use]
pub fn fit(points: &[Point], q: Quantity, terms: &[Term]) -> Option<Fitted> {
    let coef = lstsq(points, q, terms)?;
    let rel = |pred: f64, p: &Point| 100.0 * (pred - q.value(p)) / q.value(p);
    let in_sample = points
        .iter()
        .map(|p| rel(predict(terms, &coef, p), p))
        .collect();
    let mut loo = Vec::with_capacity(points.len());
    for i in 0..points.len() {
        let rest: Vec<Point> = points
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, p)| p.clone())
            .collect();
        let c = lstsq(&rest, q, terms)?;
        loo.push(rel(predict(terms, &c, &points[i]), &points[i]));
    }
    Some(Fitted {
        terms: terms.to_vec(),
        coef,
        in_sample,
        loo,
    })
}

/// Every candidate of a quantity with its fit, in candidate order.
#[must_use]
pub fn all(points: &[Point], q: Quantity) -> Vec<Option<Fitted>> {
    q.candidates()
        .1
        .iter()
        .map(|terms| fit(points, q, terms))
        .collect()
}

/// The chosen form: the candidate with at most the allowed terms and the smallest
/// leave-one-out error (the first on a tie).
#[must_use]
pub fn choose(points: &[Point], q: Quantity) -> Option<Fitted> {
    let (max_terms, _) = q.candidates();
    all(points, q)
        .into_iter()
        .flatten()
        .filter(|f| f.terms.len() <= max_terms)
        .min_by(|a, b| a.loo_max().total_cmp(&b.loo_max()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(words: u32, bits: u32, mux: u32, tcq: f64) -> Point {
        Point {
            name: format!("{words}x{bits}"),
            words,
            bits,
            mux,
            width_um: 0.0,
            height_um: 0.0,
            area_um2: 10.0 * f64::from(words) * f64::from(bits) + 7.0 * f64::from(bits),
            tcq_ns: tcq,
            leakage_mw: 0.0,
        }
    }

    #[test]
    fn an_exact_model_is_recovered_with_zero_error() {
        let pts = [
            pt(64, 8, 1, 0.3),
            pt(128, 16, 2, 0.3),
            pt(256, 32, 2, 0.3),
            pt(512, 8, 4, 0.3),
            pt(1024, 64, 8, 0.3),
        ];
        let f = fit(&pts, Quantity::Area, &[Term::Bits, Term::Width]).unwrap();
        assert!((f.coef[0] - 10.0).abs() < 1e-6, "{:?}", f.coef);
        assert!((f.coef[1] - 7.0).abs() < 1e-6, "{:?}", f.coef);
        assert!(f.in_sample_max() < 1e-6);
        assert!(f.loo_max() < 1e-6);
    }

    #[test]
    fn a_wrong_form_shows_its_error() {
        let pts = [
            pt(64, 8, 1, 0.3),
            pt(128, 16, 2, 0.3),
            pt(256, 32, 2, 0.3),
            pt(512, 8, 4, 0.3),
        ];
        let f = fit(&pts, Quantity::Area, &[Term::Words]).unwrap();
        assert!(f.in_sample_max() > 1.0, "{}", f.in_sample_max());
        assert!(f.loo_max() > 1.0, "{}", f.loo_max());
    }

    #[test]
    fn a_singular_system_is_none() {
        // Both terms are the same column.
        let pts = [pt(64, 8, 1, 0.3), pt(128, 16, 2, 0.3), pt(256, 32, 2, 0.3)];
        assert!(fit(&pts, Quantity::Area, &[Term::Bits, Term::Bits]).is_none());
    }

    #[test]
    fn choose_takes_the_smallest_leave_one_out_error() {
        let pts = [
            pt(64, 8, 1, 0.3),
            pt(128, 16, 2, 0.3),
            pt(256, 32, 2, 0.3),
            pt(512, 8, 4, 0.3),
            pt(1024, 64, 8, 0.3),
        ];
        let best = choose(&pts, Quantity::Area).unwrap();
        assert_eq!(best.terms, [Term::Bits, Term::Width]);
    }
}
