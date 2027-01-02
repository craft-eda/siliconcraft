//! Net wiring: the trees that the wire model measures and the models built on them.
//!
//! - Steiner trees (FLUTE and Prim-Dijkstra) come from the crate `sc-steiner`.
//! - `unit_rc`: the unit resistance and capacitance of the two routing directions.
//! - `elmore`: the RC tree of a net and its Elmore delays.
//! - `loops`: the moments of an RC network with resistor loops.
//! - `pi`: the pi model of the driving-point admittance of an RC tree.
//! - `ceff`: the effective capacitance a driver sees.
//! - `sink`: the delay and slew at a sink.
//! - `shape`: the driving-point waveform of the waveform model through the pole of a sink.
//! - `wave`: the driver waveform on a pi model (correlate mode).
//! - `cache`: the per-net results.
//!
//! The design page "Delay calculation" gives the decisions and their evidence.

pub mod c_table;
pub mod cache;
pub mod ceff;
pub mod detour;
pub mod elmore;
pub mod loops;
pub mod pi;
pub mod shape;
pub mod shape_cache;
pub mod sink;
pub mod unit_rc;
pub mod wave;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;

use crate::codes::{
    CEFF_FALLBACK, CEFF_NO_CONVERGE, CEFF_NO_TABLE, DRIVE_RES, DRIVER_WAVE, PI_FALLBACK,
    PIN_UNPLACED, SINK_FALLBACK, STORED_RC_LOOP, STORED_RC_UNUSABLE, WAVE_ABOVE, WAVE_BELOW,
    WAVE_EXTRAPOLATION, WAVE_NO_CONVERGE, WAVE_NO_WAVE, WAVE_OUT_OF_RANGE, WAVE_SHAPE,
    WAVE_SLEW_ABOVE, WAVE_SLEW_BELOW, WAVE_SLEW_EXTRAPOLATION, WAVE_THRESHOLDS, WIRE_BOUND,
    WIRE_NOT_PLACED,
};

/// Why a simpler model stood in for the one that was asked for. Each reason has its own note
/// code; the caller counts them with a [`FallbackLog`] and reports them at the end of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// The moments gave a pi with a negative or non-finite element: the driver sees the total
    /// capacitance (`TIM0405`).
    Pi = 0,
    /// A value of the effective-capacitance solve was not finite, or the Jacobian of its inner
    /// solve was singular: the driver sees the total capacitance (`TIM0406`).
    Ceff = 1,
    /// A sink waveform crossing was not finite: Elmore delay and driver slew (`TIM0407`).
    Sink = 2,
    /// The effective-capacitance iteration ended above its tolerance (the best iterate is
    /// used), or its inner solve did not converge (the total capacitance is used) (`TIM0409`).
    CeffNoConverge = 3,
    /// The delay table has no value at a load of the solve: the driver sees the total
    /// capacitance (`TIM0410`).
    CeffNoTable = 4,
    /// A high-fanout net has the strip bound of its wire instead of a Steiner tree
    /// (`TIM0419`, `para::bounded_wire`).
    Bound = 5,
    /// The driving-point waveform of the effective-capacitance model could not be measured:
    /// the driver slew is the table at the effective capacitance (`TIM0420`).
    DriverWave = 6,
    /// No arc of the driver gave a usable driver resistance: the driving point of the sink
    /// waveform is the ramp of the driver slew (`TIM0422`).
    DriveRes = 7,
    /// A stored RC network of the net does not reach all its pins: the net is timed with the
    /// estimate of the wire knob (`TIM0423`).
    StoredRc = 8,
    /// The arc of the driver has no waveform for the edge: the effective capacitance model of
    /// DMP96 times it (`TIM0430`).
    WaveNoWave = 9,
    /// The input slew of the waveform solve lies outside its axis, or a threshold outside the
    /// levels: the effective capacitance model times the driver (`TIM0431`).
    WaveRange = 10,
    /// The waveform solve did not converge: the effective capacitance model times the driver
    /// (`TIM0432`).
    WaveNoConverge = 11,
    /// The thresholds of the driver pin are not usable for the waveform solve: the effective
    /// capacitance model times the driver (`TIM0434`).
    WaveThresholds = 12,
    /// No arc of the driver gave a driving-point waveform for the sinks: they see the ramp
    /// behind the driver resistance (`TIM0435`).
    WaveShape = 13,
    /// A lookup of the waveform solve continued the load axis below its first point; the result
    /// is used (`TIM0436`).
    WaveBelow = 14,
    /// A lookup of the waveform solve continued the load axis above its last point; the result
    /// is used (`TIM0437`).
    WaveAbove = 15,
    /// The continuation of the load axis is no waveform (times not increasing with
    /// the level): the effective capacitance model times the driver (`TIM0438`).
    WaveExtrapolation = 16,
    /// A lookup of the waveform solve continued the slew axis below its first point; the result
    /// is used (`TIM0439`).
    WaveSlewBelow = 17,
    /// A lookup of the waveform solve continued the slew axis above its last point; the result
    /// is used (`TIM0440`).
    WaveSlewAbove = 18,
    /// The continuation of the slew axis is no waveform (times not increasing with the level):
    /// the effective capacitance model times the driver (`TIM0441`).
    WaveSlewExtrapolation = 19,
    /// A stored RC network of the net has a loop of resistors; its moments are solved on the
    /// whole network and used (`TIM0455`, `wire::loops`).
    StoredLoop = 20,
}

