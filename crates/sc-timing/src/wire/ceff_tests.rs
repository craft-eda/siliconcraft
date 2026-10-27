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
    // The delay is the table at the effective capacitance.
    assert!(near(o.drv_delay, 10.0 + 2.0 * o.c_eff + 2.0), "{o:?}");
    assert!(near(o.drv_slew, 8.0 + 4.0 * o.c_eff), "{o:?}");
    assert!(o.residual.abs() < 1e-3 * PI.total(), "{o:?}");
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
