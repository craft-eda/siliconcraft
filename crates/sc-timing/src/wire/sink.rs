//! The delay and slew at a sink of a net.
//!
//! The wire delay of a sink is its Elmore delay `T`, the time constant of the one-pole
//! approximation of its voltage transfer (O'Brien and Savarino, ICCAD 1989, eq. 2 and 3, p.
//! 395).
//!
//! - `lumped` (a port with no driver model): the slew is the driver slew plus
//!   `T ln((1 - p_l)/(1 - p_h))` and the delay `T ln(1/(1 - p_in))`, the times a one-pole
//!   response to a step takes between the thresholds of the sink pin; `p` is the fraction of
//!   the swing made (so a falling edge uses `1 - p` of its percentages).
//! - `ceff`: the waveform at the sink is the source of the driver model (a saturated ramp
//!   behind the driver resistance `Rd`) through the transfer to the driving point and then
//!   through the pole of the sink. Dartu, Menezes and Pileggi (IEEE TCAD 15(5), 1996, sec. IV-C,
//!   p. 550) get the fan-out waveforms by convolving the transfer from the source to the driving
//!   point, `H_B'B`, with that from the driving point to the fan-out, `H_BC`. Here `H_B'B` is
//!   the two-pole response of `Rd` into the pi model (the one the driver slew is measured on,
//!   [`super::ceff`]) and `H_BC` the Elmore pole of the sink. The driving point is the
//!   capacitor `Rd` into the total load when the pi has no resistance to speak of
//!   (`R < 1e-3 Rd` or `C1 < 1e-3 C2`), the node between `Rd` and `R` when `C2 < 1e-3 C1`, and
//!   the ramp itself when `Rd` is 0 (a port with no driving cell).
//!
//! What is ours:
//! - The sink sees only the merged slew of the driver pin, not the ramp of one arc. The ramp is
//!   the one whose response at the driving point takes the driver slew (times the slew derate)
//!   between the slew thresholds of the driver pin, found by bisection with regula falsi steps
//!   (Illinois) on its duration. A driver slew below the span of the step response gives the
//!   step (no ramp has that span).
//! - The slew is the driver slew, converted to the table convention of the sink pin when the two
//!   pins have other slew thresholds or derate ([`slew_scale`]), plus the growth of the span from the driving point to the
//!   sink, both measured between the slew thresholds of the sink pin and divided by its derate,
//!   never below that base; a pole of 0 gives the driver slew bit for bit. The delay is the
//!   crossing of the input threshold of the sink pin at the sink minus the crossing of the output
//!   threshold of the driver pin at the driving point.
//! - An Elmore delay below `1e-3` of the driver slew gives wire delay = Elmore delay and the
//!   driver slew (the shortcut of `OpenSTA`, a behavioural reference only).

use std::sync::atomic::{AtomicBool, Ordering};

use super::Fallback;
use super::ceff::{Response, progress};
use super::pi::Pi;
use super::shape::Shape;
use crate::delay::PinThr;
use crate::types::Rf;

/// The delay and slew at a sink, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkOut {
    /// The wire delay from the driver output to the sink.
    pub delay: f64,
    /// The slew at the sink.
    pub slew: f64,
    /// Why the Elmore delay and the driver slew stand in for the waveform, if they do.
    pub fallback: Option<Fallback>,
}

/// Whether two pins measure slews the same way: the same slew thresholds and derate. The
/// input and output thresholds do not enter the slew; the fast path of a library with one
/// threshold set.
#[must_use]
pub fn same_slew_rule(a: &PinThr, b: &PinThr) -> bool {
    let bits = |x: [f64; 2], y: [f64; 2]| {
        x[0].to_bits() == y[0].to_bits() && x[1].to_bits() == y[1].to_bits()
    };
    bits(a.slew_lower, b.slew_lower)
        && bits(a.slew_upper, b.slew_upper)
        && a.derate.to_bits() == b.derate.to_bits()
}

/// The factor that turns a slew of a table of the driver pin `drv` into a slew of a table of the
/// sink pin `sink`, for edge `rf`: the waveform is the same, only the thresholds it is measured
/// between and the derate that the library applies differ. A library slew is the span between the
/// slew thresholds divided by the derate, so the factor is
/// `(sink span / sink derate) / (driver span / driver derate)`. It is exactly 1 when the two
/// pins have the same slew rule ([`same_slew_rule`]), so a library with one threshold set is
/// timed as before.
#[must_use]
pub fn slew_scale(drv: &PinThr, sink: &PinThr, rf: Rf) -> f64 {
    if same_slew_rule(drv, sink) {
        return 1.0;
    }
    let (d, s) = (progress(drv, rf), progress(sink, rf));
    ((s.hi - s.lo) / sink.derate) / ((d.hi - d.lo) / drv.derate)
}

