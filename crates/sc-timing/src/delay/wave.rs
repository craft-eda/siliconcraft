//! Driver waveforms in the packed library and their lookup.
//!
//! A [`WaveRef`] names the ranges of one `DriverWaves` record in [`PackedLib::data`]. The record
//! is the one interface a driver is read through: the time at which the output has made a
//! fraction of the swing, and the current into the load at that time, per input slew and load.
//!
//! The lookup is bilinear in (slew, load) on the value at one fixed level. The time of a level
//! is near affine in the load (Korshak and Lee, ISQED 2001, eq. 1, p. 297: the time to reach a
//! fixed voltage is affine in the load of an effective current source), so the bilinear form is
//! the right one, and outside the load axis the two end points of the last cell continue it
//! linearly ([`Extrapolated`]); the caller counts every extrapolated use. A slew outside its axis
//! is an error, and so is a load whose extrapolated times are not increasing with
//! the level ([`WaveError::Extrapolated`]); the caller takes its fallback.
//!
//! Memory: the packed size of a record is `DriverWaves::elements() * 8` bytes, that is
//! `(S + L + K + S + 2 * S * L * K) * 8` for S slews, L loads and K levels. Equal records of one
//! library share one packed copy (they share one `Nldm`), so the total is bounded by the number
//! of distinct arc records of the library times that size: it grows with the library, never with
//! the design. A stage reads its values by index and allocates nothing.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for the axes, the corner rows and the weights"
)]

use std::fmt;
use std::ops::Range;

use craft_db::library::WaveSource;

use super::packed::PackedLib;

/// A driver waveform in a [`PackedLib`]: where its axes and samples are in the data array.
#[derive(Clone, Debug, PartialEq)]
pub struct WaveRef {
    /// The input slew axis, ps.
    pub slew: Range<u32>,
    /// The load axis, fF.
    pub load: Range<u32>,
    /// The levels, fractions of the swing.
    pub levels: Range<u32>,
    /// The reference time per slew, ps.
    pub reference: Range<u32>,
    /// The start of the `[slew][load][level]` times, ps.
    pub t: u32,
    /// The start of the `[slew][load][level]` currents, mA.
    pub i: u32,
    /// The swing, V.
    pub swing: f64,
    /// Where the numbers come from.
    pub source: WaveSource,
}

/// Which side of the load axis or the slew axis a lookup was extrapolated on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extrapolated {
    /// The query is below the first point of the axis.
    Below,
    /// The query is above the last point of the axis.
    Above,
}

/// Why a lookup gave no value. The lookup extrapolates in the load and in the slew, and only
/// while the result is a waveform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaveError {
    /// The input slew is not a number, or the slew axis `[lo, hi]` has one point and the slew is
    /// not that point: there is no cell to continue.
    Slew {
        /// The slew asked for, ps.
        value: f64,
        /// The first axis point.
        lo: f64,
        /// The last axis point.
        hi: f64,
    },
    /// The load is not a number, or outside a load axis of one point (no cell to extrapolate
    /// from); `[lo, hi]` is the axis.
    Load {
        /// The load asked for, fF.
        value: f64,
        /// The first axis point.
        lo: f64,
        /// The last axis point.
        hi: f64,
    },
    /// The load is outside the load axis `[lo, hi]` and the linear continuation of the last cell
    /// gives times at the levels that are not strictly increasing with the level,
    /// so it is no waveform.
    Extrapolated {
        /// The load asked for, fF.
        value: f64,
        /// The first axis point.
        lo: f64,
        /// The last axis point.
        hi: f64,
    },
    /// The slew is outside the slew axis `[lo, hi]` and the linear continuation of the end cell
    /// gives times at the levels that are not strictly increasing with the level, so it is no
    /// waveform.
    SlewExtrapolated {
        /// The slew asked for, ps.
        value: f64,
        /// The first axis point.
        lo: f64,
        /// The last axis point.
        hi: f64,
    },
    /// The level index is not one of the levels of the record.
    Level {
        /// The index asked for.
        index: usize,
        /// The number of levels.
        count: usize,
    },
    /// The fraction of the swing is outside the levels `[lo, hi]` of the record (or not a
    /// number).
    Fraction {
        /// The fraction asked for.
        value: f64,
        /// The first level.
        lo: f64,
        /// The last level.
        hi: f64,
    },
}

impl fmt::Display for WaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Slew { value, lo, hi } => {
                write!(
                    f,
                    "input slew {value} ps cannot be read from the waveform axis [{lo}, {hi}] (not a number, or an axis of one point)"
                )
            }
            Self::Load { value, lo, hi } => {
                write!(
                    f,
                    "load {value} fF has no waveform axis cell [{lo}, {hi}] to read it from"
                )
            }
            Self::Extrapolated { value, lo, hi } => {
                write!(
                    f,
                    "load {value} fF, extrapolated from the waveform axis [{lo}, {hi}], gives times that are not increasing with the level"
                )
            }
            Self::SlewExtrapolated { value, lo, hi } => {
                write!(
                    f,
                    "input slew {value} ps, extrapolated from the waveform axis [{lo}, {hi}], gives times that are not increasing with the level"
                )
            }
            Self::Level { index, count } => {
                write!(
                    f,
                    "level {index} is not one of the {count} levels of the waveform"
                )
            }
            Self::Fraction { value, lo, hi } => {
                write!(
                    f,
                    "fraction {value} of the swing is outside the waveform levels [{lo}, {hi}]"
                )
            }
        }
    }
}

