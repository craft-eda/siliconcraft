//! Tests of the driver model.
#![allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]

use sc_core::id::LibCellId;
use sc_db::library::{Sense, TableVar};

use super::*;
use crate::delay::testlib::*;
use crate::delay::{DelayMode, calc};

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * b.abs().max(1.0)
}

const S: TableVar = TableVar::InputSlewPs;
const L: TableVar = TableVar::LoadFf;

/// A cell `BUF` whose delay is `10 + 2 C + 0.1 s` and slew `8 + 4 C`, linear in the load so
/// the correlate tables extrapolate exactly.
fn setup() -> (PackedLib, LibCellId) {
    let loads = [0.0, 100.0];
    let slews = [0.0, 100.0];
    let d = |s: f64, c: f64| 10.0 + 2.0 * c + 0.1 * s;
    let sl = |_s: f64, c: f64| 8.0 + 4.0 * c;
    let grid = |f: &dyn Fn(f64, f64) -> f64| -> Vec<f64> {
        slews
            .iter()
            .flat_map(|&s| loads.iter().map(move |&c| (s, c)))
            .map(|(s, c)| f(s, c))
            .collect()
    };
    let m = master(
        "BUF",
        a_y(1.0),
        vec![arc(
            Sense::Positive,
            None,
            nldm(
                table(S, &slews, L, &loads, &grid(&d)),
                table(S, &slews, L, &loads, &grid(&sl)),
            ),
            None,
        )],
    );
    let set = one(vec![m]);
    let id = set.cell("BUF").unwrap();
    let (p, _) = PackedLib::build(&set).unwrap();
    (p, id)
}

fn run_with(pi: Pi, iters: u32, dc: &dyn DelayCalc) -> CeffOut {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    ceff(&p, a, &thr, Rf::Rise, 20.0, pi, dc, iters).unwrap()
}

fn run(pi: Pi, iters: u32) -> CeffOut {
    run_with(pi, iters, calc(DelayMode::Correlate))
}

const PI: Pi = Pi {
    c1: 20.0,
    r: 2.0,
    c2: 5.0,
};

#[test]
fn ceff_capacitive_case_equals_lumped() {
    // No resistance: the driver sees the total, and the table at the total gives the delay
    // and slew: 10 + 2 * 12 + 2 = 36, 8 + 4 * 12 = 56.
    let o = run(Pi::lumped(12.0), 8);
    assert_eq!(o.case, Case::Capacitive);
    assert_eq!(o.c_eff, 12.0);
    assert!(near(o.drv_delay, 36.0) && near(o.drv_slew, 56.0), "{o:?}");
    assert_eq!(o.fallback, None);
    // A resistance far below the driver's is capacitive too.
    let o = run(
        Pi {
            c1: 8.0,
            r: 1e-9,
            c2: 4.0,
        },
        8,
    );
    assert_eq!((o.case, o.c_eff), (Case::Capacitive, 12.0));
}

#[test]
fn single_pole_case_solves_and_shields() {
    // C2 is negligible: one pole, C1 behind Rd + R. A large wire resistance shields C1, so
    // Ceff is well below C1 (it is not C1 whatever R is).
    let at = |r| {
        run(
            Pi {
                c1: 10.0,
                r,
                c2: 1e-4,
            },
            8,
        )
    };
    let (lo, hi) = (at(0.5), at(20.0));
    assert_eq!((lo.case, hi.case), (Case::SinglePole, Case::SinglePole));
    assert_eq!((lo.fallback, hi.fallback), (None, None));
    assert!(
        lo.c_eff < 10.0 && hi.c_eff < lo.c_eff,
        "{} {}",
        lo.c_eff,
        hi.c_eff
    );
    assert!(hi.c_eff < 0.6 * 10.0, "{}", hi.c_eff);
    assert!(near(hi.drv_delay, 10.0 + 2.0 * hi.c_eff + 2.0), "{hi:?}");
}