/// The delay between the output threshold of the driver pin and the input threshold of the sink
/// pin for a ramp of slew `drv_slew` (a slew of the driver's table) that crosses with no wire in
/// between: zero when the two pins have the same slew rule (a single threshold set), else the
/// time the ramp takes between the two thresholds. Negative when the sink threshold comes first. (A library with
/// one set keeps its delays: the shift belongs to a hop between two sets.)
#[must_use]
pub fn ramp_shift(drv: &PinThr, sink: &PinThr, drv_slew: f64, rf: Rf) -> f64 {
    if same_slew_rule(drv, sink) {
        return 0.0;
    }
    let (d, s) = (progress(drv, rf), progress(sink, rf));
    let full = drv_slew * drv.derate / (d.hi - d.lo);
    (s.inp - d.out) * full
}

/// The sink of a `lumped` net with Elmore delay `elmore`, driver slew `drv_slew` and edge `rf`,
/// at the sink pin with thresholds `sink`, the driver pin having thresholds `drv`. The slew is
/// the driver slew in the table convention of the sink, plus the growth of the one-pole
/// response; the delay is that of the pole plus the ramp shift of the thresholds.
#[must_use]
pub fn sink_lumped(elmore: f64, drv_slew: f64, drv: &PinThr, sink: &PinThr, rf: Rf) -> SinkOut {
    let s = progress(sink, rf);
    SinkOut {
        delay: elmore * (1.0 / (1.0 - s.inp)).ln() + ramp_shift(drv, sink, drv_slew, rf),
        slew: drv_slew * slew_scale(drv, sink, rf) + elmore * ((1.0 - s.lo) / (1.0 - s.hi)).ln(),
        fallback: None,
    }
}

/// The steps of the search for the ramp, and the residual (a fraction of the driver slew) and
/// the bracket (a fraction of its first width) at which it stops. Proposed, not measured: the
/// tests compare the result with a long bisection.
const RAMP_STEPS: u32 = 60;
const RAMP_SETTLED: f64 = 1e-7;
const RAMP_WIDTH: f64 = 1e-12;

/// The driver resistance and the pi model of the net, for [`sink_ceff`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drive {
    /// `Rd` of the driver in kOhm (eq. 22 of DMP96); 0 for an ideal ramp (a port with no
    /// driving cell).
    pub rd: f64,
    /// The pi model of the net for the edge at the sinks.
    pub pi: Pi,
    /// The driving-point waveform of the waveform model ([`Shape`]) in place of the ramp behind
    /// `Rd`; `None` for the model of DMP96. A single ramp is the ramp of `Rd = 0`.
    pub shape: Option<Shape>,
}

/// The sink of a net with a driving-point waveform: the driver slew `drv_slew` is the merged slew
/// of the driver pin, `shape` the waveform of the driving point, `drv` and `sink` the thresholds of
/// the pins, `elmore` the Elmore delay of the sink and `rf` the edge at the sink. The shape is
/// stretched in time until it takes the driver slew between the slew thresholds of the driver
/// pin, then passed through the pole of the sink ([`super::shape`]). The slew and the delay are
/// read as for the ramp of `Rd` (see the module notes): the slew is the driver slew plus the
/// growth of the span between the slew thresholds of the sink pin, and the delay is the crossing of
/// the input threshold of the sink pin at the sink less that of the output threshold of the driver
/// pin at the driving point. `None` when a crossing is not finite.
/// Whether the sink slew of a waveform is at least the driver slew (the default). A measurement
/// switch of the rescore harness (`bench timing-spice --rescore --no-sink-floor`), never a knob:
/// a far end whose span is shorter than the near end's then shows its own slew. It is process
/// state, set once before any timing runs.
static SINK_FLOOR: AtomicBool = AtomicBool::new(true);

/// Sets whether the sink slew of a waveform is floored at the driver slew (see [`SINK_FLOOR`]).
/// For the rescore harness only.
#[doc(hidden)]
pub fn set_sink_floor(on: bool) {
    SINK_FLOOR.store(on, Ordering::Relaxed);
}