impl std::error::Error for WaveError {}

/// The interval of `axis` that holds `x`: the index `i` of its lower point and the fraction of
/// the way to the next point. `x` equal to the last point gives the last interval at fraction 1,
/// so a grid point returns its stored value exactly. A one-point axis holds only its own point
/// (index 0, fraction 0). `None` when `x` is outside the axis or not a number.
fn locate(axis: &[f64], x: f64) -> Option<(usize, f64)> {
    let (&lo, &hi) = (axis.first()?, axis.last()?);
    if !(x >= lo && x <= hi) {
        return None;
    }
    if axis.len() == 1 {
        return Some((0, 0.0));
    }
    // The last index whose point is at most `x`, kept below the last point.
    let i = axis
        .partition_point(|p| *p <= x)
        .saturating_sub(1)
        .min(axis.len() - 2);
    let (a, b) = (axis[i], axis[i + 1]);
    Some((i, (x - a) / (b - a)))
}

/// [`locate`] for the load axis and the slew axis: a value outside the axis is read from the
/// first or the last cell of an axis of at least two points, at a fraction below 0 or above 1 (the
/// linear continuation of that cell). The side is the third value.
fn locate_ext(axis: &[f64], x: f64) -> Option<(usize, f64, Option<Extrapolated>)> {
    if let Some((i, t)) = locate(axis, x) {
        return Some((i, t, None));
    }
    if x.is_nan() || axis.len() < 2 {
        return None;
    }
    let n = axis.len();
    let (i, side) = if x < axis[0] {
        (0, Extrapolated::Below)
    } else {
        (n - 2, Extrapolated::Above)
    };
    let (a, b) = (axis[i], axis[i + 1]);
    Some((i, (x - a) / (b - a), Some(side)))
}

/// `a (1 - t) + b t`: `a` exactly at `t = 0` and `b` exactly at `t = 1`.
fn mix(a: f64, b: f64, t: f64) -> f64 {
    a * (1.0 - t) + b * t
}

/// A position between two levels of a waveform: level `k` and the fraction of the way to level
/// `k + 1` (`f` is 1 at the last level, which is then `k + 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelPos {
    /// The lower level.
    pub k: usize,
    /// The fraction of the way to the next level.
    pub f: f64,
}

/// The cell of the `(slew, load)` grid of one waveform that holds a query (see
/// [`PackedLib::wave_cell`]): reads of any level of that query search no axis again.
#[derive(Clone, Copy, Debug)]
pub struct WaveCell<'a> {
    lib: &'a PackedLib,
    w: &'a WaveRef,
    /// The first level of the four corners (slew, load), (slew, load + 1), (slew + 1, load) and
    /// (slew + 1, load + 1) in a `[slew][load][level]` array.
    rows: [usize; 4],
    st: f64,
    lt: f64,
    extrapolated: Option<Extrapolated>,
    slew_extrapolated: Option<Extrapolated>,
}

impl WaveCell<'_> {
    /// Whether the slew of the query is outside the slew axis and the cell continues its end
    /// cell, and on which side.
    #[must_use]
    pub fn slew_extrapolated(&self) -> Option<Extrapolated> {
        self.slew_extrapolated
    }

    /// Whether the load of the query is outside the load axis and the cell continues its last
    /// cell, and on which side.
    #[must_use]
    pub fn extrapolated(&self) -> Option<Extrapolated> {
        self.extrapolated
    }

    /// Whether the times at the levels are finite and strictly increasing with the level. Only
    /// the order decides: a time may be negative, because the reference of a fitted record is the
    /// input threshold and the low levels lie before it.
    fn times_rise(&self) -> Result<bool, WaveError> {
        let mut last = f64::NEG_INFINITY;
        for k in 0..self.w.levels.len() {
            let t = self.time(k)?;
            if !(t.is_finite() && t > last) {
                return Ok(false);
            }
            last = t;
        }
        Ok(true)
    }

    fn at(&self, base: u32, k: usize) -> Result<f64, WaveError> {
        let count = self.w.levels.len();
        if k >= count {
            return Err(WaveError::Level { index: k, count });
        }
        let d = &self.lib.data[base as usize..];
        let [a, b, c, e] = self.rows;
        let lower = mix(d[a + k], d[b + k], self.lt);
        let upper = mix(d[c + k], d[e + k], self.lt);
        Ok(mix(lower, upper, self.st))
    }

    /// The time in ps of level `k`, as [`PackedLib::time_at`].
    ///
    /// # Errors
    /// [`WaveError::Level`] when `k` is not a level.
    pub fn time(&self, k: usize) -> Result<f64, WaveError> {
        self.at(self.w.t, k)
    }

    /// The current in mA at level `k`, as [`PackedLib::current_at`].
    ///
    /// # Errors
    /// [`WaveError::Level`] when `k` is not a level.
    pub fn current(&self, k: usize) -> Result<f64, WaveError> {
        self.at(self.w.i, k)
    }

    fn between(&self, base: u32, p: LevelPos) -> Result<f64, WaveError> {
        let a = self.at(base, p.k)?;
        if p.f == 0.0 {
            return Ok(a);
        }
        let b = self.at(base, (p.k + 1).min(self.w.levels.len() - 1))?;
        Ok(mix(a, b, p.f))
    }

    /// The time in ps at a position between levels: linear in the fraction of the swing.
    ///
    /// # Errors
    /// [`WaveError::Level`] when the position is not on the levels.
    pub fn time_at(&self, p: LevelPos) -> Result<f64, WaveError> {
        self.between(self.w.t, p)
    }

    /// The current in mA at a position between levels, as [`WaveCell::time_at`].
    ///
    /// # Errors
    /// [`WaveError::Level`] when the position is not on the levels.
    pub fn current_at(&self, p: LevelPos) -> Result<f64, WaveError> {
        self.between(self.w.i, p)
    }
}