#[test]
fn full_pi_shields_some_of_the_far_capacitance() {
    let o = run(PI, 8);
    assert_eq!(o.case, Case::Pi);
    assert_eq!(o.fallback, None);
    assert!(o.c_eff > PI.c2 && o.c_eff < PI.total(), "{}", o.c_eff);
    // The delay is the table at the effective capacitance; the slew is the table at the
    // effective capacitance scaled by the driving-point waveform of the pi, which the far
    // capacitance behind the resistance slows down (the next tests pin its value).
    assert!(near(o.drv_delay, 10.0 + 2.0 * o.c_eff + 2.0), "{o:?}");
    assert!(o.drv_slew > 8.0 + 4.0 * o.c_eff, "{o:?}");
    assert_eq!(o.slew_fallback, None);
    assert!(o.residual.abs() < 1e-3 * PI.total(), "{o:?}");
}

/// The node voltages of `Rd - C2 - R - C1` (`C2` at the driving point) driven by a saturated
/// ramp of swing 1 from `t0` lasting `dt`, by explicit steps of `h`: the driving-point voltage at
/// each step. With `pi.c2 = 0` the driving point is the node between `Rd` and `R`; with
/// `pi.r = 0` the load is the capacitor `pi.c2`.
fn integrate_pi(pi: Pi, rd: f64, t0: f64, dt: f64, h: f64, t_end: f64) -> Vec<(f64, f64)> {
    let vs = |t: f64| ((t - t0) / dt).clamp(0.0, 1.0);
    let (mut v2, mut v1) = (0.0, 0.0);
    let mut out = Vec::new();
    // The ramp may start before 0 (the table delay counts from the input), so start at it.
    let mut t = t0.min(0.0);
    while t < t0 + t_end {
        let s = vs(t + 0.5 * h);
        if pi.r == 0.0 {
            // A plain capacitor C2 behind Rd.
            v2 += h * (s - v2) / rd / pi.c2;
        } else if pi.c2 > 0.0 {
            let i_in = (s - v2) / rd;
            let i_r = (v2 - v1) / pi.r;
            v2 += h * (i_in - i_r) / pi.c2;
            v1 += h * i_r / pi.c1;
        } else {
            // No capacitance at the driving point: the current through Rd + R charges C1, and
            // the driving point divides the drop.
            let i = (s - v1) / (rd + pi.r);
            v1 += h * i / pi.c1;
            v2 = s - rd * i;
        }
        t += h;
        out.push((t, v2));
    }
    out
}

/// The first time a sampled waveform reaches `p`, interpolated between the samples.
fn first_crossing(w: &[(f64, f64)], p: f64) -> f64 {
    for k in 1..w.len() {
        let ((ta, va), (tb, vb)) = (w[k - 1], w[k]);
        if va < p && vb >= p {
            return ta + (p - va) / (vb - va) * (tb - ta);
        }
    }
    f64::NAN
}

#[test]
fn the_driving_point_response_matches_a_numerical_integration() {
    let (rd, t0, dt) = (2.0, 3.0, 30.0);
    for pi in [
        PI,
        Pi {
            c1: 10.0,
            r: 0.3,
            c2: 8.0,
        },
    ] {
        let resp = Response::driving_point(pi, rd, false).unwrap();
        let w = integrate_pi(pi, rd, t0, dt, 1e-4, 300.0);
        for p in [0.1, 0.2, 0.5, 0.8, 0.95] {
            let (num, closed) = (first_crossing(&w, p), resp.crossing(p, t0, dt));
            assert!((num - closed).abs() < 1e-3, "{pi:?} {p}: {num} {closed}");
        }
    }
    // The single-pole circuit: C1 behind Rd + R, the driving point between them.
    let one = Pi {
        c1: 20.0,
        r: 2.0,
        c2: 0.0,
    };
    let resp = Response::driving_point(one, rd, true).unwrap();
    let w = integrate_pi(one, rd, t0, dt, 1e-4, 400.0);
    for p in [0.2, 0.5, 0.8] {
        let (num, closed) = (first_crossing(&w, p), resp.crossing(p, t0, dt));
        assert!((num - closed).abs() < 1e-3, "{p}: {num} {closed}");
    }
}

