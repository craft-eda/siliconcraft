//! Section 2 of the rule: the monotone cubic, and grids of widths and gaps.

#![expect(
    clippy::many_single_char_names,
    reason = "the names are those of the page of the rule"
)]

use super::lack::{Lack, range, unsolved};

/// A size that is less than this beyond the solved ones is the first or the last of them, in um.
pub(crate) const ROUNDED: f64 = 1e-9;

/// The size itself, or the end of the solved ones when only rounding puts it beyond that.
fn inside(xs: &[f64], x: f64) -> f64 {
    let (Some(first), Some(last)) = (xs.first(), xs.last()) else {
        return x;
    };
    let near = x.clamp(*first, *last);
    if (near - x).abs() <= ROUNDED { near } else { x }
}

/// A place on a curve: the interval, and what the values and the slopes at its two ends count.
#[derive(Clone, Copy, Debug)]
struct Basis {
    at: usize,
    values: [f64; 2],
    slopes: [f64; 2],
}

fn basis(xs: &[f64], x: f64) -> Option<Basis> {
    let (first, last) = (xs.first()?, xs.last()?);
    if !(*first..=*last).contains(&x) {
        return None;
    }
    let at = xs.partition_point(|p| *p <= x);
    let at = at.saturating_sub(1).min(xs.len().saturating_sub(2));
    let (Some(a), Some(b)) = (xs.get(at), xs.get(at + 1)) else {
        // One point, and `x` is at it.
        let values = [1.0, 0.0];
        let slopes = [0.0; 2];
        return Some(Basis { at, values, slopes });
    };
    let h = b - a;
    let t = (x - a) / h;
    let (u, v) = ((1.0 - t) * (1.0 - t), t * t);
    Some(Basis {
        at,
        values: [u * (1.0 + 2.0 * t), v * (3.0 - 2.0 * t)],
        slopes: [u * t * h, -v * (1.0 - t) * h],
    })
}

/// The slope at a point between two intervals, by their lengths and the slopes of their chords.
fn inner(h0: f64, d0: f64, h1: f64, d1: f64) -> f64 {
    if d0 * d1 <= 0.0 {
        return 0.0;
    }
    3.0 * (h0 + h1) / ((2.0 * h1 + h0) / d0 + (h1 + 2.0 * h0) / d1)
}

/// The slope at an end. The first interval is the one there.
fn outer(h0: f64, d0: f64, h1: f64, d1: f64) -> f64 {
    let e = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
    if e * d0 <= 0.0 {
        0.0
    } else if d0 * d1 <= 0.0 && e.abs() > 3.0 * d0.abs() {
        3.0 * d0
    } else {
        e
    }
}

/// The slope at point `i` of `n`.
fn slope(n: usize, i: usize, point: &impl Fn(usize) -> (f64, f64)) -> f64 {
    let chord = |i: usize| {
        let ((a, y), (b, z)) = (point(i), point(i + 1));
        (b - a, (z - y) / (b - a))
    };
    match n {
        0 | 1 => 0.0,
        2 => chord(0).1,
        _ if i == 0 => {
            let ((h0, d0), (h1, d1)) = (chord(0), chord(1));
            outer(h0, d0, h1, d1)
        }
        _ if i == n - 1 => {
            let ((h0, d0), (h1, d1)) = (chord(n - 2), chord(n - 3));
            outer(h0, d0, h1, d1)
        }
        _ => {
            let ((h0, d0), (h1, d1)) = (chord(i - 1), chord(i));
            inner(h0, d0, h1, d1)
        }
    }
}

/// A curve with its slopes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Curve {
    xs: Vec<f64>,
    /// The value and the slope at each point.
    ys: Vec<[f64; 2]>,
}

impl Curve {
    /// Through points whose places increase.
    pub(crate) fn new(points: &[(f64, f64)]) -> Self {
        let mut out = Self::default();
        out.set(points);
        out
    }

    /// The least value at a point, and so between them.
    pub(crate) fn least(&self) -> Option<f64> {
        self.ys.iter().map(|y| y[0]).reduce(f64::min)
    }

    /// The same in the memory of an older one.
    pub(crate) fn set(&mut self, points: &[(f64, f64)]) {
        let n = points.len();
        let point = |i: usize| points.get(i).copied().unwrap_or_default();
        self.xs.clear();
        self.xs.extend(points.iter().map(|p| p.0));
        self.ys.clear();
        let each = points.iter().enumerate();
        self.ys
            .extend(each.map(|(i, p)| [p.1, slope(n, i, &point)]));
    }

    /// Whether it has no point, and so no value anywhere.
    pub(crate) fn is_empty(&self) -> bool {
        self.xs.is_empty()
    }