impl PackedLib {
    fn wave_axis(&self, r: &Range<u32>) -> &[f64] {
        &self.data[r.start as usize..r.end as usize]
    }

    /// The slew axis of a waveform, ps.
    #[must_use]
    pub fn wave_slews(&self, w: &WaveRef) -> &[f64] {
        self.wave_axis(&w.slew)
    }

    /// The load axis of a waveform, fF.
    #[must_use]
    pub fn wave_loads(&self, w: &WaveRef) -> &[f64] {
        self.wave_axis(&w.load)
    }

    /// The levels of a waveform, fractions of the swing.
    #[must_use]
    pub fn wave_levels(&self, w: &WaveRef) -> &[f64] {
        self.wave_axis(&w.levels)
    }

    /// The cell of the `(slew, load)` grid that holds a query: the four corner rows and the two
    /// weights, located once. Every level of the record at that query is then read with
    /// [`WaveCell::time`] and [`WaveCell::current`] with no further search.
    ///
    /// # Errors
    /// [`WaveError::Slew`] for a slew that is not a number or a slew axis of one point;
    /// [`WaveError::Load`] for a load that is not a number or a load axis of one point;
    /// [`WaveError::Extrapolated`] and [`WaveError::SlewExtrapolated`] when the load or the slew
    /// is outside its axis and the continuation of the end cell gives times that are not
    /// increasing with the level.
    pub fn wave_cell<'a>(
        &'a self,
        w: &'a WaveRef,
        slew: f64,
        load: f64,
    ) -> Result<WaveCell<'a>, WaveError> {
        let (slews, loads) = (self.wave_axis(&w.slew), self.wave_axis(&w.load));
        let edge = |axis: &[f64]| (axis[0], axis[axis.len() - 1]);
        let (si, st, slew_extrapolated) = locate_ext(slews, slew).ok_or_else(|| {
            let (lo, hi) = edge(slews);
            WaveError::Slew {
                value: slew,
                lo,
                hi,
            }
        })?;
        let (li, lt, extrapolated) = locate_ext(loads, load).ok_or_else(|| {
            let (lo, hi) = edge(loads);
            WaveError::Load {
                value: load,
                lo,
                hi,
            }
        })?;
        let count = w.levels.len();
        // The second point of an interval that has a fraction of 0 may not exist on a one-point
        // axis; its weight is 0, so any in-range index does.
        let (s1, l1) = ((si + 1).min(slews.len() - 1), (li + 1).min(loads.len() - 1));
        let row = |s: usize, l: usize| (s * loads.len() + l) * count;
        let cell = WaveCell {
            lib: self,
            w,
            rows: [row(si, li), row(si, l1), row(s1, li), row(s1, l1)],
            st,
            lt,
            extrapolated,
            slew_extrapolated,
        };
        // A continuation is a waveform only while its times rise with the level. The slew is
        // tested alone first (at the end cell of the load axis), then the two together, so the
        // error names the axis whose continuation breaks the order.
        if slew_extrapolated.is_some() {
            let slew_only = WaveCell {
                lt: lt.clamp(0.0, 1.0),
                ..cell
            };
            if !slew_only.times_rise()? {
                let (lo, hi) = edge(slews);
                return Err(WaveError::SlewExtrapolated {
                    value: slew,
                    lo,
                    hi,
                });
            }
        }
        if extrapolated.is_some() && !cell.times_rise()? {
            let (lo, hi) = edge(loads);
            return Err(WaveError::Extrapolated {
                value: load,
                lo,
                hi,
            });
        }
        Ok(cell)
    }

    /// Where a fraction `v` of the swing lies on the levels of a waveform, for
    /// [`WaveCell::time_at`] and [`WaveCell::current_at`]. A level of the record gives its own
    /// value exactly.
    ///
    /// # Errors
    /// [`WaveError::Fraction`] when `v` is outside the first and the last level.
    pub fn wave_level(&self, w: &WaveRef, v: f64) -> Result<LevelPos, WaveError> {
        let levels = self.wave_axis(&w.levels);
        locate(levels, v)
            .map(|(k, f)| LevelPos { k, f })
            .ok_or(WaveError::Fraction {
                value: v,
                lo: levels[0],
                hi: levels[levels.len() - 1],
            })
    }

    /// The time in ps at which the output has made level `k` (an index into the levels of the
    /// waveform), for an input slew in ps and a load in fF: bilinear in (slew, load).
    ///
    /// # Errors
    /// [`WaveError`] when the slew is outside its axis, the load is outside its axis with no
    /// waveform to continue ([`PackedLib::wave_cell`]), or `k` is not a level.
    pub fn time_at(&self, w: &WaveRef, slew: f64, load: f64, k: usize) -> Result<f64, WaveError> {
        self.wave_cell(w, slew, load)?.time(k)
    }

    /// The current in mA into the load at that time: bilinear like [`PackedLib::time_at`].
    ///
    /// # Errors
    /// As [`PackedLib::time_at`].
    pub fn current_at(
        &self,
        w: &WaveRef,
        slew: f64,
        load: f64,
        k: usize,
    ) -> Result<f64, WaveError> {
        self.wave_cell(w, slew, load)?.current(k)
    }

    /// The time in ps at which the input crosses its input threshold, for an input slew in ps:
    /// linear in the slew, continued linearly from the end cell outside the axis.
    ///
    /// # Errors
    /// [`WaveError::Slew`] when the slew is not a number or the axis has one point.
    pub fn reference_at(&self, w: &WaveRef, slew: f64) -> Result<f64, WaveError> {
        let slews = self.wave_axis(&w.slew);
        let (i, t, _) = locate_ext(slews, slew).ok_or(WaveError::Slew {
            value: slew,
            lo: slews[0],
            hi: slews[slews.len() - 1],
        })?;
        let r = self.wave_axis(&w.reference);
        Ok(mix(r[i], r[(i + 1).min(r.len() - 1)], t))
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "short names in numeric tests"
)]
mod tests {
    use std::sync::Arc;