#[test]
fn the_driving_point_response_of_a_pi_without_resistance_is_that_of_its_capacitance() {
    let (rd, t0, dt) = (3.0, 2.0, 40.0);
    let pi = Pi {
        c1: 8.0,
        r: 1e-7,
        c2: 4.0,
    };
    let a = Response::driving_point(pi, rd, false).unwrap();
    let b = Response::capacitor(rd, 12.0);
    for t in [1.0, 5.0, 20.0, 41.0, 60.0, 120.0] {
        let (x, y) = (a.at(t, t0, dt), b.at(t, t0, dt));
        assert!((x - y).abs() < 1e-6, "{t}: {x} {y}");
        // The capacitor is the response of the inner solve of the ramp (eq. 8 to 10).
        let z = ramp_response(t, t0, dt, rd * 12.0);
        assert!((y - z).abs() < 1e-12, "{t}: {y} {z}");
    }
}

/// The driver slew of a resistive pi is the table slew at `Ceff` times the ratio of the
/// slew-threshold spans of the model waveform on the pi and on `Ceff`, both from the ramp of
/// eq. (11) at `Ceff`. The reference ratio comes from a numerical integration of the two
/// circuits.
#[test]
fn the_driver_slew_is_the_table_slew_scaled_by_the_driving_point_waveform() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let dc = calc(DelayMode::Correlate);
    for pi in [PI, Pi { r: 0.4, ..PI }] {
        let o = ceff(&p, a, &thr, Rf::Rise, 20.0, pi, dc, 8).unwrap();
        assert_eq!(
            (o.case, o.fallback, o.slew_fallback),
            (Case::Pi, None, None)
        );
        let fr = progress(&thr, Rf::Rise);
        let at_total = dc.arc(&p, a, 20.0, pi.total(), Rf::Rise).unwrap();
        let rd = driver_resistance(at_total, pi.total(), &fr, thr.derate);
        let model = Model {
            pi,
            rd,
            single: false,
            fr,
            derate: thr.derate,
            inner_steps: INNER_STEPS,
        };
        let tab = dc.arc(&p, a, 20.0, o.c_eff, Rf::Rise).unwrap();
        let (t0, dt) = model.ramp(o.c_eff, tab).unwrap();
        let span = |w: &[(f64, f64)]| first_crossing(w, fr.hi) - first_crossing(w, fr.lo);
        let on_pi = integrate_pi(pi, rd, t0, dt, 1e-4, 600.0);
        let on_c = integrate_pi(Pi::lumped(o.c_eff), rd, t0, dt, 1e-4, 600.0);
        let expect = tab.slew * span(&on_pi) / span(&on_c);
        assert!(
            (o.drv_slew - expect).abs() < 1e-4 * expect,
            "{pi:?}: {} {expect} (table {})",
            o.drv_slew,
            tab.slew
        );
        assert!(o.drv_slew > tab.slew, "{o:?} {tab:?}");
    }
}

/// At the edge of the capacitive case (`R = 1e-3 Rd`) the driver slew does not jump: the model
/// ratio is 1 on a capacitor, so both sides give the table slew at nearly the total load.
#[test]
fn the_driver_slew_is_continuous_at_the_edge_of_the_capacitive_case() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let dc = calc(DelayMode::Correlate);
    let total = PI.total();
    let fr = progress(&thr, Rf::Rise);
    let at_total = dc.arc(&p, a, 20.0, total, Rf::Rise).unwrap();
    let rd = driver_resistance(at_total, total, &fr, thr.derate);
    let at = |r: f64| ceff(&p, a, &thr, Rf::Rise, 20.0, Pi { r, ..PI }, dc, 8).unwrap();
    let (cap, pi) = (at(0.999e-3 * rd), at(1.001e-3 * rd));
    assert_eq!((cap.case, pi.case), (Case::Capacitive, Case::Pi));
    assert!(
        (pi.drv_slew - cap.drv_slew).abs() < 1e-4 * cap.drv_slew,
        "{} {}",
        pi.drv_slew,
        cap.drv_slew
    );
}

