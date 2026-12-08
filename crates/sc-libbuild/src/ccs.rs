//! The CCS source of the driver waveform: the `output_current_rise` and `output_current_fall`
//! groups of a timing group become a `DriverWaves` with source `Ccs`.
//!
//! Each `vector` holds the current into the load for one input slew and one load. The charge
//! is the trapezoid integral of the current over the time axis of the vector, and the fraction
//! of the swing made is the charge over `load * swing` (Garyfallou et al. 2021, Alg. 2, steps 5
//! and 6). The time and the current are read at fixed fractions of the swing by linear
//! interpolation between the two samples around the first crossing.
//!
//! The checks are those of the CCS timing characterization guide (CCST-3.4): the integrated
//! vector reaches the rail (sections 6.7 and 7), the reference times of one slew are equal and
//! not negative (sections 2.6 and 2.7), and the vectors lie on the axes of the delay tables. An
//! arc and edge that fails a check has no CCS waveform and gets the reason as a `WaveAbsent`
//! value, never half of the vectors.
//!
//! The current keeps the sign of the library: negative for a falling output. The sets of the
//! levels are per edge: the three thresholds of the edge as a fraction of the swing made, and
//! 0.05 to 0.95 in steps of 0.1.

use std::cell::OnceCell;

use sc_db::library::{
    DriverWaves, Nldm, Table as DbTable, TableVar, Thresholds, WaveAbsent, WaveSource,
};
use sc_liberty::{CurrentVector, Library, OutputCurrent, Timing};

use crate::codes::{LB0161, LB0162, LB0163};
use crate::ctx::Ctx;
use crate::units::LibertyUnits;

/// The fraction of the swing every integrated vector must reach: the top level of the grid.
const RAIL: f64 = 0.95;

/// The slack of the rail check, for the rounding of the integral.
const RAIL_TOLERANCE: f64 = 1e-9;

/// The conversions of the CCS data of one Liberty file.
#[derive(Clone, Copy)]
pub(crate) struct Units {
    current: crate::pads::Scale,
    /// The swing in V: `nom_voltage`.
    swing_v: f64,
}

/// The conversions of a file, each made once when first needed.
pub(crate) struct Lazy {
    /// The conversion of the CCS data, made when the first CCS group is met. `None` after
    /// `LB0161`, `LB0162` or the error of a unit.
    ccs: OnceCell<Option<Units>>,
    /// The swing in V of the fitted waveforms, made when the first edge has no CCS waveform.
    /// `None` after `LB0163` or the error of a unit.
    swing: OnceCell<Option<f64>>,
}

impl Lazy {
    pub(crate) fn new() -> Self {
        Lazy {
            ccs: OnceCell::new(),
            swing: OnceCell::new(),
        }
    }
}

impl Units {
    fn of(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<Units> {
        let Some(current) = crate::pads::current_scale(lib, file, ctx)? else {
            ctx.emit(
                LB0161,
                format!(
                    "{file}: output current vectors and no current_unit; the reference gives no default (Liberty RM R-2020.09 p22)"
                ),
                Some(lib.span.loc(file)),
            );
            return None;
        };
        let volt = crate::pads::voltage_scale(lib, file, ctx)?;
        let Some(n) = &lib.nom_voltage else {
            ctx.emit(
                LB0162,
                format!(
                    "{file}: output current vectors and no nom_voltage, so the swing is not known"
                ),
                Some(lib.span.loc(file)),
            );
            return None;
        };
        let swing_v = volt.apply(&n.value);
        if !(swing_v.is_finite() && swing_v > 0.0) {
            ctx.emit(
                LB0162,
                format!("{file}: nom_voltage {swing_v} V is not a positive swing"),
                Some(n.span.loc(file)),
            );
            return None;
        }
        Some(Units { current, swing_v })
    }
}

/// The output edge of a waveform.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Rise,
    Fall,
}

/// What the conversion of one Liberty file needs.
pub(crate) struct Source<'a> {
    pub(crate) lib: &'a Library,
    pub(crate) file: &'a str,
    pub(crate) units: LibertyUnits,
    pub(crate) thresholds: &'a Thresholds,
    pub(crate) lazy: &'a Lazy,
}