impl Fallback {
    const ALL: [Fallback; 21] = [
        Fallback::Pi,
        Fallback::Ceff,
        Fallback::Sink,
        Fallback::CeffNoConverge,
        Fallback::CeffNoTable,
        Fallback::Bound,
        Fallback::DriverWave,
        Fallback::DriveRes,
        Fallback::StoredRc,
        Fallback::WaveNoWave,
        Fallback::WaveRange,
        Fallback::WaveNoConverge,
        Fallback::WaveThresholds,
        Fallback::WaveShape,
        Fallback::WaveBelow,
        Fallback::WaveAbove,
        Fallback::WaveExtrapolation,
        Fallback::WaveSlewBelow,
        Fallback::WaveSlewAbove,
        Fallback::WaveSlewExtrapolation,
        Fallback::StoredLoop,
    ];

    fn idx(self) -> usize {
        self as usize
    }

    /// The detail a note shows after the name of a net, for the number a fallback carries (the
    /// residual of a solve that did not converge).
    #[must_use]
    pub fn detail(self, residual: f64) -> String {
        match self {
            Fallback::WaveNoConverge if residual.is_nan() => "no usable iterate".to_owned(),
            Fallback::WaveNoConverge => format!("residual {residual:.3e} of the last trial"),
            _ => format!("residual {residual} fF"),
        }
    }
}

/// The nets that fell back to a simpler model during one run, per reason.
///
/// Record in net order so the first nets named are the same on every run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FallbackLog {
    counts: [u64; 21],
    first: [Vec<String>; 21],
}

/// How many net names a note carries.
const NAMED: usize = 3;

impl FallbackLog {
    /// Records that `net` fell back for `why`.
    pub fn record(&mut self, why: Fallback, net: &str) {
        self.record_with(why, net, None);
    }

    /// Records that `net` fell back for `why`, with a detail (the residual of a solve) that
    /// the note shows after the net name.
    pub fn record_with(&mut self, why: Fallback, net: &str, detail: Option<&str>) {
        let i = why.idx();
        self.counts[i] += 1;
        if self.first[i].len() < NAMED {
            self.first[i].push(match detail {
                Some(d) => format!("{net} ({d})"),
                None => net.to_owned(),
            });
        }
    }

    /// The count of nets that fell back for `why`.
    #[must_use]
    pub fn count(&self, why: Fallback) -> u64 {
        self.counts[why.idx()]
    }