/// A driving-point waveform that cannot be measured (here a pi with a resistance that is not a
/// number) keeps the table slew and says so with its own note.
#[test]
fn a_driving_point_waveform_that_cannot_be_measured_is_a_fallback_not_a_quiet_substitution() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let dc = calc(DelayMode::Correlate);
    let tab = dc.arc(&p, a, 20.0, 15.0, Rf::Rise).unwrap();
    let model = Model {
        pi: Pi { r: f64::NAN, ..PI },
        rd: 2.0,
        single: false,
        fr: progress(&thr, Rf::Rise),
        derate: thr.derate,
        inner_steps: INNER_STEPS,
    };
    assert_eq!(
        model.driver_slew(15.0, tab, (0.0, 10.0)),
        Err(Fallback::DriverWave)
    );
    // The solve keeps the table slew and records the reason, also when it has no ramp at its
    // result.
    assert_eq!(
        model.slew_or_table(15.0, tab, Some((0.0, 10.0))),
        (tab.slew, Some(Fallback::DriverWave))
    );
    let good = Model { pi: PI, ..model };
    assert_eq!(
        good.slew_or_table(15.0, tab, None),
        (tab.slew, Some(Fallback::DriverWave))
    );
    let (slew, why) = good.slew_or_table(15.0, tab, Some((0.0, 10.0)));
    assert_eq!(why, None);
    assert!(slew.is_finite() && slew != tab.slew, "{slew} {tab:?}");
    let mut log = crate::wire::FallbackLog::default();
    log.record(Fallback::DriverWave, "n3");
    let notes = log.notes();
    assert_eq!(*notes[0].code(), crate::codes::DRIVER_WAVE);
    assert_eq!(
        notes[0].message,
        "1 nets have a driving-point waveform that is not usable and keep the table slew at the \
         effective capacitance; first: n3"
    );
}

#[test]
fn more_resistance_shields_more() {
    let at = |r| run(Pi { r, ..PI }, 8).c_eff;
    assert!(
        at(0.5) > at(2.0) && at(2.0) > at(8.0),
        "{} {} {}",
        at(0.5),
        at(2.0),
        at(8.0)
    );
}

#[test]
fn steps_are_exactly_the_requested_number_and_more_steps_get_closer_to_the_root() {
    // The root, from a long solve. Two steps are not there yet, eight are, and the result of
    // eight differs from the result of two.
    let root = run(PI, 100).c_eff;
    let (two, eight) = (run(PI, 2), run(PI, 8));
    assert_ne!(two.c_eff.to_bits(), eight.c_eff.to_bits());
    assert!(
        (eight.c_eff - root).abs() < 1e-6 * root,
        "{} {root}",
        eight.c_eff
    );
    assert!(
        (two.c_eff - root).abs() > 10.0 * (eight.c_eff - root).abs(),
        "{} {} {root}",
        two.c_eff,
        eight.c_eff
    );
}

#[test]
fn eq_13_average_charge_matches_eq_14_when_r_goes_to_zero() {
    // With R tiny the pi is a capacitor C1 + C2 behind Rd: eq. (13) tends to eq. (14).
    let (rd, dt) = (3.0, 40.0);
    let pi = Pi {
        c1: 8.0,
        r: 1e-7,
        c2: 4.0,
    };
    let a = pi_charge(pi, rd, dt).unwrap();
    let b = ceff_charge(12.0, rd * 12.0, dt);
    assert!((a - b).abs() < 1e-5 * b, "{a} {b}");
}

#[test]
fn eq_13_average_charge_matches_a_numerical_integration() {
    // Rd - C2 - R - C1 driven by a unit ramp of duration dt; integrate the current into the
    // pi with small explicit steps and compare with the closed form.
    let (rd, dt) = (2.0, 30.0);
    let pi = Pi {
        c1: 10.0,
        r: 1.5,
        c2: 3.0,
    };
    let n = 600_000;
    let h = dt / f64::from(n);
    let (mut v2, mut v1) = (0.0, 0.0);
    let mut integral = 0.0;
    for k in 0..n {
        let t = (f64::from(k) + 0.5) * h;
        let vs = t / dt;
        let i_in = (vs - v2) / rd;
        let i_r = (v2 - v1) / pi.r;
        integral += i_in * h;
        v2 += h * (i_in - i_r) / pi.c2;
        v1 += h * i_r / pi.c1;
    }
    let closed = pi_charge(pi, rd, dt).unwrap();
    assert!(
        (integral - closed).abs() < 2e-3 * closed,
        "{integral} {closed}"
    );
}

