//! The statistics of the correlation: rank correlation, median and percentiles, and the
//! matching of two endpoint lists by name.
//!
//! The rank correlation is Spearman's rho: the Pearson correlation of the ranks of the two
//! samples, where tied values share the average of the ranks they span. The original paper is
//! not held, so the statistic is described here and not cited. It is a few lines, so no crate
//! is taken for it (`statrs` ranks with average ties but has no correlation of ranks).

use std::collections::BTreeMap;

/// The ranks of `v` from 1, tied values getting the average of the ranks they span. NaN is
/// not allowed (the caller filters it).
pub fn ranks(v: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..v.len()).collect();
    order.sort_by(|&a, &b| v[a].total_cmp(&v[b]).then(a.cmp(&b)));
    let mut out = vec![0.0; v.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && v[order[j + 1]].total_cmp(&v[order[i]]).is_eq() {
            j += 1;
        }
        // Ranks i+1 ..= j+1 share their mean.
        #[allow(clippy::cast_precision_loss, reason = "ranks are small integers")]
        let r = (i + j) as f64 / 2.0 + 1.0;
        for &k in &order[i..=j] {
            out[k] = r;
        }
        i = j + 1;
    }
    out
}

/// The Pearson correlation of `x` and `y`; `None` for fewer than two pairs or a sample without
/// spread.
pub fn pearson(x: &[f64], y: &[f64]) -> Option<f64> {
    if x.len() != y.len() || x.len() < 2 {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "sample sizes are small")]
    let n = x.len() as f64;
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        let (dx, dy) = (a - mx, b - my);
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    if sxx == 0.0 || syy == 0.0 {
        return None;
    }
    Some(sxy / (sxx * syy).sqrt())
}

/// Spearman's rho of `x` and `y`: the Pearson correlation of their average ranks.
pub fn spearman(x: &[f64], y: &[f64]) -> Option<f64> {
    pearson(&ranks(x), &ranks(y))
}

/// The value at quantile `q` (0 to 1) of `v` by the nearest rank: the `ceil(q n)`-th smallest
/// value, the smallest for `q = 0`. `None` for an empty sample.
pub fn quantile(v: &[f64], q: f64) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a rank within the sample"
    )]
    let k = ((q * s.len() as f64).ceil() as usize).clamp(1, s.len());
    Some(s[k - 1])
}

/// The median: the mean of the two middle values of an even sample.
pub fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.len() / 2;
    Some(if s.len() % 2 == 1 {
        s[m]
    } else {
        f64::midpoint(s[m - 1], s[m])
    })
}

/// Two lists of values by name, joined.
#[derive(Debug, Default, PartialEq)]
pub struct Matched {
    /// The names in both lists with the value of each, in name order.
    pub pairs: Vec<(String, f64, f64)>,
    /// The names only the first list has.
    pub only_a: Vec<String>,
    /// The names only the second list has.
    pub only_b: Vec<String>,
}

impl Matched {
    /// The values of the pairs, first and second list.
    pub fn columns(&self) -> (Vec<f64>, Vec<f64>) {
        self.pairs.iter().map(|(_, a, b)| (*a, *b)).unzip()
    }

    /// The absolute differences of the pairs.
    pub fn abs_errors(&self) -> Vec<f64> {
        self.pairs.iter().map(|(_, a, b)| (a - b).abs()).collect()
    }
}

/// Joins `a` and `b` by name and lists the names that only one of them has.
pub fn match_by_name(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>) -> Matched {
    let mut m = Matched::default();
    for (k, va) in a {
        match b.get(k) {
            Some(vb) => m.pairs.push((k.clone(), *va, *vb)),
            None => m.only_a.push(k.clone()),
        }
    }
    m.only_b = b.keys().filter(|k| !a.contains_key(*k)).cloned().collect();
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spearman_hand_values() {
        // Ties share the average rank: x ranks (1, 2.5, 2.5, 4), y ranks (1, 3, 2, 4). The
        // centred ranks give sums 4.5 (xy), 4.5 (xx) and 5 (yy): rho = 4.5 / sqrt(22.5).
        let x = [1.0, 2.0, 2.0, 3.0];
        let y = [10.0, 30.0, 20.0, 40.0];
        assert_eq!(ranks(&x), [1.0, 2.5, 2.5, 4.0]);
        assert_eq!(ranks(&y), [1.0, 3.0, 2.0, 4.0]);
        let rho = spearman(&x, &y).unwrap();
        assert!((rho - 0.9_f64.sqrt()).abs() < 1e-15, "{rho}");
        // Ranks only: any monotone map gives 1, a reversed one -1.
        let z = [-5.0, 0.0, 7.0, 1e9];
        assert!((spearman(&z, &[1.0, 2.0, 3.0, 4.0]).unwrap() - 1.0).abs() < 1e-15);
        assert!((spearman(&z, &[4.0, 3.0, 2.0, 1.0]).unwrap() + 1.0).abs() < 1e-15);
        // Three tied values at the top: ranks 2, 3 and 4 average to 3.
        assert_eq!(ranks(&[0.0, 5.0, 5.0, 5.0]), [1.0, 3.0, 3.0, 3.0]);
        // No spread or too few pairs: no value.
        assert_eq!(spearman(&[1.0, 1.0], &[1.0, 2.0]), None);
        assert_eq!(spearman(&[1.0], &[1.0]), None);
    }

    #[test]
    fn median_and_quantiles_by_nearest_rank() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        let v: Vec<f64> = (1..=200).map(f64::from).collect();
        assert_eq!(quantile(&v, 0.99), Some(198.0));
        assert_eq!(quantile(&v, 1.0), Some(200.0));
        assert_eq!(quantile(&v, 0.0), Some(1.0));
        assert_eq!(quantile(&[], 0.5), None);
    }

    #[test]
    fn endpoint_matching_by_name_reports_unmatched() {
        let a: BTreeMap<String, f64> = [("r1/D", 1.0), ("r2/D", 2.0), ("out", 3.0)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let b: BTreeMap<String, f64> = [("r2/D", 2.5), ("out", 2.0), ("r9/D", 0.0)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        let m = match_by_name(&a, &b);
        assert_eq!(
            m.pairs,
            [("out".to_owned(), 3.0, 2.0), ("r2/D".to_owned(), 2.0, 2.5)]
        );
        assert_eq!(m.only_a, ["r1/D"]);
        assert_eq!(m.only_b, ["r9/D"]);
        assert_eq!(m.abs_errors(), [1.0, 0.5]);
        assert_eq!(m.columns(), (vec![3.0, 2.0], vec![2.0, 2.5]));
    }
}
