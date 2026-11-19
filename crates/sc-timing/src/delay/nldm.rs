//! Table lookup: bilinear inside, linear extrapolation outside.
//!
//! The Liberty User Guide Vol. 1 R-2020.09 (p244) says, about the tables of the transition
//! degradation, that any linear function "can be represented with four table points" because
//! the interpolation and extrapolation mechanism is linear. This module applies that linear
//! rule to every table: inside an axis the value is interpolated linearly between the two
//! neighbouring points, outside it the line through the two edge points continues, and the
//! result is never clipped to the table. Two axes apply this one axis after the other, which is
//! bilinear interpolation inside the grid. The two-axis form is our reading of the passage.

use sc_db::library::TableVar;

use super::packed::{ArcRec, PackedLib, TableRef};
use super::{ArcOut, DelayCalc};
use crate::types::Rf;

/// The value of `t` at `(x1, x2)`, where `x1` is on the first axis of the table and `x2` on the
/// second.
///
/// - A constant table returns its value.
/// - A one-point axis is flat along it.
/// - A point outside an axis uses the edge cell of that axis with an interpolation weight
///   outside `[0, 1]`: linear extrapolation, never a clip.
/// - A grid point returns the stored value bit for bit.
///
/// `data` is the data array of the [`PackedLib`] that made `t`. A
/// non-finite `x1` or `x2` gives a non-finite result.
#[must_use]
pub fn lookup(t: &TableRef, data: &[f64], x1: f64, x2: f64) -> f64 {
    let a1 = &data[t.i1.start as usize..t.i1.end as usize];
    let a2 = &data[t.i2.start as usize..t.i2.end as usize];
    let n1 = a1.len();
    let n2 = a2.len().max(1);
    let vals = &data[t.v as usize..t.v as usize + n1.max(1) * n2];
    grid(a1, a2, vals, x1, x2)
}

/// The value of a table of the compiled library at the argument of each axis variable, by the
/// rule of [`lookup`]. `value` must return NaN for a variable it does not expect.
#[must_use]
pub fn lookup_table(t: &sc_db::library::Table, value: impl Fn(TableVar) -> f64) -> f64 {
    let x1 = t.var_1.map_or(0.0, &value);
    let x2 = t.var_2.map_or(0.0, &value);
    grid(&t.index_1, &t.index_2, &t.values, x1, x2)
}