    use craft_db::library::{DriverWaves, Nldm, Sense, TableVar, WaveAbsent};

    use super::*;
    use crate::delay::testlib::*;

    const SLEW: [f64; 3] = [10.0, 40.0, 100.0];
    const LOAD: [f64; 4] = [1.0, 2.0, 5.0, 12.0];
    const LEVELS: [f64; 3] = [0.1, 0.5, 0.9];

    // An effective current source: to first order the output at level v is
    // t(v) = To(s) + Rg (C + Co) L(v) with L(v) = -ln(1 - v / x), and the current into the load
    // is C / (C + Co) x swing (x - v) / Rg. To and Rg are affine in the input slew, so the time
    // is affine in the slew and in the load and bilinear interpolation reproduces it.
    const X: f64 = 1.6;
    const CO: f64 = 0.75;
    const SWING: f64 = 0.7;
    fn rg(s: f64) -> f64 {
        2.0 + 0.01 * s
    }
    fn to(s: f64) -> f64 {
        3.0 + 0.2 * s
    }
    fn ecs_time(s: f64, c: f64, v: f64) -> f64 {
        to(s) + rg(s) * (c + CO) * -(1.0 - v / X).ln()
    }
    fn ecs_current(s: f64, c: f64, v: f64) -> f64 {
        c / (c + CO) * X * SWING * (1.0 - v / X) / rg(s)
    }

    fn ecs() -> DriverWaves {
        let mut time = Vec::new();
        let mut current = Vec::new();
        for s in SLEW {
            for c in LOAD {
                for v in LEVELS {
                    time.push(ecs_time(s, c, v));
                    current.push(ecs_current(s, c, v));
                }
            }
        }
        DriverWaves {
            slew: SLEW.to_vec(),
            load: LOAD.to_vec(),
            levels: LEVELS.to_vec(),
            time,
            current,
            reference: SLEW.iter().map(|s| 0.25 * s).collect(),
            swing: SWING,
            source: WaveSource::Ccs,
        }
    }

    /// The packed library of one arc `A -> Y` that carries `rise` as its rising waveform.
    fn packed(rise: DriverWaves) -> PackedLib {
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 12.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.rise_wave = Some(rise);
        let lib = one(vec![master(
            "INV",
            a_y(1.0),
            vec![arc(Sense::Negative, None, n, None)],
        )]);
        PackedLib::build(&lib).unwrap().0
    }

    fn rise_of(p: &PackedLib) -> WaveRef {
        p.arcs[0].wave[0].clone().unwrap()
    }

    #[test]
    fn grid_points_are_exact() {
        let w = ecs();
        let p = packed(w.clone());
        let r = rise_of(&p);
        for (si, s) in SLEW.iter().enumerate() {
            for (li, c) in LOAD.iter().enumerate() {
                for k in 0..LEVELS.len() {
                    let at = (si * LOAD.len() + li) * LEVELS.len() + k;
                    assert_eq!(
                        p.time_at(&r, *s, *c, k).unwrap().to_bits(),
                        w.time[at].to_bits()
                    );
                    assert_eq!(
                        p.current_at(&r, *s, *c, k).unwrap().to_bits(),
                        w.current[at].to_bits()
                    );
                }
            }
            assert_eq!(
                p.reference_at(&r, *s).unwrap().to_bits(),
                w.reference[si].to_bits()
            );
        }
    }