#[test]
fn single_pole_charge_is_the_limit_of_the_pi_charge() {
    let (rd, dt) = (2.0, 30.0);
    let pi = Pi {
        c1: 10.0,
        r: 1.5,
        c2: 1e-6,
    };
    let a = pi_charge(pi, rd, dt).unwrap();
    let b = single_pole_charge(pi, rd, dt);
    assert!((a - b).abs() < 1e-4 * b, "{a} {b}");
}

struct NoModel;
impl DelayCalc for NoModel {
    fn arc(&self, _: &PackedLib, _: &ArcRec, _: f64, _: f64, _: Rf) -> Option<ArcOut> {
        None
    }
    fn check(&self, _: &PackedLib, _: &ArcRec, _: f64, _: f64, _: Rf) -> Option<f64> {
        None
    }
}

#[test]
fn no_model_for_the_edge_is_none() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    assert!(ceff(&p, a, &thr, Rf::Rise, 20.0, Pi::lumped(5.0), &NoModel, 8).is_none());
}

/// The correlate tables, except that every load other than `bad` gives NaN or no model, and
/// that the `clamped` flag is as given.
struct Faulty {
    bad: Option<f64>,
    nan: bool,
    clamped: bool,
}
impl DelayCalc for Faulty {
    fn arc(&self, lib: &PackedLib, a: &ArcRec, s: f64, load: f64, out: Rf) -> Option<ArcOut> {
        let mut o = calc(DelayMode::Correlate).arc(lib, a, s, load, out)?;
        o.clamped = self.clamped;
        let faulty = self.bad.is_some_and(|b| (load - b).abs() > 1e-9);
        if faulty && self.nan {
            o.delay = f64::NAN;
            o.slew = f64::NAN;
        } else if faulty {
            return None;
        }
        Some(o)
    }
    fn check(&self, _: &PackedLib, _: &ArcRec, _: f64, _: f64, _: Rf) -> Option<f64> {
        None
    }
}

#[test]
fn solve_that_cannot_run_falls_back_to_the_total_with_a_reason() {
    // Every load but the total gives NaN: the result is the total capacitance, from the table
    // at the total, and says why.
    let f = Faulty {
        bad: Some(25.0),
        nan: true,
        clamped: false,
    };
    let o = run_with(PI, 8, &f);
    assert_eq!(o.fallback, Some(Fallback::Ceff));
    assert_eq!(o.c_eff, 25.0);
    assert!(near(o.drv_delay, 10.0 + 2.0 * 25.0 + 2.0), "{o:?}");
    // The note is TIM0406 and says what it counts.
    let mut log = crate::wire::FallbackLog::default();
    log.record(o.fallback.unwrap(), "n1");
    let notes = log.notes();
    assert_eq!(*notes[0].code(), crate::codes::CEFF_FALLBACK);
    assert!(
        notes[0]
            .message
            .starts_with("1 nets have an effective capacitance that is not usable")
    );
}

#[test]
fn a_table_without_a_value_at_a_trial_load_is_a_fallback_not_a_quiet_substitution() {
    let f = Faulty {
        bad: Some(25.0),
        nan: false,
        clamped: false,
    };
    let o = run_with(PI, 8, &f);
    assert_eq!(o.fallback, Some(Fallback::CeffNoTable));
    assert_eq!(o.c_eff, 25.0);
    let mut log = crate::wire::FallbackLog::default();
    log.record(o.fallback.unwrap(), "n1");
    let notes = log.notes();
    assert_eq!(*notes[0].code(), crate::codes::CEFF_NO_TABLE);
    assert_eq!(
        notes[0].message,
        "1 nets have a driver arc with no table value at a load of the effective capacitance \
         solve and were timed as lumped capacitance; first: n1"
    );
}