/// The interpolation of [`lookup`] on the axes `a1` and `a2` and the row-major values.
fn grid(a1: &[f64], a2: &[f64], vals: &[f64], x1: f64, x2: f64) -> f64 {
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

/// The value of `t` where `value` gives the argument of each axis variable.
///
/// Axis meaning comes from [`TableVar`], so a table with the load on the first axis and one with
/// the slew on the first axis give the same value for the same arguments. A missing second
/// variable is never asked for. `value` must return NaN for a variable it does not expect, so
/// that a table kind mismatch shows as NaN and never as a plausible number; the packed library
/// refuses such tables when it is built.
#[must_use]
pub fn lookup_vars(t: &TableRef, data: &[f64], value: impl Fn(TableVar) -> f64) -> f64 {
    let x1 = t.var1.map_or(0.0, &value);
    let x2 = t.var2.map_or(0.0, &value);
    lookup(t, data, x1, x2)
}

/// The delay calculator of correlate mode: the tables of the library.
#[derive(Clone, Copy, Debug)]
pub struct Correlate;

impl DelayCalc for Correlate {
    fn arc(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut> {
        table_arc(lib, a, in_slew, load_ff, out)
    }

    fn check(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        data_slew: f64,
        clk_slew: f64,
        data: Rf,
    ) -> Option<f64> {
        check(lib, a, data_slew, clk_slew, data)
    }
}

/// The arguments of a delay or transition table: the input slew and the load. Any other
/// variable gives NaN (see [`lookup_vars`]).
pub(super) fn delay_args(in_slew: f64, load_ff: f64) -> impl Fn(TableVar) -> f64 {
    move |v| match v {
        TableVar::InputSlewPs => in_slew,
        TableVar::LoadFf => load_ff,
        TableVar::RelatedSlewPs | TableVar::ConstrainedSlewPs => f64::NAN,
    }
}

/// The delay and slew of arc `a` for output edge `out` from its tables, or `None` when the arc
/// has no delay or no transition table for that edge. Both modes use this for an arc without a
/// fit.
#[must_use]
pub fn table_arc(
    lib: &PackedLib,
    a: &ArcRec,
    in_slew: f64,
    load_ff: f64,
    out: Rf,
) -> Option<ArcOut> {
    if let Some(delay) = a.unit_ps {
        return Some(ArcOut {
            delay,
            slew: 0.0,
            clamped: false,
            gain_clamped: false,
        });
    }
    let args = delay_args(in_slew, load_ff);
    let delay = lookup_vars(a.delay[out.idx()].as_ref()?, &lib.data, &args);
    let slew = lookup_vars(a.slew[out.idx()].as_ref()?, &lib.data, &args);
    let r = super::finish(ArcOut {
        delay,
        slew,
        clamped: false,
        gain_clamped: false,
    });
    Some(r)
}

/// The constraint of `a` for a data edge `data` on the constrained pin, or `None` when the arc
/// has no constraint table for that edge.
///
/// The constrained-pin transition axis takes `data_slew`, the related-pin transition axis takes
/// `clk_slew`. The packed library refuses other variables in a constraint table. Both delay
/// modes read the table, since constraints are not fitted.
#[must_use]
pub fn check(lib: &PackedLib, a: &ArcRec, data_slew: f64, clk_slew: f64, data: Rf) -> Option<f64> {
    let t = a.constraint[data.idx()].as_ref()?;
    Some(lookup_vars(t, &lib.data, |v| match v {
        TableVar::RelatedSlewPs => clk_slew,
        TableVar::ConstrainedSlewPs => data_slew,
        TableVar::InputSlewPs | TableVar::LoadFf => f64::NAN,
    }))
}

/// The two points of `axis` that carry `x` and the weight of the second one. A one-point axis
/// gives the point twice with weight 0. An empty axis (the unused second axis of a one-axis
/// table) behaves like a one-point axis.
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
#[allow(clippy::cast_possible_truncation, reason = "test tables are tiny")]
mod tests {
    use super::*;

    /// A table on `a1` x `a2` with row-major `vals`; the data array is axes then values.
    fn table(
        v1: Option<TableVar>,
        a1: &[f64],
        v2: Option<TableVar>,
        a2: &[f64],
        vals: &[f64],
    ) -> (TableRef, Vec<f64>) {
        let mut data = Vec::new();
        let s1 = data.len() as u32;
        data.extend_from_slice(a1);
        let s2 = data.len() as u32;
        data.extend_from_slice(a2);
        let v = data.len() as u32;
        data.extend_from_slice(vals);
        let t = TableRef {
            var1: v1,
            var2: v2,
            i1: s1..s1 + a1.len() as u32,
            i2: s2..s2 + a2.len() as u32,
            v,
        };
        (t, data)
    }

    const S: Option<TableVar> = Some(TableVar::InputSlewPs);
    const L: Option<TableVar> = Some(TableVar::LoadFf);

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs().max(1.0)
    }

    #[test]
    fn bilinear_inside_matches_hand_value() {
        // Axes [1, 2] x [2, 3], values [[1, 2], [3, 6]]. At (1.5, 2.5) both weights are 0.5:
        // row 0 gives 1.5, row 1 gives 4.5, the mean is 3.
        let (t, d) = table(S, &[1.0, 2.0], L, &[2.0, 3.0], &[1.0, 2.0, 3.0, 6.0]);
        assert!(near(lookup(&t, &d, 1.5, 2.5), 3.0));
        // Off centre: weights 0.25 along the first axis and 0.75 along the second.
        // Row 0: 1 + 0.75 = 1.75. Row 1: 3 + 0.75 * 3 = 5.25. Result 1.75 + 0.25 * 3.5 = 2.625.
        assert!(near(lookup(&t, &d, 1.25, 2.75), 2.625));
    }

    #[test]
    fn extrapolates_linearly_never_clips() {
        // The plane f = 1 + 2x + 3y on axes [1, 2] x [2, 4].
        let (t, d) = table(S, &[1.0, 2.0], L, &[2.0, 4.0], &[9.0, 15.0, 11.0, 17.0]);
        assert!(near(lookup(&t, &d, 5.0, 7.0), 32.0));
        // Below both axes the plane goes negative: no clip at the table edge.
        assert!(near(lookup(&t, &d, -1.0, -3.0), -10.0));
        // Beyond one axis only.
        assert!(near(lookup(&t, &d, 1.5, 10.0), 1.0 + 3.0 + 30.0));
        // A bilinear (not planar) table: f = x * y on [0, 1] x [0, 1] continues as x * y.
        let (t, d) = table(S, &[0.0, 1.0], L, &[0.0, 1.0], &[0.0, 0.0, 0.0, 1.0]);
        assert!(near(lookup(&t, &d, 2.0, 3.0), 6.0));
    }

    #[test]
    fn one_point_axis_extrapolates_flat() {
        // One point on the first axis: flat along it, linear along the second.
        let (t, d) = table(S, &[2.0], L, &[0.0, 10.0], &[5.0, 15.0]);
        assert!(near(lookup(&t, &d, 100.0, 5.0), 10.0));
        assert!(near(lookup(&t, &d, -100.0, 5.0), 10.0));
        assert!(near(lookup(&t, &d, 2.0, 20.0), 25.0));
        // One point on both axes.
        let (t, d) = table(S, &[2.0], L, &[3.0], &[7.0]);
        assert!(near(lookup(&t, &d, 0.0, 99.0), 7.0));
        // A one-axis table (no second axis) is flat along the second argument.
        let (t, d) = table(S, &[0.0, 10.0], None, &[], &[5.0, 15.0]);
        assert!(near(lookup(&t, &d, 5.0, 1e9), 10.0));
        assert!(near(lookup(&t, &d, 30.0, -1e9), 35.0));
    }

    #[test]
    fn constant_table_returns_value() {
        let (t, d) = table(None, &[], None, &[], &[42.5]);
        assert_eq!(lookup(&t, &d, 0.0, 0.0).to_bits(), 42.5f64.to_bits());
        assert_eq!(lookup(&t, &d, 1e9, -1e9).to_bits(), 42.5f64.to_bits());
    }

    #[test]
    fn grid_points_return_stored_values_bit_for_bit() {
        let a1 = [0.1, 0.7, 1.9, 3.3];
        let a2 = [5.0, 17.0, 29.0];
        let vals = [
            0.3,
            1.1,
            -0.0,
            2.7,
            9.9,
            0.1,
            5.5,
            5.6,
            5.7,
            1e-9,
            1e9,
            0.123_456_789_012_345_6,
        ];
        let (t, d) = table(S, &a1, L, &a2, &vals);
        for (i, x1) in a1.iter().enumerate() {
            for (j, x2) in a2.iter().enumerate() {
                let got = lookup(&t, &d, *x1, *x2);
                assert_eq!(got.to_bits(), vals[i * 3 + j].to_bits(), "({i}, {j})");
            }
        }
    }

    #[test]
    fn load_first_and_slew_first_axes_agree() {
        // f(slew, load) = 1 + 2 * slew + 5 * load + slew * load on slews [10, 30] and loads
        // [1, 2, 4]. One table has the slew on the first axis, the other the load.
        let f = |s: f64, l: f64| 1.0 + 2.0 * s + 5.0 * l + s * l;
        let slews = [10.0, 30.0];
        let loads = [1.0, 2.0, 4.0];
        let by_slew: Vec<f64> = slews
            .iter()
            .flat_map(|s| loads.iter().map(|l| f(*s, *l)))
            .collect();
        let by_load: Vec<f64> = loads
            .iter()
            .flat_map(|l| slews.iter().map(|s| f(*s, *l)))
            .collect();
        let (ts, ds) = table(S, &slews, L, &loads, &by_slew);
        let (tl, dl) = table(L, &loads, S, &slews, &by_load);
        let arg = |s: f64, l: f64| move |v: TableVar| if v == TableVar::LoadFf { l } else { s };
        for (s, l) in [(20.0, 1.5), (10.0, 4.0), (50.0, 9.0), (-5.0, 0.5)] {
            let a = lookup_vars(&ts, &ds, arg(s, l));
            let b = lookup_vars(&tl, &dl, arg(s, l));
            // The function is bilinear, so both equal it, also outside the grid.
            assert!(near(a, f(s, l)), "{a} vs {}", f(s, l));
            assert!(near(b, f(s, l)), "{b} vs {}", f(s, l));
        }
    }
}