    /// One note per reason that occurred, in the order pi, Ceff, sink, Ceff not converged, Ceff
    /// no table, strip bound, driving-point waveform, driver resistance, stored network, no
    /// driver waveform, waveform out of range, waveform solve not converged, thresholds, sink waveform,
    /// load below the axis, load above the axis, continuation that is no waveform, slew below the axis,
    /// slew above the axis, slew continuation that is no waveform, stored network with a loop.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        Fallback::ALL
            .iter()
            .filter(|w| self.counts[w.idx()] > 0)
            .map(|&w| {
                let (code, what) = match w {
                    Fallback::Pi => (
                        PI_FALLBACK,
                        "nets have a pi model that is not usable and were timed as lumped capacitance",
                    ),
                    Fallback::Ceff => (
                        CEFF_FALLBACK,
                        "nets have an effective capacitance that is not usable and were timed as lumped capacitance",
                    ),
                    Fallback::CeffNoConverge => (
                        CEFF_NO_CONVERGE,
                        "nets have an effective capacitance solve that did not converge in the configured steps",
                    ),
                    Fallback::CeffNoTable => (
                        CEFF_NO_TABLE,
                        "nets have a driver arc with no table value at a load of the effective capacitance solve and were timed as lumped capacitance",
                    ),
                    Fallback::Bound => (
                        WIRE_BOUND,
                        "high-fanout nets have the strip bound of their wire instead of a Steiner tree",
                    ),
                    Fallback::DriverWave => (
                        DRIVER_WAVE,
                        "nets have a driving-point waveform that is not usable and keep the table slew at the effective capacitance",
                    ),
                    Fallback::DriveRes => (
                        DRIVE_RES,
                        "nets have a driver with no usable driver resistance and their sinks see the ramp of the driver slew",
                    ),
                    Fallback::StoredRc => (
                        STORED_RC_UNUSABLE,
                        "nets have a stored RC network that is not a tree reaching every pin and were timed with the estimate",
                    ),
                    Fallback::WaveNoWave => (
                        WAVE_NO_WAVE,
                        "nets have a driver arc with no waveform for the edge and were timed with the effective capacitance model",
                    ),
                    Fallback::WaveRange => (
                        WAVE_OUT_OF_RANGE,
                        "nets have an input slew that is not a number, a slew or a load off an axis of one point, or a threshold outside the levels of the driver waveform and were timed with the effective capacitance model",
                    ),
                    Fallback::WaveNoConverge => (
                        WAVE_NO_CONVERGE,
                        "nets have a driver waveform solve that did not converge and were timed with the effective capacitance model",
                    ),
                    Fallback::WaveThresholds => (
                        WAVE_THRESHOLDS,
                        "nets have a driver pin whose thresholds are not usable for a waveform and were timed with the effective capacitance model",
                    ),
                    Fallback::WaveShape => (
                        WAVE_SHAPE,
                        "nets have a driver with no usable driving-point waveform and their sinks see the ramp behind the driver resistance",
                    ),
                    Fallback::WaveBelow => (
                        WAVE_BELOW,
                        "nets have a driver waveform read below the first load point of the library and continued linearly",
                    ),
                    Fallback::WaveAbove => (
                        WAVE_ABOVE,
                        "nets have a driver waveform read above the last load point of the library and continued linearly",
                    ),
                    Fallback::WaveExtrapolation => (
                        WAVE_EXTRAPOLATION,
                        "nets have a driver waveform whose continuation beyond the load points of the library is no waveform and were timed with the effective capacitance model",
                    ),
                    Fallback::WaveSlewBelow => (
                        WAVE_SLEW_BELOW,
                        "nets have a driver waveform read below the first input slew point of the library and continued linearly",
                    ),
                    Fallback::WaveSlewAbove => (
                        WAVE_SLEW_ABOVE,
                        "nets have a driver waveform read above the last input slew point of the library and continued linearly",
                    ),
                    Fallback::WaveSlewExtrapolation => (
                        WAVE_SLEW_EXTRAPOLATION,
                        "nets have a driver waveform whose continuation beyond the input slew points of the library is no waveform and were timed with the effective capacitance model",
                    ),
                    Fallback::StoredLoop => (
                        STORED_RC_LOOP,
                        "nets have a stored RC network with a loop of resistors and were timed with its moments on the whole network",
                    ),
                    Fallback::Sink => (
                        SINK_FALLBACK,
                        "nets have a sink waveform that is not usable and were timed at their Elmore delay",
                    ),
                };
                Diagnostic::new(
                    code,
                    format!(
                        "{} {what}; first: {}",
                        self.counts[w.idx()],
                        self.first[w.idx()].join(", ")
                    ),
                )
            })
            .collect()
    }
}

/// A pin of a net for the tree builder: its location if placed, its ID and its name.
#[derive(Clone, Debug, PartialEq)]
pub struct NetPin {
    /// The location, `None` for a pin that is not placed.
    pub at: Option<Point>,
    /// The pin ID, the tie-break of the tree builder.
    pub id: u32,
    /// The pin name, for messages.
    pub name: String,
    /// Whether the pin is a port of the design (it has no instance pin ID in a stored network).
    pub port: bool,
}