    #[test]
    fn between_points_matches_the_closed_form_effective_current_source() {
        let p = packed(ecs());
        let r = rise_of(&p);
        for s in [10.0, 12.5, 25.0, 40.0, 63.3, 99.0, 100.0] {
            for c in [1.0, 1.5, 2.0, 3.7, 5.0, 8.1, 11.9, 12.0] {
                for (k, v) in LEVELS.iter().enumerate() {
                    let got = p.time_at(&r, s, c, k).unwrap();
                    let want = ecs_time(s, c, *v);
                    assert!(
                        (got - want).abs() < 1e-3,
                        "t({s},{c},{v}): {got} against {want}"
                    );
                }
            }
        }
        // The current is `C / (C + Co)` in the load, which is not affine: the interpolation
        // is between table points and follows the stored values at its corners.
        let (got, lo, hi) = (
            p.current_at(&r, 40.0, 3.5, 1).unwrap(),
            p.current_at(&r, 40.0, 2.0, 1).unwrap(),
            p.current_at(&r, 40.0, 5.0, 1).unwrap(),
        );
        assert!((got - f64::midpoint(lo, hi)).abs() < 1e-12);
        assert!((p.reference_at(&r, 25.0).unwrap() - 6.25).abs() < 1e-12);
    }

    #[test]
    fn a_slew_that_is_no_number_or_has_no_cell_is_an_error_and_never_a_value() {
        let p = packed(ecs());
        let r = rise_of(&p);
        let e = p.time_at(&r, f64::NAN, 3.0, 0).unwrap_err();
        assert!(matches!(e, WaveError::Slew { .. }));
        assert!(
            e.to_string()
                .contains("input slew NaN ps cannot be read from the waveform axis [10, 100] (not a number, or an axis of one point)")
        );
        assert!(matches!(
            p.time_at(&r, 50.0, f64::NAN, 0),
            Err(WaveError::Load { .. })
        ));
        assert!(matches!(
            p.reference_at(&r, f64::NAN),
            Err(WaveError::Slew { .. })
        ));
        assert_eq!(
            p.time_at(&r, 50.0, 3.0, 3).unwrap_err(),
            WaveError::Level { index: 3, count: 3 }
        );
    }

    /// The time of the effective current source is affine in the input slew, so the continuation
    /// of the end cells gives it exactly outside the slew axis, on both sides, at every load and
    /// level, and so does the reference.
    #[test]
    fn a_slew_outside_its_axis_continues_the_end_cell_exactly() {
        let p = packed(ecs());
        let r = rise_of(&p);
        for s in [0.0, 5.0, 9.999, 100.001, 250.0] {
            for c in [1.0, 3.0, 12.0, 20.0] {
                for (k, v) in LEVELS.iter().enumerate() {
                    let got = p.time_at(&r, s, c, k).unwrap();
                    let want = ecs_time(s, c, *v);
                    assert!(
                        (got - want).abs() < 1e-9,
                        "t({s},{c},{v}): {got} against {want}"
                    );
                }
            }
            assert!((p.reference_at(&r, s).unwrap() - 0.25 * s).abs() < 1e-9);
        }
        // The current continues the end cell: its slope in the slew is that of the cell.
        let (a, b) = (
            p.current_at(&r, 40.0, 5.0, 1).unwrap(),
            p.current_at(&r, 100.0, 5.0, 1).unwrap(),
        );
        let got = p.current_at(&r, 160.0, 5.0, 1).unwrap();
        assert!((got - (b + (b - a))).abs() < 1e-12, "{got}");
    }

    #[test]
    fn the_cell_says_which_side_of_the_slew_axis_it_continues() {
        let p = packed(ecs());
        let r = rise_of(&p);
        let side = |s: f64| p.wave_cell(&r, s, 3.0).unwrap().slew_extrapolated();
        assert_eq!(side(0.0), Some(Extrapolated::Below));
        assert_eq!(side(9.999), Some(Extrapolated::Below));
        assert_eq!(side(100.001), Some(Extrapolated::Above));
        // The end points of the axis are read, not continued.
        assert_eq!(side(10.0), None);
        assert_eq!(side(100.0), None);
        assert_eq!(side(40.0), None);
        // The load side is told apart.
        assert_eq!(p.wave_cell(&r, 0.0, 3.0).unwrap().extrapolated(), None);
    }