/// Sets the waves and the reasons of the two output edges of `nldm` from the groups of `t`.
///
/// An edge has a driver when its delay table exists; an edge without one gets neither wave nor
/// reason. The record is not yet shared, so this runs before the interner.
pub(crate) fn attach(src: &Source<'_>, t: &Timing, nldm: &mut Nldm, ctx: &mut Ctx) {
    for (edge, group) in [
        (Edge::Rise, &t.output_current_rise),
        (Edge::Fall, &t.output_current_fall),
    ] {
        let (delay, slew) = match edge {
            Edge::Rise => (&nldm.cell_rise, &nldm.rise_transition),
            Edge::Fall => (&nldm.cell_fall, &nldm.fall_transition),
        };
        let Some(delay) = delay else {
            continue;
        };
        let result = match group {
            None => Err(WaveAbsent::NoCcs),
            Some(g) => match src
                .lazy
                .ccs
                .get_or_init(|| Units::of(src.lib, src.file, ctx))
            {
                None => Err(WaveAbsent::NoCcs),
                Some(conv) => build(src, conv, edge, g, delay, slew.as_ref()),
            },
        };
        // An edge with no CCS waveform gets the fitted driver and keeps the reason; one that
        // the fit cannot solve has none, and says at which grid point.
        let (wave, why) = match result {
            Ok(w) => (Some(w), None),
            Err(why) => match fitted(src, edge, delay, slew.as_ref(), ctx) {
                Fitted::Wave(w) => (Some(w), Some(why)),
                Fitted::NoSolution { slew, load } => {
                    (None, Some(WaveAbsent::FitNoSolution { slew, load }))
                }
                Fitted::Skipped => (None, Some(why)),
            },
        };
        match edge {
            Edge::Rise => {
                nldm.rise_wave = wave;
                nldm.rise_wave_why = why;
            }
            Edge::Fall => {
                nldm.fall_wave = wave;
                nldm.fall_wave_why = why;
            }
        }
    }
}

/// What the fit made of an edge.
enum Fitted {
    Wave(DriverWaves),
    NoSolution {
        slew: u16,
        load: u16,
    },
    /// The edge cannot be fitted: no slew table, tables not on one grid of slew and load, or
    /// no swing. The reason of the CCS source stays.
    Skipped,
}

/// The swing of the fit in V: `nom_voltage`. `LB0163` once per file when it is not usable.
fn swing(src: &Source<'_>, ctx: &mut Ctx) -> Option<f64> {
    *src.lazy.swing.get_or_init(|| {
        let volt = crate::pads::voltage_scale(src.lib, src.file, ctx)?;
        let swing = src.lib.nom_voltage.as_ref().map(|n| volt.apply(&n.value));
        if swing.is_some_and(|v| v.is_finite() && v > 0.0) {
            return swing;
        }
        ctx.emit(
            LB0163,
            format!(
                "{}: no usable nom_voltage, so the swing is not known and the edges with no CCS waveform have no fitted driver",
                src.file
            ),
            Some(src.lib.span.loc(src.file)),
        );
        None
    })
}

fn fitted(
    src: &Source<'_>,
    edge: Edge,
    delay: &DbTable,
    slew: Option<&DbTable>,
    ctx: &mut Ctx,
) -> Fitted {
    let Some(slew) = slew else {
        return Fitted::Skipped;
    };
    if grid(delay).is_none() || grid(delay) != grid(slew) {
        return Fitted::Skipped;
    }
    let Some(swing) = swing(src, ctx) else {
        return Fitted::Skipped;
    };
    match crate::driver_fit::fit(src.thresholds, edge, delay, slew, swing) {
        Ok(w) => Fitted::Wave(w),
        Err((i, j)) => Fitted::NoSolution {
            slew: u16::try_from(i).unwrap_or(u16::MAX),
            load: u16::try_from(j).unwrap_or(u16::MAX),
        },
    }
}