/// `timing.wire = steiner` needs the fact `placed`.
///
/// # Errors
/// `TIM0404` naming the fact when `placed` is false.
pub fn require_placed(placed: bool) -> Result<(), Diagnostic> {
    if placed {
        Ok(())
    } else {
        Err(Diagnostic::new(
            WIRE_NOT_PLACED,
            "`timing.wire = steiner` needs the fact `placed` and the design does not have it",
        ))
    }
}

/// The tree builder parameters of the wire estimate before routing, from
/// `timing.estimate_tree`: `min_length` gives a FLUTE tree at every degree
/// ([`sc_steiner::SteinerKnobs::min_length`], `timing.pd_degree` and `timing.pd_alpha` are not
/// read), `shallow` the trees of [`pd_knobs`]. Every reader that estimates the wire of a net
/// that is not routed takes this function: the estimator of the timer and the trees of the
/// stage `buffer` and of the rebuffering.
#[must_use]
pub fn steiner_knobs(k: &crate::knobs::TimingKnobs) -> sc_steiner::SteinerKnobs {
    if k.estimate_tree == "shallow" {
        pd_knobs(k)
    } else {
        sc_steiner::SteinerKnobs::min_length()
    }
}

/// The tree builder parameters of `timing.pd_degree` and `timing.pd_alpha`: a FLUTE tree up to
/// the degree and a Prim-Dijkstra tree above it. The topology of the global router and of its
/// estimate and the stage wire of the clock tree builders read the two knobs for every value
/// of `timing.estimate_tree`, so a routing result and a built clock tree do not depend on the
/// choice of the estimate.
#[must_use]
pub fn pd_knobs(k: &crate::knobs::TimingKnobs) -> sc_steiner::SteinerKnobs {
    sc_steiner::SteinerKnobs::new(
        usize::try_from(k.pd_degree).unwrap_or(usize::MAX),
        k.pd_alpha,
    )
}

/// The note (`TIM0448`) of a timer whose estimate is the minimum-length tree while
/// `timing.pd_degree` or `timing.pd_alpha` is not at its default: the estimate does not read
/// the value. `None` under `shallow` and at the defaults.
#[must_use]
pub fn pd_unread(k: &crate::knobs::TimingKnobs) -> Option<Diagnostic> {
    let d = crate::knobs::TimingKnobs::default();
    let mut set = Vec::new();
    if k.pd_degree != d.pd_degree {
        set.push(format!("`timing.pd_degree` = {}", k.pd_degree));
    }
    if k.pd_alpha.to_bits() != d.pd_alpha.to_bits() {
        set.push(format!("`timing.pd_alpha` = {}", k.pd_alpha));
    }
    if set.is_empty() || k.estimate_tree == "shallow" {
        return None;
    }
    Some(Diagnostic::new(
        crate::codes::PD_UNREAD,
        format!(
            "{} {} set and `timing.estimate_tree` is `min_length`: the wire estimate of the timer \
             builds a minimum-length tree at every degree and does not read {}; the value applies \
             to the topology of the global router and to the clock tree builders, and to the \
             estimate only under `timing.estimate_tree = shallow`",
            set.join(" and "),
            if set.len() == 1 { "is" } else { "are" },
            if set.len() == 1 { "it" } else { "them" }
        ),
    ))
}