    /// A slew whose continuation is no waveform is an error of its own: the times cross between
    /// levels beyond the axis (the slopes in the slew of the levels differ in order).
    #[test]
    fn a_slew_continuation_that_is_no_waveform_is_an_error() {
        let slews = [10.0, 20.0];
        let mut w = ecs();
        w.slew = slews.to_vec();
        w.reference = vec![0.0, 0.0];
        w.time.clear();
        w.current.clear();
        for s in slews {
            for _ in LOAD {
                for (base, slope) in [(0.0, 3.0), (4.0, 2.0), (8.0, 1.0)] {
                    w.time.push(base + slope * s / 10.0);
                    w.current.push(1.0);
                }
            }
        }
        let p = packed(w);
        let r = rise_of(&p);
        assert!(p.time_at(&r, 20.0, 3.0, 0).is_ok());
        assert!(p.time_at(&r, 25.0, 3.0, 0).is_ok());
        assert!(p.time_at(&r, 5.0, 3.0, 0).is_ok());
        let e = p.time_at(&r, 50.0, 3.0, 0).unwrap_err();
        assert_eq!(
            e,
            WaveError::SlewExtrapolated {
                value: 50.0,
                lo: 10.0,
                hi: 20.0
            }
        );
        assert!(e.to_string().contains(
            "input slew 50 ps, extrapolated from the waveform axis [10, 20], gives times that are not increasing with the level"
        ));
        assert!(matches!(
            p.time_at(&r, 50.0, 30.0, 0),
            Err(WaveError::SlewExtrapolated { .. })
        ));
    }

    /// When both axes are continued the error names the continuation that breaks the order: the
    /// slew alone is tested first (at the end cell of the load axis), then the two together. A
    /// slew that is harmless does not hide a load whose continuation is no waveform.
    #[test]
    fn the_error_names_the_axis_whose_continuation_breaks_the_order() {
        // Times with slopes 3, 2 and 1 in the load: in order up to a load of 4, crossed beyond.
        let loads = [1.0, 2.0, 3.0];
        let mut w = ecs();
        w.load = loads.to_vec();
        w.time.clear();
        w.current.clear();
        for _ in SLEW {
            for c in loads {
                for (base, slope) in [(0.0, 3.0), (4.0, 2.0), (8.0, 1.0)] {
                    w.time.push(base + slope * c);
                    w.current.push(1.0);
                }
            }
        }
        let p = packed(w);
        let r = rise_of(&p);
        // The slew is below its axis and harmless; the load breaks the order: the load is named.
        assert!(matches!(
            p.time_at(&r, 5.0, 5.0, 0),
            Err(WaveError::Extrapolated { .. })
        ));
        // The slew alone is fine and the load is inside its axis: a value.
        assert!(p.time_at(&r, 5.0, 3.0, 0).is_ok());
        // The slew breaks the order, whatever the load.
        let mut w = ecs();
        w.slew = vec![10.0, 20.0];
        w.reference = vec![0.0, 0.0];
        w.time.clear();
        w.current.clear();
        for s in [10.0, 20.0] {
            for _ in LOAD {
                for (base, slope) in [(0.0, 3.0), (4.0, 2.0), (8.0, 1.0)] {
                    w.time.push(base + slope * s / 10.0);
                    w.current.push(1.0);
                }
            }
        }
        let p = packed(w);
        let r = rise_of(&p);
        assert!(matches!(
            p.time_at(&r, 50.0, 30.0, 0),
            Err(WaveError::SlewExtrapolated { .. })
        ));
    }

    /// The time of the effective current source is affine in the load, so the continuation of
    /// the end cells gives it exactly outside the axis, on both sides, at every slew and level.
    #[test]
    fn a_load_outside_its_axis_continues_the_end_cell_exactly() {
        let p = packed(ecs());
        let r = rise_of(&p);
        for s in [10.0, 33.0, 100.0] {
            for c in [0.0, 0.25, 0.9, 12.5, 20.0, 100.0] {
                for (k, v) in LEVELS.iter().enumerate() {
                    let got = p.time_at(&r, s, c, k).unwrap();
                    let want = ecs_time(s, c, *v);
                    assert!(
                        (got - want).abs() < 1e-9,
                        "t({s},{c},{v}): {got} against {want}"
                    );
                }
            }
        }
        // The current continues the last cell: its slope is that of the cell, not a clamp.
        let (a, b) = (
            p.current_at(&r, 40.0, 5.0, 1).unwrap(),
            p.current_at(&r, 40.0, 12.0, 1).unwrap(),
        );
        let got = p.current_at(&r, 40.0, 19.0, 1).unwrap();
        assert!((got - (b + (b - a))).abs() < 1e-12, "{got}");
    }

    #[test]
    fn the_cell_says_which_side_of_the_load_axis_it_continues() {
        let p = packed(ecs());
        let r = rise_of(&p);
        let side = |c: f64| p.wave_cell(&r, 40.0, c).unwrap().extrapolated();
        assert_eq!(side(0.99), Some(Extrapolated::Below));
        assert_eq!(side(12.01), Some(Extrapolated::Above));
        // The end points of the axis are read, not continued.
        assert_eq!(side(1.0), None);
        assert_eq!(side(12.0), None);
        assert_eq!(side(5.0), None);
    }