fn root_of(
    f: impl Fn(f64) -> Option<f64>,
    lo: f64,
    hi: f64,
    iters: u32,
) -> Result<(f64, f64, u32), Failure> {
    let w = |x: f64| f(x).ok_or(Failure::NotFinite);
    find_root(&w, (lo, w(lo)?), (hi, w(hi)?), iters, hi)
}

#[test]
fn find_root_finds_the_root_of_a_line_and_stays_there() {
    // A line: the first secant step lands on the root, the later steps stay there.
    let (x, g, _) = root_of(|x| Some(x - 3.0), 0.0, 10.0, 8).unwrap();
    assert!((x - 3.0).abs() < 1e-12 && g.abs() < 1e-12, "{x} {g}");
}

#[test]
fn find_root_bisects_when_the_secant_step_leaves_the_bracket_or_does_not_help() {
    // A step function with a steep tail: the first secant step from the top end would land
    // below the bracket. Bisection keeps the iterate inside and still closes in.
    let f = |x: f64| Some(((x - 7.0) * 3.0).tanh() * 50.0);
    let (x, _, _) = root_of(f, 0.0, 10.0, 30).unwrap();
    assert!((x - 7.0).abs() < 1e-6, "{x}");
    // A slow, flat-then-steep function that defeats the secant: the iterate stays in the
    // bracket for every step count.
    let f = |x: f64| Some((x - 1.0).powi(3) * 1e-3 - 1e-9);
    for n in [1, 2, 3, 8, 40] {
        let (x, _, _) = root_of(f, 0.0, 10.0, n).unwrap();
        assert!((0.0..=10.0).contains(&x), "{n}: {x}");
    }
}

#[test]
fn find_root_halves_the_bracket_where_the_secant_does_not_help() {
    // A cusp at the root: the residual falls like the fifth root of the distance, so a secant
    // step from far away is poor and bisection has to close in.
    let f = |x: f64| Some((x - 7.0).signum() * (x - 7.0).abs().powf(0.2));
    let (x, _, _) = root_of(f, 0.0, 10.0, 40).unwrap();
    assert!((x - 7.0).abs() < 1e-6, "{x}");
}

#[test]
fn find_root_returns_the_best_iterate_not_the_last() {
    // g is -(7 - x) below 7 and 1 above. From the top end (g = 1) the secant step leaves the
    // bracket, so the first step bisects to 5, where the residual (-2) is worse than at 10.
    let f = |x: f64| Some(if x < 7.0 { x - 7.0 } else { 1.0 });
    let (x, g, _) = root_of(f, 0.0, 10.0, 1).unwrap();
    assert_eq!((x, g), (10.0, 1.0));
    // With more steps the iteration closes in on the root and the best one is near it.
    let (x, _, _) = root_of(f, 0.0, 10.0, 40).unwrap();
    assert!((x - 7.0).abs() < 1e-3, "{x}");
}

#[test]
fn find_root_with_no_sign_change_returns_the_better_end_after_no_steps() {
    // Both ends positive: no root to find. The end with the smaller residual is returned.
    let (x, g, steps) = root_of(|x| Some(1.0 + x), 0.0, 10.0, 8).unwrap();
    assert_eq!((x, g, steps), (0.0, 1.0, 0));
    let (x, g, steps) = root_of(|x| Some(-1.0 - (10.0 - x)), 0.0, 10.0, 8).unwrap();
    assert_eq!((x, g, steps), (10.0, -1.0, 0));
}

#[test]
fn find_root_reports_a_failure_of_the_function() {
    // The function fails at every interior point.
    let f = |x: f64| {
        if x == 0.0 || x == 10.0 {
            Some(x - 3.0)
        } else {
            None
        }
    };
    assert_eq!(root_of(f, 0.0, 10.0, 8), Err(Failure::NotFinite));
}