/// The located pins of net `net` for [`sc_steiner::steiner`], the driver first.
///
/// # Errors
/// `TIM0401` naming the first pin without a location.
pub fn located_pins(net: &str, pins: &[NetPin]) -> Result<Vec<(Point, u32)>, Diagnostic> {
    pins.iter()
        .map(|p| {
            p.at.map(|at| (at, p.id)).ok_or_else(|| {
                Diagnostic::new(
                    PIN_UNPLACED,
                    format!("pin `{}` of net `{net}` has no location", p.name),
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steiner_without_placed_is_tim0404() {
        assert!(require_placed(true).is_ok());
        let e = require_placed(false).unwrap_err();
        assert_eq!(*e.code(), WIRE_NOT_PLACED);
        assert!(e.message.contains("`placed`"), "{}", e.message);
    }

    #[test]
    fn unplaced_pin_under_steiner_is_tim0401() {
        let pin = |at: Option<(i32, i32)>, id, name: &str| NetPin {
            at: at.map(|(x, y)| Point { x, y }),
            id,
            name: name.to_owned(),
            port: false,
        };
        let ok = located_pins(
            "n1",
            &[pin(Some((1, 2)), 7, "u1/Y"), pin(Some((3, 4)), 8, "u2/A")],
        );
        assert_eq!(
            ok.unwrap(),
            vec![(Point { x: 1, y: 2 }, 7), (Point { x: 3, y: 4 }, 8)]
        );
        let e = located_pins(
            "n1",
            &[
                pin(Some((1, 2)), 7, "u1/Y"),
                pin(None, 8, "u2/A"),
                pin(None, 9, "u3/A"),
            ],
        )
        .unwrap_err();
        assert_eq!(*e.code(), PIN_UNPLACED);
        assert_eq!(e.message, "pin `u2/A` of net `n1` has no location");
    }

    #[test]
    fn a_solve_that_did_not_converge_has_its_own_note_with_the_residual() {
        let mut log = FallbackLog::default();
        log.record_with(Fallback::CeffNoConverge, "n7", Some("residual 0.87 fF"));
        log.record_with(Fallback::CeffNoConverge, "n9", Some("residual 2.1 fF"));
        let notes = log.notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(*notes[0].code(), crate::codes::CEFF_NO_CONVERGE);
        assert_eq!(
            notes[0].message,
            "2 nets have an effective capacitance solve that did not converge in the configured \
             steps; first: n7 (residual 0.87 fF), n9 (residual 2.1 fF)"
        );
        // It is not the note of a solve that could not run.
        assert_eq!(log.count(Fallback::Ceff), 0);
    }

    #[test]
    fn a_sink_waveform_that_is_not_finite_is_tim0407_with_the_net_named() {
        use crate::Rf;
        use crate::delay::PinThr;
        let thr = PinThr {
            input: [50.0; 2],
            output: [50.0; 2],
            slew_lower: [20.0; 2],
            slew_upper: [80.0; 2],
            derate: 1.0,
        };
        // A NaN Elmore delay is not below the limits of the shortcut, so the waveform is
        // solved and refused: the sink keeps its Elmore delay and the driver slew.
        let ramp = || {
            Ok(sink::Drive {
                rd: 0.0,
                pi: pi::Pi::lumped(0.0),
                shape: None,
            })
        };
        let o = sink::sink_ceff(f64::NAN, 30.0, ramp, &thr, &thr, Rf::Rise);
        assert_eq!(o.fallback, Some(Fallback::Sink));
        let mut log = FallbackLog::default();
        log.record(o.fallback.unwrap(), "net_a");
        log.record(Fallback::Sink, "net_b");
        let notes = log.notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "TIM0407");
        assert_eq!(
            notes[0].message,
            "2 nets have a sink waveform that is not usable and were timed at their Elmore \
             delay; first: net_a, net_b"
        );
    }

    #[test]
    fn a_driver_with_no_resistance_is_its_own_note() {
        let mut log = FallbackLog::default();
        log.record(Fallback::DriveRes, "net_a");
        let notes = log.notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "TIM0422");
        assert_eq!(
            notes[0].message,
            "1 nets have a driver with no usable driver resistance and their sinks see the ramp \
             of the driver slew; first: net_a"
        );
    }

    #[test]
    fn fallback_notes_count_per_reason_and_name_the_first_nets() {
        let mut log = FallbackLog::default();
        assert_eq!(log.notes().len(), 0);
        for n in ["a", "b", "c", "d"] {
            log.record(Fallback::Ceff, n);
        }
        log.record(Fallback::Pi, "z");
        assert_eq!(log.count(Fallback::Ceff), 4);
        let notes = log.notes();
        assert_eq!(notes.len(), 2);
        assert_eq!(*notes[0].code(), PI_FALLBACK);
        assert!(notes[0].message.starts_with("1 nets have a pi model"));
        assert!(notes[0].message.ends_with("first: z"));
        assert_eq!(*notes[1].code(), CEFF_FALLBACK);
        assert!(
            notes[1].message.starts_with("4 nets"),
            "{}",
            notes[1].message
        );
        assert!(
            notes[1].message.ends_with("first: a, b, c"),
            "{}",
            notes[1].message
        );
    }
}