    /// A load whose continuation is no waveform is an error of its own, not a value: a time that
    /// is negative, and times that cross between levels.
    #[test]
    fn a_continuation_that_is_no_waveform_is_an_error() {
        let p = packed(ecs());
        let r = rise_of(&p);
        let e = p.time_at(&r, 40.0, -50.0, 0).unwrap_err();
        assert_eq!(
            e,
            WaveError::Extrapolated {
                value: -50.0,
                lo: 1.0,
                hi: 12.0
            }
        );
        assert!(e.to_string().contains(
            "load -50 fF, extrapolated from the waveform axis [1, 12], gives times that are not increasing with the level"
        ));
        // Three levels with slopes 3, 2 and 1 in the load: in order on the axis, crossed beyond it.
        let loads = [1.0, 2.0, 3.0];
        let mut w = ecs();
        w.load = loads.to_vec();
        w.time.clear();
        w.current.clear();
        for _ in SLEW {
            for c in loads {
                for (base, slope) in [(0.0, 3.0), (4.0, 2.0), (8.0, 1.0)] {
                    w.time.push(base + slope * c);
                    w.current.push(1.0);
                }
            }
        }
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 3.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.rise_wave = Some(w);
        let lib = one(vec![master(
            "INV",
            a_y(1.0),
            vec![arc(Sense::Negative, None, n, None)],
        )]);
        let p = PackedLib::build(&lib).unwrap().0;
        let r = rise_of(&p);
        assert!(p.time_at(&r, 40.0, 3.0, 0).is_ok());
        assert!(p.time_at(&r, 40.0, 3.9, 0).is_ok());
        assert!(matches!(
            p.time_at(&r, 40.0, 5.0, 0),
            Err(WaveError::Extrapolated { .. })
        ));
    }

    /// A fitted record has the reference 0 at the input threshold, so its low levels can lie
    /// before it. A negative time is a waveform when the times still rise with the level.
    #[test]
    fn a_continuation_with_a_negative_time_that_rises_with_the_level_is_a_waveform() {
        let loads = [1.0, 2.0, 3.0];
        let mut w = ecs();
        w.load = loads.to_vec();
        w.time.clear();
        w.current.clear();
        for _ in SLEW {
            for c in loads {
                for (base, slope) in [(-20.0, 1.0), (-5.0, 1.5), (4.0, 2.0)] {
                    w.time.push(base + slope * c);
                    w.current.push(1.0);
                }
            }
        }
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 3.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.rise_wave = Some(w);
        let lib = one(vec![master(
            "INV",
            a_y(1.0),
            vec![arc(Sense::Negative, None, n, None)],
        )]);
        let p = PackedLib::build(&lib).unwrap().0;
        let r = rise_of(&p);
        let c = p.wave_cell(&r, 40.0, 5.0).unwrap();
        assert_eq!(c.extrapolated(), Some(Extrapolated::Above));
        assert!((c.time(0).unwrap() - -15.0).abs() < 1e-9);
        assert!(c.time(0).unwrap() < c.time(1).unwrap());
    }

    #[test]
    fn the_axes_are_not_swapped() {
        // Time rises with the load much more than with the slew, so a swapped lookup differs
        // at a point whose slew and load are both inside both axes.
        let p = packed(ecs());
        let r = rise_of(&p);
        let got = p.time_at(&r, 10.0, 5.0, 1).unwrap();
        assert!((got - ecs_time(10.0, 5.0, 0.5)).abs() < 1e-3);
        assert!((got - ecs_time(5.0, 10.0, 0.5)).abs() > 1.0);
        assert_eq!(p.wave_slews(&r), SLEW);
        assert_eq!(p.wave_loads(&r), LOAD);
        assert_eq!(p.wave_levels(&r), LEVELS);
    }

    #[test]
    fn a_one_point_axis_holds_only_its_point() {
        let mut w = ecs();
        w.slew = vec![40.0];
        w.reference = vec![10.0];
        w.time = w.time[LOAD.len() * LEVELS.len()..2 * LOAD.len() * LEVELS.len()].to_vec();
        w.current = w.current[LOAD.len() * LEVELS.len()..2 * LOAD.len() * LEVELS.len()].to_vec();
        let p = packed(w);
        let r = rise_of(&p);
        assert!((p.time_at(&r, 40.0, 3.5, 2).unwrap() - ecs_time(40.0, 3.5, 0.9)).abs() < 1e-3);
        assert!(p.time_at(&r, 40.5, 3.5, 2).is_err());
        assert_eq!(p.reference_at(&r, 40.0).unwrap(), 10.0);
    }

    #[test]
    fn arcs_that_share_a_record_share_one_packed_copy() {
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 12.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.rise_wave = Some(ecs());
        n.fall_wave = Some(ecs());
        n.fall_wave_why = None;
        let n = Arc::new(n);
        let mut a = arc(Sense::Negative, None, Nldm::default(), None);
        a.tables = Arc::clone(&n);
        let mut b = a.clone();
        b.tables = Arc::clone(&n);
        let lib = one(vec![master("INV", a_y(1.0), vec![a, b])]);
        let p = PackedLib::build(&lib).unwrap().0;
        assert_eq!(p.arcs[0].wave, p.arcs[1].wave);
        let tables_only = {
            let mut m = (*n).clone();
            m.rise_wave = None;
            m.fall_wave = None;
            let mut a = arc(Sense::Negative, None, Nldm::default(), None);
            a.tables = Arc::new(m);
            PackedLib::build(&one(vec![master("INV", a_y(1.0), vec![a])]))
                .unwrap()
                .0
        };
        // Two edges, one copy each, whatever the number of arcs that share the record.
        assert_eq!(p.data.len() - tables_only.data.len(), 2 * ecs().elements());
    }