#[test]
fn a_solve_with_a_residual_above_the_tolerance_is_flagged_with_the_residual() {
    // Cut the solve short: the iterate is not at the root, and the result says so.
    let o = run(PI, 1);
    assert_eq!(o.fallback, Some(Fallback::CeffNoConverge), "{o:?}");
    assert!(o.residual.abs() > TOLERANCE * PI.total(), "{o:?}");
    // The same load with enough steps is not flagged.
    let o = run(PI, 8);
    assert_eq!(o.fallback, None, "{o:?}");
}

#[test]
fn an_inner_solve_that_does_not_converge_is_reported_and_uses_the_total() {
    // One Newton step of the inner solve is not enough to reach its bound.
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let correlate = calc(DelayMode::Correlate);
    let o = ceff_with(&p, a, &thr, Rf::Rise, 20.0, PI, correlate, 8, 1).unwrap();
    assert_eq!(o.fallback, Some(Fallback::CeffNoConverge), "{o:?}");
    assert_eq!(o.c_eff, PI.total());
    // With the default steps the same load converges.
    let o = ceff_with(&p, a, &thr, Rf::Rise, 20.0, PI, correlate, 8, INNER_STEPS).unwrap();
    assert_eq!(o.fallback, None, "{o:?}");
}

#[test]
fn the_clamped_flag_of_the_table_is_carried() {
    let f = Faulty {
        bad: None,
        nan: false,
        clamped: true,
    };
    assert!(run_with(PI, 8, &f).clamped);
    assert!(run_with(Pi::lumped(5.0), 8, &f).clamped);
    assert!(!run(PI, 8).clamped);
}

/// The crossing search agrees with a long bisection of the same response, on the pi, the single
/// pole and the capacitor, for thresholds before, at and after the end of the ramp.
#[test]
fn the_crossing_search_agrees_with_a_long_bisection() {
    let (rd, t0, dt) = (2.0, -4.0, 30.0);
    let one = Pi {
        c1: 20.0,
        r: 2.0,
        c2: 0.0,
    };
    for resp in [
        Response::driving_point(PI, rd, false).unwrap(),
        Response::driving_point(one, rd, true).unwrap(),
        Response::capacitor(rd, 25.0),
        Response::capacitor(rd, 0.01),
    ] {
        for p in [0.05, 0.2, 0.5, 0.8, 0.99] {
            let (mut lo, mut hi) = (t0, t0 + dt + 1e4);
            for _ in 0..200 {
                let mid = 0.5 * (lo + hi);
                if resp.at(mid, t0, dt) < p {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let found = resp.crossing(p, t0, dt);
            assert!((found - lo).abs() < 1e-9, "{resp:?} {p}: {found} {lo}");
        }
    }
}

/// The early stop of the inner solve of the ramp leaves the bits of the full run, for a fixed
/// point and for a 2-cycle, on seeded random models and the models of the unit tests.
#[test]
fn the_early_stop_of_the_ramp_solve_keeps_every_bit_of_the_full_run() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let dc = calc(DelayMode::Correlate);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut unit = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        f64::from((state >> 32) as u32) / 4_294_967_296.0
    };
    let (mut compared, mut oks) = (0, 0);
    for case in 0..4000 {
        let edge = if case % 2 == 0 { Rf::Rise } else { Rf::Fall };
        let fr = progress(&thr, edge);
        let pi = Pi {
            c1: 0.5 + 60.0 * unit(),
            r: 0.05 + 8.0 * unit(),
            c2: 0.5 + 40.0 * unit(),
        };
        let in_slew = 1.0 + 100.0 * unit();
        let at_total = dc.arc(&p, a, in_slew, pi.total(), edge).unwrap();
        let rd = driver_resistance(at_total, pi.total(), &fr, thr.derate);
        let model = Model {
            pi,
            rd,
            single: case % 7 == 0,
            fr,
            derate: thr.derate,
            inner_steps: INNER_STEPS,
        };
        let ce = pi.total() * (0.2 + 0.8 * unit());
        let tab = dc.arc(&p, a, in_slew, ce, edge).unwrap();
        let (early, full) = (
            model.ramp_steps(ce, tab, true),
            model.ramp_steps(ce, tab, false),
        );
        compared += 1;
        match (early, full) {
            (Ok(e), Ok(f)) => {
                oks += 1;
                assert_eq!(
                    (e.0.to_bits(), e.1.to_bits()),
                    (f.0.to_bits(), f.1.to_bits()),
                    "case {case}: {pi:?} ce {ce}"
                );
            }
            (e, f) => assert_eq!(e, f, "case {case}"),
        }
    }
    assert!(oks > 1000, "{oks} of {compared} solved");
}