    /// `None` outside the points.
    pub(crate) fn at(&self, x: f64) -> Option<f64> {
        let b = basis(&self.xs, x)?;
        Some(eval(&b, |i| self.ys.get(i).copied()))
    }

    /// The value at the nearest place on the points.
    pub(crate) fn near(&self, x: f64) -> Option<f64> {
        let (first, last) = (self.xs.first()?, self.xs.last()?);
        self.at(x.clamp(*first, *last))
    }
}

fn eval(b: &Basis, point: impl Fn(usize) -> Option<[f64; 2]>) -> f64 {
    let one = |k: usize| {
        let [y, s] = point(b.at + k).unwrap_or_default();
        b.values[k] * y + b.slopes[k] * s
    };
    one(0) + one(1)
}

/// The values of `T` terms over the width, at the points that have a result.
#[derive(Clone, Debug)]
struct Column<const T: usize> {
    /// The widths; empty when they are all those of the surface.
    xs: Vec<f64>,
    ys: Vec<[[f64; 2]; T]>,
}

impl<const T: usize> Column<T> {
    fn new(ws: &[f64], values: &[Option<[f64; T]>]) -> Self {
        let there = ws.iter().zip(values);
        let there: Vec<(f64, [f64; T])> = there.filter_map(|(w, v)| Some((*w, (*v)?))).collect();
        let curves: [Curve; T] = std::array::from_fn(|t| {
            let points: Vec<_> = there.iter().map(|(w, v)| (*w, v[t])).collect();
            Curve::new(&points)
        });
        let ys = (0..there.len())
            .map(|i| std::array::from_fn(|t| curves[t].ys.get(i).copied().unwrap_or_default()));
        Self {
            ys: ys.collect(),
            xs: if there.len() == ws.len() {
                Vec::new()
            } else {
                there.iter().map(|p| p.0).collect()
            },
        }
    }

    /// `all` is the place on all widths.
    fn basis(&self, all: &Basis, w: f64) -> Option<Basis> {
        if self.xs.is_empty() {
            (!self.ys.is_empty()).then_some(*all)
        } else {
            basis(&self.xs, w)
        }
    }

    fn at(&self, b: &Basis) -> [f64; T] {
        let get = |i: usize| self.ys.get(i);
        std::array::from_fn(|t| eval(b, |i| get(i).map(|y| y[t])))
    }
}

/// What a curve over the gap has where there is no neighbour.
#[derive(Clone, Debug)]
pub(crate) enum Lone<const T: usize> {
    /// Values by width.
    Values(Vec<Option<[f64; T]>>),
    /// The same for every width.
    Same([f64; T]),
}

/// Terms over the width and the gap.
#[derive(Clone, Debug)]
pub(crate) struct Surface<const T: usize> {
    ws: Vec<f64>,
    gaps: Vec<f64>,
    columns: Vec<Column<T>>,
    lone: Result<Column<T>, [f64; T]>,
    /// The last term has, without a neighbour, the value at the last gap that is there.
    holds: bool,
}

const WIDTH: Lack = range("the width is outside the solved ones");
const GAP: Lack = range("the gap is below the solved ones");
const HOLE: Lack = unsolved("points without a result");

impl<const T: usize> Surface<T> {
    /// `values` by gap, then width.
    pub(crate) fn new(
        ws: Vec<f64>,
        gaps: Vec<f64>,
        values: &[Vec<Option<[f64; T]>>],
        lone: &Lone<T>,
        holds: bool,
    ) -> Self {
        Self {
            columns: values.iter().map(|v| Column::new(&ws, v)).collect(),
            lone: match lone {
                Lone::Values(v) => Ok(Column::new(&ws, v)),
                Lone::Same(v) => Err(*v),
            },
            ws,
            gaps,
            holds,
        }
    }

    fn lone(&self, all: &Basis, w: f64) -> Option<[f64; T]> {
        match &self.lone {
            Ok(c) => c.basis(all, w).map(|b| c.at(&b)),
            Err(v) => Some(*v),
        }
    }

    /// The terms without a neighbour.
    pub(crate) fn alone(&self, w: f64) -> Result<[f64; T], Lack> {
        let w = inside(&self.ws, w);
        let all = basis(&self.ws, w).ok_or(WIDTH)?;
        self.lone(&all, w).ok_or(HOLE)
    }

