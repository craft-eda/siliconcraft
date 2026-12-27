//! The lookup of a Liberty table: bilinear inside, linear extrapolation outside.
//!
//! One definition for every reader of a table (the timer, the power report, the mapper). The
//! Liberty User Guide Vol. 1 R-2020.09 (p244) says that the interpolation and extrapolation
//! mechanism is linear. Inside an axis the value is interpolated between the two neighbouring
//! points, outside it the line through the two edge points continues, and the result is never
//! clipped to the table. Two axes apply the rule one after the other. A grid point gives its
//! stored value bit for bit.

use super::model::{Table, TableVar};

impl Table {
    /// The value of the table where `value` gives the argument of each axis variable.
    ///
    /// - A constant table returns its value.
    /// - A one-point axis is flat along it.
    /// - A missing variable is never asked for.
    /// - `value` returns NaN for a variable it does not expect, so a table kind mismatch shows
    ///   as NaN and never as a plausible number.
    #[must_use]
    pub fn at(&self, value: impl Fn(TableVar) -> f64) -> f64 {
        let x1 = self.var_1.map_or(0.0, &value);
        let x2 = self.var_2.map_or(0.0, &value);
        lookup_grid(&self.index_1, &self.index_2, &self.values, x1, x2)
    }
}

/// The value at `(x1, x2)` on the axes `a1` and `a2` with the row-major `vals`. An empty `a1`
/// is a constant table. A non-finite argument gives a non-finite result.
#[must_use]
#[inline]
pub fn lookup_grid(a1: &[f64], a2: &[f64], vals: &[f64], x1: f64, x2: f64) -> f64 {
    let n1 = a1.len();
    let n2 = a2.len().max(1);
    if n1 == 0 {
        // A constant table.
        return vals[0];
    }
    let (r0, r1, w1) = segment(a1, x1);
    let (c0, c1, w2) = segment(a2, x2);
    let at = |r: usize, c: usize| vals[r * n2 + c];
    let lo = lerp(at(r0, c0), at(r0, c1), w2);
    if r0 == r1 {
        return lo;
    }
    let hi = lerp(at(r1, c0), at(r1, c1), w2);
    lerp(lo, hi, w1)
}

/// The two points of `axis` that carry `x` and the weight of the second one. A one-point axis
/// gives the point twice with weight 0. An empty axis (the unused second axis of a one-axis
/// table) behaves like a one-point axis.
#[inline]
fn segment(axis: &[f64], x: f64) -> (usize, usize, f64) {
    let n = axis.len();
    if n < 2 {
        return (0, 0, 0.0);
    }
    let above = axis.partition_point(|a| *a <= x);
    let i = above.saturating_sub(1).min(n - 2);
    (i, i + 1, (x - axis[i]) / (axis[i + 1] - axis[i]))
}

/// `a * (1 - w) + b * w`, except that it returns `a` for `w = 0` and `b` for `w = 1`
/// exactly, so a grid point gives its stored value bit for bit.
#[allow(
    clippy::float_cmp,
    reason = "the exact weights 0 and 1 return a grid value bit for bit"
)]
#[inline]
fn lerp(a: f64, b: f64, w: f64) -> f64 {
    if w == 0.0 {
        a
    } else if w == 1.0 {
        b
    } else {
        a * (1.0 - w) + b * w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_interpolates_inside_and_extrapolates_outside() {
        let t = Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: vec![10.0, 20.0],
            var_2: Some(TableVar::LoadFf),
            index_2: vec![1.0, 3.0],
            values: vec![100.0, 200.0, 300.0, 400.0],
        };
        let at = |s: f64, l: f64| {
            t.at(|v| match v {
                TableVar::LoadFf => l,
                _ => s,
            })
        };
        assert_eq!(at(10.0, 1.0).to_bits(), 100.0f64.to_bits());
        assert_eq!(at(20.0, 3.0).to_bits(), 400.0f64.to_bits());
        assert!((at(15.0, 2.0) - 250.0).abs() < 1e-9);
        // The plane 100 + 20 * (s - 10) + 50 * (l - 1) goes on past the edge, no clip.
        assert!((at(30.0, 1.0) - 500.0).abs() < 1e-9);
        assert!((at(10.0, 5.0) - 300.0).abs() < 1e-9);
        assert!((at(0.0, 0.0) + 150.0).abs() < 1e-9);
        let c = Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![7.0],
        };
        assert_eq!(c.at(|_| 1.0).to_bits(), 7.0f64.to_bits());
    }
}