fn sink_shaped(
    elmore: f64,
    drv_slew: f64,
    shape: &Shape,
    drv: &PinThr,
    sink: &PinThr,
    rf: Rf,
) -> Option<(f64, f64)> {
    let (d, s) = (progress(drv, rf), progress(sink, rf));
    let want = drv_slew * drv.derate;
    let shape = shape.stretched(d.lo, d.hi, want)?;
    let at_sink = shape.through(elmore);
    let point_span = shape.crossing(s.hi) - shape.crossing(s.lo);
    let span = at_sink.crossing(s.hi) - at_sink.crossing(s.lo);
    let base = drv_slew * slew_scale(drv, sink, rf);
    let grown = base + (span - point_span) / sink.derate;
    let slew = if SINK_FLOOR.load(Ordering::Relaxed) {
        grown.max(base)
    } else {
        grown
    };
    let delay = at_sink.crossing(s.inp) - shape.crossing(d.out);
    (delay.is_finite() && slew.is_finite()).then_some((delay, slew))
}

/// The sink of a `ceff` net: the driver slew `drv_slew` is that of the driver pin (the delay of
/// the driver is not needed, the wire delay is relative to it), `drive` the driver resistance
/// and the pi of the net, asked for only when the waveform is needed (`Err` gives the fallback
/// of the resistance and the ramp of `Rd = 0`), `drv` the thresholds of the driver pin, `sink`
/// those of the sink pin (with the library slew derate), `elmore` the Elmore delay of the sink
/// and `rf` the edge at the sink.
#[must_use]
pub fn sink_ceff(
    elmore: f64,
    drv_slew: f64,
    drive: impl FnOnce() -> Result<Drive, (Drive, Fallback)>,
    drv: &PinThr,
    sink: &PinThr,
    rf: Rf,
) -> SinkOut {
    // The driver slew in the table convention of the sink.
    let base = drv_slew * slew_scale(drv, sink, rf);
    let bypass = SinkOut {
        delay: elmore + ramp_shift(drv, sink, drv_slew, rf),
        slew: base,
        fallback: None,
    };
    if elmore <= 0.0 || elmore < 1e-3 * drv_slew {
        return bypass;
    }
    let (mut drive, noted) = match drive() {
        Ok(d) => (d, None),
        Err((d, f)) => (d, Some(f)),
    };
    if let Some(shape) = drive.shape {
        if shape.is_ramp() {
            // The ideal driver: the ramp of `Rd = 0`.
            drive.rd = 0.0;
        } else {
            return match sink_shaped(elmore, drv_slew, &shape, drv, sink, rf) {
                Some((delay, slew)) => SinkOut {
                    delay,
                    slew,
                    fallback: noted,
                },
                None => SinkOut {
                    fallback: Some(Fallback::Sink),
                    ..bypass
                },
            };
        }
    }
    let Some(point) = driving_point(&drive) else {
        return SinkOut {
            fallback: Some(Fallback::Sink),
            ..bypass
        };
    };
    let (d, s) = (progress(drv, rf), progress(sink, rf));
    let want = drv_slew * drv.derate;
    // A step (a driver slew of 0) is a ramp of a millionth of the pole.
    let thr = [d.lo, d.hi, d.out];
    let dt = driver_cached(DriverKey::new(0, &drive, thr, want, 0.0), || {
        ramp_for(&point, d.lo, d.hi, want)
    })
    .max(1e-6 * elmore);
    let at_sink = point.through(elmore);
    let span = |r: &Response| r.crossing(s.hi, 0.0, dt) - r.crossing(s.lo, 0.0, dt);
    // The driving point does not depend on the sink: its span and crossing are cached.
    let thr_s = [d.lo, s.lo, s.hi];
    let point_span = driver_cached(DriverKey::new(1, &drive, thr_s, want, dt), || span(&point));
    let grow = (span(&at_sink) - point_span) / sink.derate;
    // `span(&point)` is the driver slew when the pins have the same thresholds and a ramp was
    // found; it is measured all the same, so a step and other thresholds take the same path.
    let slew = (base + grow).max(base);
    let point_out = driver_cached(DriverKey::new(2, &drive, thr, want, dt), || {
        point.crossing(d.out, 0.0, dt)
    });
    let delay = at_sink.crossing(s.inp, 0.0, dt) - point_out;
    if delay.is_finite() && slew.is_finite() {
        SinkOut {
            delay,
            slew,
            fallback: noted,
        }
    } else {
        SinkOut {
            fallback: Some(Fallback::Sink),
            ..bypass
        }
    }
}

/// What a question about the driver side of a net depends on: the kind of question, the driver
/// model, the thresholds, the slew to match and the ramp; not the sink. The sinks of one net,
/// timed one after the other, ask the same questions.
#[derive(Clone, Copy, PartialEq)]
struct DriverKey([u64; 10]);