    /// The terms at a width and a finite gap.
    pub(crate) fn at(&self, w: f64, gap: f64) -> Result<[f64; T], Lack> {
        let w = inside(&self.ws, w);
        let all = basis(&self.ws, w).ok_or(WIDTH)?;
        // Any larger gap has a value.
        let gap = self.gaps.first().map_or(gap, |g| {
            if gap < *g && g - gap <= ROUNDED {
                *g
            } else {
                gap
            }
        });
        if gap < self.gaps.first().copied().unwrap_or(f64::INFINITY) {
            return Err(GAP);
        }
        // Point 0 is the lone wire, and the others are the gaps from the last one.
        let n = self.gaps.len();
        let there = |i: usize| {
            let column = self.columns.get(n.checked_sub(i)?)?;
            column.basis(&all, w).map(|b| (column, b))
        };
        let place = |i: usize| {
            let gap = n.checked_sub(i).and_then(|k| self.gaps.get(k));
            gap.map_or(0.0, |g| 1.0 / g)
        };
        let lone = self.lone(&all, w);
        let x = 1.0 / gap;
        let many = |from: usize| {
            let known = |i: usize| (i == 0 && from == 0) || (i > 0 && there(i).is_some());
            let after = (1..=n).find(|i| place(*i) > x).unwrap_or(n + 1);
            // Two points on each side, where there are as many.
            let mut picked = [usize::MAX; 4];
            let mut before = (0..after).rev().filter(|i| known(*i));
            picked[1] = before.next()?;
            picked[0] = before.next().unwrap_or(usize::MAX);
            let mut behind = (after..=n).filter(|i| known(*i));
            picked[2] = behind.next().unwrap_or(usize::MAX);
            picked[3] = behind.next().unwrap_or(usize::MAX);
            if picked[2] == usize::MAX && place(picked[1]) < x {
                return None;
            }
            Some(picked)
        };
        let value = |i: usize| match i {
            0 => lone,
            _ => there(i).map(|(c, b)| c.at(&b)),
        };
        let of = |picked: [usize; 4]| picked.map(|i| value(i).map(|v| (place(i), v)));
        let mut out = [0.0; T];
        let plain = if self.holds { T - 1 } else { T };
        let picked = many(usize::from(lone.is_none()));
        let points = picked.map(of);
        if plain > 0 {
            let points = points.as_ref().ok_or(HOLE)?;
            (0..plain).for_each(|t| out[t] = between(points, t, x));
        }
        if self.holds {
            let (picked, mut points) = match (picked, points) {
                (Some(i), Some(p)) if lone.is_some() => (i, p),
                _ => many(0).map(|i| (i, of(i))).ok_or(HOLE)?,
            };
            for (i, p) in picked.into_iter().zip(&mut points) {
                if i == 0 {
                    // The value at the last gap that is there.
                    let last = (1..=n).find_map(value).ok_or(HOLE)?;
                    *p = Some((0.0, last));
                }
            }
            out[T - 1] = between(&points, T - 1, x);
        }
        Ok(out)
    }
}

/// The curve through up to four points around `x`, two before and two behind. What is missing is beyond the
/// ends of the whole curve.
fn between<const T: usize>(points: &[Option<(f64, [f64; T])>; 4], t: usize, x: f64) -> f64 {
    let first = points.iter().position(Option::is_some).unwrap_or(0);
    let count = points.iter().flatten().count();
    let point = |i: usize| {
        let p = points.get(first + i).copied().flatten();
        p.map_or((0.0, 0.0), |(x, v)| (x, v[t]))
    };
    // The interval with `x` is between the second and the third of the four.
    let at = (1_usize.saturating_sub(first)).min(count.saturating_sub(2));
    let ((a, y), (b, z)) = (point(at), point(at + 1));
    if count < 2 {
        return y;
    }
    let (h, s) = (b - a, (x - a) / (b - a));
    let (u, v) = ((1.0 - s) * (1.0 - s), s * s);
    let (p, q) = (slope(count, at, &point), slope(count, at + 1, &point));
    u * ((1.0 + 2.0 * s) * y + s * h * p) + v * ((3.0 - 2.0 * s) * z - (1.0 - s) * h * q)
}

/// `a` up to 1, `b` from 2 on, and linear between.
pub(crate) fn blend(a: f64, b: f64, x: f64) -> f64 {
    if x <= 1.0 {
        a
    } else if x >= 2.0 {
        b
    } else {
        a + (x - 1.0) * (b - a)
    }
}

/// The parabola through (0, 1) and two more points.
pub(crate) fn parabola(x: f64, [x1, y1]: [f64; 2], [x2, y2]: [f64; 2]) -> f64 {
    let (d1, d2) = ((y1 - 1.0) / x1, (y2 - 1.0) / x2);
    1.0 + x * (d1 + (d2 - d1) / (x2 - x1) * (x - x1))
}