    #[test]
    fn the_reason_and_the_source_are_packed() {
        let mut fit = ecs();
        fit.source = WaveSource::Fit;
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 12.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.fall_wave = Some(fit);
        n.fall_wave_why = Some(WaveAbsent::CcsRail);
        let lib = one(vec![master(
            "INV",
            a_y(1.0),
            vec![arc(Sense::Negative, None, n, None)],
        )]);
        let p = PackedLib::build(&lib).unwrap().0;
        let a = &p.arcs[0];
        assert!(a.wave[0].is_none() && a.wave_why[0].is_none());
        assert_eq!(a.wave[1].as_ref().unwrap().source, WaveSource::Fit);
        assert_eq!(a.wave_why[1], Some(WaveAbsent::CcsRail));
        assert_eq!(a.wave[1].as_ref().unwrap().swing, SWING);
    }

    /// The error of packing a library built in memory (no `validate`) with `w` as its rising wave.
    fn pack_error(w: DriverWaves) -> craft_api::diag::Diagnostic {
        let t = table(
            TableVar::InputSlewPs,
            &[10.0, 100.0],
            TableVar::LoadFf,
            &[1.0, 12.0],
            &[1.0, 2.0, 3.0, 4.0],
        );
        let mut n = nldm(t.clone(), t);
        n.rise_wave = Some(w);
        let lib = set_unchecked(vec![library(
            "lib",
            craft_db::library::DelayKind::Liberty,
            craft_db::library::Thresholds::default(),
            vec![master(
                "INV",
                a_y(1.0),
                vec![arc(Sense::Negative, None, n, None)],
            )],
        )]);
        PackedLib::build(&lib).unwrap_err()
    }

    #[test]
    fn a_record_the_lookup_cannot_take_is_refused_when_packing() {
        type Edit = fn(&mut DriverWaves);
        let cases: [(Edit, &str); 14] = [
            (
                |w| w.slew = vec![10.0, 10.0, 100.0],
                "has an axis or levels that are not strictly increasing",
            ),
            (
                |w| w.load = vec![5.0, 2.0, 1.0, 12.0],
                "has an axis or levels that are not strictly increasing",
            ),
            (
                |w| w.levels = vec![0.5, 0.1, 0.9],
                "has an axis or levels that are not strictly increasing",
            ),
            (
                |w| w.slew[1] = f64::NAN,
                "has an axis point or level that is not finite",
            ),
            (
                |w| w.load[3] = f64::INFINITY,
                "has an axis point or level that is not finite",
            ),
            (
                |w| w.levels = vec![0.1, 0.5, 1.0],
                "has a level outside (0, 1)",
            ),
            (
                |w| w.levels = vec![-0.1, 0.5, 0.9],
                "has a level outside (0, 1)",
            ),
            (|w| w.slew.clear(), "has an empty axis"),
            (|w| w.time.truncate(17), "has a wrong number of values"),
            (|w| w.reference.push(0.0), "has a wrong number of values"),
            (
                |w| w.time[4] = f64::NAN,
                "has a time, current or reference that is not finite",
            ),
            (
                |w| w.current[2] = f64::NEG_INFINITY,
                "has a time, current or reference that is not finite",
            ),
            (
                |w| w.reference[0] = f64::NAN,
                "has a time, current or reference that is not finite",
            ),
            (|w| w.swing = 0.0, "has a swing that is not positive"),
        ];
        for (edit, want) in cases {
            let mut w = ecs();
            edit(&mut w);
            let e = pack_error(w);
            assert_eq!(e.code(), &crate::codes::INVARIANT, "{want}");
            assert_eq!(
                e.message,
                format!("cell INV: the driver waveform rise_wave {want}")
            );
        }
    }

    #[test]
    fn a_one_point_load_axis_holds_only_its_point() {
        let mut w = ecs();
        w.load = vec![3.0];
        w.time = SLEW
            .iter()
            .flat_map(|s| LEVELS.iter().map(move |v| ecs_time(*s, 3.0, *v)))
            .collect();
        w.current = SLEW
            .iter()
            .flat_map(|s| LEVELS.iter().map(move |v| ecs_current(*s, 3.0, *v)))
            .collect();
        let p = packed(w);
        let r = rise_of(&p);
        // Between two slews at the one load: interpolated in the slew only.
        let got = p.time_at(&r, 25.0, 3.0, 1).unwrap();
        assert!((got - ecs_time(25.0, 3.0, 0.5)).abs() < 1e-3);
        assert_eq!(
            p.time_at(&r, 40.0, 3.0, 2).unwrap().to_bits(),
            ecs_time(40.0, 3.0, 0.9).to_bits()
        );
        assert_eq!(
            p.time_at(&r, 40.0, 3.5, 2).unwrap_err(),
            WaveError::Load {
                value: 3.5,
                lo: 3.0,
                hi: 3.0
            }
        );
        assert!(p.time_at(&r, 40.0, 2.9, 2).is_err());
    }
}