impl DriverKey {
    fn new(kind: u64, drive: &Drive, thr: [f64; 3], want: f64, dt: f64) -> Self {
        Self([
            kind,
            drive.rd.to_bits(),
            drive.pi.r.to_bits(),
            drive.pi.c1.to_bits(),
            drive.pi.c2.to_bits(),
            thr[0].to_bits(),
            thr[1].to_bits(),
            thr[2].to_bits(),
            want.to_bits(),
            dt.to_bits(),
        ])
    }

    fn slot(&self) -> usize {
        let h = self.0.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, w| {
            (h ^ w).wrapping_mul(0x0100_0000_01b3).rotate_left(23)
        });
        usize::try_from(h % DRIVER_CACHE as u64).unwrap_or(0)
    }
}

type DriverCache = Vec<Option<(DriverKey, f64)>>;

thread_local! {
    static DRIVER_CACHE_CELL: std::cell::RefCell<DriverCache> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Entries of the per-thread cache of the driver side (direct mapped).
const DRIVER_CACHE: usize = 8192;

/// The value of `f` through a per-thread cache. `f` is a pure function of the key, so a hit gives
/// the bits a fresh evaluation gives, at any thread count and order.
fn driver_cached(key: DriverKey, f: impl FnOnce() -> f64) -> f64 {
    let i = key.slot();
    DRIVER_CACHE_CELL.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_empty() {
            c.resize(DRIVER_CACHE, None);
        }
        if let Some((k, v)) = c[i]
            && k == key
        {
            return v;
        }
        let v = f();
        c[i] = Some((key, v));

        v
    })
}

/// Empties the cache of this thread, for the tests.
#[cfg(test)]
fn clear_driver_cache() {
    DRIVER_CACHE_CELL.with(|c| c.borrow_mut().clear());
}

/// The response of the driving point to the source of the driver model: `None` when the
/// poles of the pi behind `Rd` are not two distinct finite reals.
fn driving_point(drive: &Drive) -> Option<Response> {
    let (pi, rd) = (drive.pi, drive.rd);
    // `Rd` that is not a positive number (0 for a port) gives the ramp.
    if rd.is_nan() || rd <= 0.0 {
        return Some(Response::source());
    }
    if pi.r.is_nan() || pi.r < 1e-3 * rd || pi.c1.is_nan() || pi.c1 < 1e-3 * pi.c2 {
        return Some(Response::capacitor(rd, pi.total()));
    }
    Response::driving_point(pi, rd, pi.c2 < 1e-3 * pi.c1)
}

/// The duration of the ramp whose response `r` takes `want` between the fractions `lo` and
/// `hi` of the swing. The span grows with the duration and is `(hi - lo) dt` or more, so the
/// root lies below `want / (hi - lo)`; a span of the step at or above `want` gives a ramp of
/// `1e-3` of that bound, the step for every purpose here. The first trial is the duration at
/// which the spans of the ramp and of the step would add in squares (ours, a guess only: the
/// search keeps its bracket).
#[allow(clippy::many_single_char_names, reason = "the bracket of the search")]
fn ramp_for(r: &Response, lo: f64, hi: f64, want: f64) -> f64 {
    let top = want / (hi - lo);
    if r.poles() == 0 {
        // The source: its span is the ramp's.
        return top;
    }
    let f = |dt: f64| r.crossing(hi, 0.0, dt) - r.crossing(lo, 0.0, dt) - want;
    let (mut a, mut b) = (1e-3 * top, top);
    let mut fa = f(a);
    if fa.is_nan() || fa >= 0.0 {
        // The step is already slower (or a value is not finite, which the caller's crossings
        // show).
        return a;
    }
    let step = fa + want;
    let guess = (want * want - step * step).max(0.0).sqrt() / (hi - lo);
    let mut fb = f(b);
    if fb.is_nan() || fb <= 0.0 {
        // The bound itself (or a value is not finite).
        return b;
    }
    let width = RAMP_WIDTH * (b - a);
    let mut side = 0_i8;
    for k in 0..RAMP_STEPS {
        let mut c = if k == 0 {
            guess
        } else {
            (a * fb - b * fa) / (fb - fa)
        };
        if !(c > a && c < b) {
            c = f64::midpoint(a, b);
        }
        let fc = f(c);
        if !fc.is_finite() || fc.abs() <= RAMP_SETTLED * want {
            return c;
        }
        if fc < 0.0 {
            (a, fa) = (c, fc);
            if side == -1 {
                fb /= 2.0;
            }
            side = -1;
        } else {
            (b, fb) = (c, fc);
            if side == 1 {
                fa /= 2.0;
            }
            side = 1;
        }
        if b - a <= width {
            break;
        }
    }
    f64::midpoint(a, b)
}

#[cfg(test)]
#[path = "sink_tests.rs"]
mod tests;