/// The levels of an edge: the three thresholds as fractions of the swing made, the inner
/// vertices of the waveform solve (halfway between the lower slew and the output threshold, and
/// the two thirds points between the output and the upper slew threshold, so the solve reads
/// them and does not interpolate), and 0.05 to 0.95 in steps of 0.1, sorted and without equal
/// entries.
pub(crate) fn levels(th: &Thresholds, edge: Edge) -> Vec<f64> {
    let (a, b, c) = marks(th, edge);
    let third = (c - b) / 3.0;
    let mut v: Vec<f64> = [a, b, c, f64::midpoint(a, b), b + third, b + 2.0 * third]
        .into_iter()
        .chain((0..10).map(|k| 0.05 + 0.1 * f64::from(k)))
        .filter(|l| l.is_finite() && *l > 0.0 && *l < 1.0)
        .collect();
    v.sort_by(f64::total_cmp);
    v.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    v
}

/// The lower slew, output and upper slew thresholds of an edge as fractions of the swing made,
/// in increasing order (a fall counts from the high rail, so its lower slew threshold is the
/// larger fraction).
pub(crate) fn marks(th: &Thresholds, edge: Edge) -> (f64, f64, f64) {
    let (lo, out, hi) = match edge {
        Edge::Rise => (
            th.slew_lower_rise_pct,
            th.output_rise_pct,
            th.slew_upper_rise_pct,
        ),
        Edge::Fall => (
            th.slew_lower_fall_pct,
            th.output_fall_pct,
            th.slew_upper_fall_pct,
        ),
    };
    let made = |pct: f64| match edge {
        Edge::Rise => pct / 100.0,
        Edge::Fall => 1.0 - pct / 100.0,
    };
    match edge {
        Edge::Rise => (made(lo), made(out), made(hi)),
        Edge::Fall => (made(hi), made(out), made(lo)),
    }
}

/// The axes of a delay table: input slew then load, both present.
pub(crate) fn grid(t: &DbTable) -> Option<(&[f64], &[f64])> {
    (t.var_1 == Some(TableVar::InputSlewPs) && t.var_2 == Some(TableVar::LoadFf))
        .then_some((t.index_1.as_slice(), t.index_2.as_slice()))
}

/// One vector read in ps, fF and mA.
struct Vec1 {
    slew: f64,
    load: f64,
    reference: f64,
    time: Vec<f64>,
    current: Vec<f64>,
}

/// A vector on its own axes, or `None` when it has no single slew, no single load, no time
/// axis of the length of its values or no reference time.
fn read_vector(lib: &Library, units: LibertyUnits, u: &Units, v: &CurrentVector) -> Option<Vec1> {
    let one = |i: &Option<Vec<sc_text::num::Num>>, exp: i32| match i.as_deref() {
        Some([n]) => Some(n.scaled(exp)),
        _ => None,
    };
    let slew = one(&v.index_1, units.time_exp10)?;
    let load = one(&v.index_2, units.cap_exp10)?;
    let template = || {
        let name = v.template.as_deref()?;
        lib.output_current_templates.iter().find(|t| t.name == name)
    };
    let times = v
        .index_3
        .as_deref()
        .or_else(|| template().and_then(|t| t.index.get(2).map(Vec::as_slice)))?;
    let time: Vec<f64> = times.iter().map(|n| n.scaled(units.time_exp10)).collect();
    let current: Vec<f64> = v.values.iter().map(|n| u.current.apply(n)).collect();
    let reference = v.reference_time.as_ref()?.value.scaled(units.time_exp10);
    (time.len() == current.len()
        && time.len() >= 2
        && time.iter().chain(&current).all(|x| x.is_finite())
        && time.windows(2).all(|w| w[0] < w[1]))
    .then_some(Vec1 {
        slew,
        load,
        reference,
        time,
        current,
    })
}