#[test]
fn exp_neg_is_exp_around_the_zero_boundary() {
    // The threshold is the largest argument whose exponential is zero.
    assert_eq!(EXP_ZERO_BELOW.exp().to_bits(), 0.0f64.to_bits());
    let above = f64::from_bits(EXP_ZERO_BELOW.to_bits() - 1);
    assert!(above > EXP_ZERO_BELOW && above.exp() > 0.0);
    let mut x = EXP_ZERO_BELOW;
    for _ in 0..64 {
        x = f64::from_bits(x.to_bits() + 1);
        assert_eq!(exp_neg(x).to_bits(), x.exp().to_bits());
    }
    let mut x = EXP_ZERO_BELOW;
    for _ in 0..64 {
        assert_eq!(exp_neg(x).to_bits(), x.exp().to_bits());
        x = f64::from_bits(x.to_bits() - 1);
    }
    for x in [0.0, -1.0, -708.4, -745.0, -1e3, -1e300, f64::NEG_INFINITY] {
        assert_eq!(exp_neg(x).to_bits(), x.exp().to_bits(), "{x}");
    }
    assert!(exp_neg(f64::NAN).is_nan());
}

#[test]
fn one_minus_exp_neg_is_the_difference_bit_for_bit() {
    // Dense around the threshold and on a sweep far below it.
    let mut x = EXP_NEGLIGIBLE_BELOW;
    for _ in 0..200 {
        for y in [
            x,
            f64::from_bits(x.to_bits() + 1),
            f64::from_bits(x.to_bits() - 1),
        ] {
            assert_eq!(
                one_minus_exp_neg(y).to_bits(),
                (1.0 - y.exp()).to_bits(),
                "{y}"
            );
        }
        x = f64::from_bits(x.to_bits() + 1);
    }
    for i in 0..4000 {
        let y = -f64::from(i) * 0.25;
        assert_eq!(
            one_minus_exp_neg(y).to_bits(),
            (1.0 - y.exp()).to_bits(),
            "{y}"
        );
    }
    assert!(one_minus_exp_neg(f64::NAN).is_nan());
}

#[test]
fn plus_decayed_is_the_sum_bit_for_bit() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        f64::from((seed >> 32) as u32) / 4_294_967_296.0
    };
    for _ in 0..200_000 {
        let v = (next() - 0.5) * 10f64.powf(next() * 40.0 - 20.0);
        let a = (next() - 0.5) * 10f64.powf(next() * 700.0 - 350.0);
        let x = -700.0 - next() * 60.0;
        assert_eq!(
            plus_decayed(v, a, x).to_bits(),
            (v + a * x.exp()).to_bits(),
            "{v} {a} {x}"
        );
    }
    for _ in 0..200_000 {
        let v = (next() - 0.5) * 10f64.powf(-next() * 12.0);
        let a = (next() - 0.5) * 10f64.powf(290.0 + next() * 18.0);
        let x = -708.0 - next() * 37.0;
        assert_eq!(
            plus_decayed(v, a, x).to_bits(),
            (v + a * x.exp()).to_bits(),
            "{v} {a} {x}"
        );
    }
    // A term that matters is added, a zero sum stays exact.
    assert_eq!(
        plus_decayed(0.0, 1e300, -709.0).to_bits(),
        (1e300 * (-709.0f64).exp()).to_bits()
    );
    assert_eq!(
        plus_decayed(1.0, f64::NAN, -709.0).to_bits(),
        (1.0 + f64::NAN).to_bits()
    );
}