#[allow(
    clippy::float_cmp,
    reason = "the axes and the reference times are the same text scaled the same way, so they are equal exactly or not equal"
)]
fn build(
    src: &Source<'_>,
    conv: &Units,
    edge: Edge,
    group: &OutputCurrent,
    delay: &DbTable,
    transition: Option<&DbTable>,
) -> Result<DriverWaves, WaveAbsent> {
    // The axes: the delay and transition tables are on one grid of slew and load, and there is
    // one vector for each point of it.
    let (slew, load) = grid(delay).ok_or(WaveAbsent::CcsAxes)?;
    if transition.is_some_and(|t| grid(t) != Some((slew, load))) {
        return Err(WaveAbsent::CcsAxes);
    }
    let mut at: Vec<Option<Vec1>> = (0..slew.len() * load.len()).map(|_| None).collect();
    for v in &group.vectors {
        let vec = read_vector(src.lib, src.units, conv, v).ok_or(WaveAbsent::CcsAxes)?;
        let (Some(i), Some(j)) = (
            slew.iter().position(|s| *s == vec.slew),
            load.iter().position(|c| *c == vec.load),
        ) else {
            return Err(WaveAbsent::CcsAxes);
        };
        let slot = &mut at[i * load.len() + j];
        if slot.is_some() {
            return Err(WaveAbsent::CcsAxes);
        }
        *slot = Some(vec);
    }
    let vectors: Vec<Vec1> = at
        .into_iter()
        .collect::<Option<_>>()
        .ok_or(WaveAbsent::CcsAxes)?;
    // The reference time: one value for a slew, not negative.
    let mut reference = Vec::with_capacity(slew.len());
    for row in vectors.chunks(load.len()) {
        let first = row[0].reference;
        if first < 0.0 || row.iter().any(|v| v.reference != first) {
            return Err(WaveAbsent::CcsReference);
        }
        reference.push(if first == 0.0 { 0.0 } else { first });
    }
    // The integration and the levels.
    let levels = levels(src.thresholds, edge);
    let sign = match edge {
        Edge::Rise => 1.0,
        Edge::Fall => -1.0,
    };
    let mut time = Vec::with_capacity(vectors.len() * levels.len());
    let mut current = Vec::with_capacity(vectors.len() * levels.len());
    for v in &vectors {
        let (times, currents) = sample(v, conv.swing_v, sign, &levels)?;
        time.extend(times);
        current.extend(currents);
    }
    let mut wave = DriverWaves {
        slew: slew.to_vec(),
        load: load.to_vec(),
        levels,
        time,
        current,
        reference,
        swing: conv.swing_v,
        source: WaveSource::Ccs,
    };
    wave.normalise_zeros();
    Ok(wave)
}

/// The time and the current of one vector at each level. `CcsRail` when the integrated vector
/// does not reach the top level.
fn sample(
    vect: &Vec1,
    swing: f64,
    sign: f64,
    levels: &[f64],
) -> Result<(Vec<f64>, Vec<f64>), WaveAbsent> {
    let full = vect.load * swing;
    // The fraction made at each sample: the trapezoid integral of the current over the load
    // and the swing. A load that is not positive makes no fraction.
    let mut made = Vec::with_capacity(vect.time.len());
    let mut charge = 0.0;
    made.push(0.0);
    for k in 1..vect.time.len() {
        charge +=
            f64::midpoint(vect.current[k - 1], vect.current[k]) * (vect.time[k] - vect.time[k - 1]);
        made.push(sign * charge / full);
    }
    let top = levels.last().copied().unwrap_or(RAIL).max(RAIL);
    if !full.is_finite() || full <= 0.0 || !made.last().is_some_and(|m| *m >= top - RAIL_TOLERANCE)
    {
        return Err(WaveAbsent::CcsRail);
    }
    let mut times = Vec::with_capacity(levels.len());
    let mut currents = Vec::with_capacity(levels.len());
    for &level in levels {
        // The first sample at or above the level. The first sample is at 0, and the rail check
        // has made a level without a sample at or above it impossible, so the last segment is
        // only a bound for the index.
        let k = made
            .iter()
            .position(|m| *m >= level - RAIL_TOLERANCE)
            .unwrap_or(made.len() - 1)
            .max(1);
        let f = (level - made[k - 1]) / (made[k] - made[k - 1]);
        times.push(vect.time[k - 1] + f * (vect.time[k] - vect.time[k - 1]));
        currents.push(vect.current[k - 1] + f * (vect.current[k] - vect.current[k - 1]));
    }
    Ok((times, currents))
}
