#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "test code; the values are exact by construction or compared with a stated tolerance"
)]

use super::{Ecs, FitFail, Marks, STEPS, Solved, fit, fit_point, fit_tables, slope, solve_x_steps};
use crate::ccs::{Edge, marks};
use craft_db::library::{Table, TableVar, Thresholds, WaveSource};

const LOADS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
const SLEWS: [f64; 3] = [10.0, 20.0, 40.0];

fn m(a: f64, b: f64, c: f64) -> Marks {
    Marks { a, b, c }
}

/// Delay and slew (between the thresholds) of the ECS `e` into `c` fF.
fn ecs_times(e: &Ecs, m: &Marks, c: f64) -> (f64, f64) {
    let tau = e.rg * (c + e.co);
    let at = |p: f64| e.to - tau * libm::log1p(-p / e.x);
    let slew = tau * (libm::log1p(-m.a / e.x) - libm::log1p(-m.c / e.x));
    (at(m.b), slew)
}

fn table(values: Vec<f64>) -> Table {
    Table {
        var_1: Some(TableVar::InputSlewPs),
        index_1: SLEWS.to_vec(),
        var_2: Some(TableVar::LoadFf),
        index_2: LOADS.to_vec(),
        values,
    }
}

/// The delay and slew tables of one ECS per slew row (`To` grows with the row).
fn tables(x: f64, rg: f64, co: f64, th: &Thresholds, edge: Edge) -> (Table, Table) {
    let (a, b, c) = marks(th, edge);
    let mk = m(a, b, c);
    let mut d = vec![];
    let mut s = vec![];
    for i in 0..SLEWS.len() {
        let e = Ecs {
            x,
            rg,
            co,
            to: 3.0 + 2.0 * i as f64,
        };
        for l in LOADS {
            let (td, tt) = ecs_times(&e, &mk, l);
            d.push(td);
            s.push(tt / th.slew_derate);
        }
    }
    (table(d), table(s))
}

/// The fit at the third load of a table made from the ECS with these parameters.
fn point(x: f64, rg: f64, co: f64, to: f64) -> Ecs {
    let mk = m(0.1, 0.5, 0.9);
    let e = Ecs { x, rg, co, to };
    let d: Vec<f64> = LOADS.iter().map(|l| ecs_times(&e, &mk, *l).0).collect();
    let s: Vec<f64> = LOADS.iter().map(|l| ecs_times(&e, &mk, *l).1).collect();
    fit_point(
        &mk,
        LOADS[2],
        d[2],
        s[2],
        slope(&LOADS, &d, 2),
        slope(&LOADS, &s, 2),
    )
    .unwrap()
}

fn close(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() <= 1e-9 * want.abs().max(1.0),
        "{what}: got {got}, want {want}"
    );
}

#[test]
fn a_known_ecs_is_recovered_to_a_nano() {
    for (x, rg, co, to) in [
        (1.0, 2.5, 0.7, 4.0),
        (0.95, 1.1, 3.0, 0.5),
        (3.0, 0.8, 1.5, 6.0),
        (25.0, 4.0, 0.2, 2.0),
    ] {
        let e = point(x, rg, co, to);
        close(e.x, x, "x");
        close(e.rg, rg, "rg");
        close(e.co, co, "co");
        close(e.to, to, "to");
    }
}

#[test]
fn a_pure_rc_driver_gives_x_of_one() {
    // x = 1: the source current times Rg is the swing, which is the RC of a resistor to the rail.
    let e = point(1.0, 3.0, 0.0, 0.0);
    close(e.x, 1.0, "x");
    close(e.co, 0.0, "co");
}

#[test]
fn the_slope_is_central_inside_and_one_sided_at_the_ends() {
    let axis = [1.0, 2.0, 4.0, 8.0];
    let v: Vec<f64> = axis.iter().map(|c| c * c).collect();
    assert_eq!(slope(&axis, &v, 0), 3.0);
    assert_eq!(slope(&axis, &v, 1), (16.0 - 1.0) / 3.0);
    assert_eq!(slope(&axis, &v, 2), (64.0 - 4.0) / 6.0);
    assert_eq!(slope(&axis, &v, 3), 12.0);
}

#[test]
fn a_ratio_below_the_current_source_limit_takes_the_constant_current_that_keeps_the_delay_slope() {
    // kt / kd = 1.5 against the limit (0.9 - 0.1) / 0.5 = 1.6.
    let mk = m(0.1, 0.5, 0.9);
    let (c, td, tt, kd, kt) = (2.0, 10.0, 6.0, 2.0, 3.0);
    let e = fit_point(&mk, c, td, tt, kd, kt).unwrap();
    assert!(e.constant_current());
    // The delay slope is kept: Ig = b swing / kd, so Rg = kd / b.
    close(e.rg * mk.b, kd, "delay slope");
    // The slew slope is the limit, Co from the slew and To from the delay.
    let kt_cs = (mk.c - mk.a) * kd / mk.b;
    close(e.co, tt / kt_cs - c, "co");
    close(e.to, td - kd * (c + e.co), "to");
    // Exact at the grid point.
    close(e.time(c, mk.b), td, "delay");
    close(e.time(c, mk.c) - e.time(c, mk.a), tt, "slew");
    // A slope of the slew that is not positive takes the same case.
    let e = fit_point(&mk, c, td, tt, kd, -1.0).unwrap();
    assert!(e.constant_current());
    // No solution: a delay slope that is not positive, or a slew that is not positive.
    assert!(fit_point(&mk, c, td, tt, -2.0, kt).is_none());
    assert!(fit_point(&mk, c, td, tt, 0.0, kt).is_none());
    assert!(fit_point(&mk, c, td, 0.0, kd, kt).is_none());
}

#[test]
fn a_ratio_at_or_above_the_limit_is_not_the_constant_current_case() {
    let e = fit_point(&m(0.1, 0.5, 0.9), 2.0, 10.0, 6.0, 2.0, 3.4).unwrap();
    assert!(!e.constant_current() && e.x.is_finite());
}

fn thresholds() -> Thresholds {
    Thresholds {
        slew_lower_rise_pct: 10.0,
        slew_upper_rise_pct: 90.0,
        slew_lower_fall_pct: 20.0,
        slew_upper_fall_pct: 80.0,
        slew_derate: 0.5,
        ..Thresholds::default()
    }
}

#[test]
fn the_fitted_waveform_gives_the_table_delay_and_slew_at_every_grid_point() {
    for (edge, sign) in [(Edge::Rise, 1.0), (Edge::Fall, -1.0)] {
        let th = thresholds();
        let (d, s) = tables(2.0, 1.5, 0.6, &th, edge);
        let w = fit(&th, edge, &d, &s, 1.0).unwrap();
        assert_eq!(w.source, WaveSource::Fit);
        assert_eq!(w.slew, SLEWS);
        assert_eq!(w.load, LOADS);
        assert_eq!(w.reference, [0.0, 0.0, 0.0]);
        assert_eq!(w.swing, 1.0);
        let (a, b, c) = marks(&th, edge);
        // The levels end at the upper slew threshold: the tail is the hold of the solve.
        assert!(w.levels.iter().all(|l| *l <= c + 1e-9));
        let k = |p: f64| {
            w.levels
                .iter()
                .position(|l| (*l - p).abs() < 1e-12)
                .unwrap()
        };
        for p in 0..SLEWS.len() * LOADS.len() {
            let at = |level: usize| w.time[p * w.levels.len() + level];
            close(at(k(b)), d.values[p], "delay");
            close((at(k(c)) - at(k(a))) / th.slew_derate, s.values[p], "slew");
            // The current is signed like the library and falls toward x.
            let i = |level: usize| w.current[p * w.levels.len() + level];
            assert!(i(0) * sign > 0.0 && i(k(c)) * sign > 0.0);
            assert!(i(0).abs() > i(k(c)).abs());
        }
    }
}

#[test]
fn the_current_of_the_fit_is_the_load_share_of_the_source_current() {
    let th = thresholds();
    let (d, s) = tables(2.0, 1.5, 0.6, &th, Edge::Rise);
    let w = fit(&th, Edge::Rise, &d, &s, 1.0).unwrap();
    // Grid point (0, 1): C = 2 fF, Rg = 1.5, Co = 0.6, x = 2: i(v) = C / (C + Co) swing (x - v) / Rg.
    let p = 1;
    for (k, v) in w.levels.iter().enumerate() {
        let want = 2.0 / 2.6 * (2.0 - v) / 1.5;
        close(w.current[p * w.levels.len() + k], want, "current");
    }
}

#[test]
fn a_failing_point_names_the_first_failing_grid_point() {
    let th = thresholds();
    let (mut d, s) = tables(2.0, 1.5, 0.6, &th, Edge::Rise);
    // Row 1: the delay of the last load is below that of the one before: its one-sided slope
    // is negative. The point before it reads the delay of the last through its central slope,
    // which stays positive, so (1, 3) is the first that has no solution.
    d.values[4 + 3] = d.values[4 + 2] - 0.1;
    assert_eq!(fit(&th, Edge::Rise, &d, &s, 1.0).unwrap_err(), (1, 3));
}

#[test]
fn a_single_load_has_no_slope_and_fails_at_its_first_point() {
    let th = thresholds();
    let (d, s) = tables(2.0, 1.5, 0.6, &th, Edge::Rise);
    let one = |t: &Table| Table {
        index_2: vec![1.0],
        values: t.values.iter().step_by(4).copied().collect(),
        ..t.clone()
    };
    assert_eq!(
        fit(&th, Edge::Rise, &one(&d), &one(&s), 1.0).unwrap_err(),
        (0, 0)
    );
}

#[test]
fn the_current_scales_with_the_swing_and_the_times_do_not() {
    let th = thresholds();
    let (d, s) = tables(2.0, 1.5, 0.6, &th, Edge::Rise);
    let one = fit(&th, Edge::Rise, &d, &s, 1.0).unwrap();
    let low = fit(&th, Edge::Rise, &d, &s, 0.7).unwrap();
    assert_eq!(low.swing, 0.7);
    assert_eq!(low.time, one.time);
    for (a, b) in low.current.iter().zip(&one.current) {
        close(*a, 0.7 * b, "current");
    }
    assert!(fit(&th, Edge::Rise, &d, &s, 0.0).is_err());
}

#[test]
fn a_table_below_the_current_source_limit_is_fitted_and_exact_at_every_grid_point() {
    let th = thresholds();
    let (d, _) = tables(2.0, 1.5, 0.6, &th, Edge::Rise);
    // A slew that grows in the load at 0.8 of the constant current limit of the delay slope.
    let (a, b, c) = marks(&th, Edge::Rise);
    let limit = (c - a) / b;
    let s = table(
        d.values
            .chunks(LOADS.len())
            .flat_map(|row| {
                let kd = (row[LOADS.len() - 1] - row[0]) / (LOADS[3] - LOADS[0]);
                LOADS
                    .iter()
                    .map(move |l| 0.8 * limit * kd * (l + 0.5) / 0.5)
                    .collect::<Vec<_>>()
            })
            .collect(),
    );
    let w = fit(&th, Edge::Rise, &d, &s, 1.0).unwrap();
    let k = |p: f64| {
        w.levels
            .iter()
            .position(|l| (*l - p).abs() < 1e-12)
            .unwrap()
    };
    for p in 0..SLEWS.len() * LOADS.len() {
        let at = |level: usize| w.time[p * w.levels.len() + level];
        close(at(k(b)), d.values[p], "delay");
        close((at(k(c)) - at(k(a))) / th.slew_derate, s.values[p], "slew");
        assert!(w.current[p * w.levels.len()] > 0.0);
    }
}

fn solved(m: &Marks, r: f64, steps: u32) -> Option<u64> {
    match solve_x_steps(m, r, steps) {
        Solved::At(x) => Some(x.to_bits()),
        _ => None,
    }
}

/// The steps of the bisection are the ones that reach the last bit: for ratios from the
/// resolved edge near `x = c` to a current source, over the usual thresholds, the result of
/// `STEPS` steps equals that of 200 in every bit, and 5 steps fewer do not.
#[test]
fn the_bisection_has_no_steps_to_spare() {
    let mut fewer_differ = false;
    for (a, b, c) in [
        (0.1, 0.5, 0.9),
        (0.2, 0.5, 0.8),
        (0.3, 0.5, 0.7),
        (0.1, 0.4, 0.9),
    ] {
        let m = m(a, b, c);
        let limit = (c - a) / b;
        for k in 0..2000 {
            // Ratios from just above the limit to far up the curve, log spaced.
            let r = limit * (1.0 + 1e-9) * 10f64.powf(f64::from(k) * 9.0 / 2000.0);
            let long = solved(&m, r, 200);
            assert_eq!(
                solved(&m, r, STEPS),
                long,
                "ratio {r}, thresholds {a} {b} {c}"
            );
            fewer_differ |= solved(&m, r, STEPS - 5) != long;
        }
    }
    assert!(
        fewer_differ,
        "5 steps fewer give the same bits, so STEPS is too high"
    );
}

/// A slope that is not a number is no constant current: the point has no solution.
#[test]
fn a_slope_that_is_not_a_number_has_no_solution() {
    let m = m(0.1, 0.5, 0.9);
    assert!(fit_point(&m, 2.0, 30.0, 40.0, 5.0, f64::NAN).is_none());
    assert!(fit_point(&m, 2.0, 30.0, 40.0, f64::NAN, 5.0).is_none());
    assert!(fit_point(&m, 2.0, 30.0, 40.0, 5.0, f64::INFINITY).is_none());
    assert!(fit_point(&m, 2.0, 30.0, 40.0, 5.0, 5.0).is_some());
}

/// The rows are fitted in parallel and joined in order: one thread and four give equal bits.
#[test]
fn the_fit_is_the_same_at_any_thread_count() {
    let th = thresholds();
    let (d, t) = tables(3.0, 2.0, 1.5, &th, Edge::Rise);
    let run = |n: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| fit(&th, Edge::Rise, &d, &t, 0.7).unwrap())
    };
    let (one, four) = (run(1), run(4));
    let bits = |w: &craft_db::library::DriverWaves| -> Vec<u64> {
        w.time
            .iter()
            .chain(&w.current)
            .map(|v| v.to_bits())
            .collect()
    };
    assert_eq!(bits(&one), bits(&four));
}

/// The public form of the fit checks the grid, then asks for the swing, and gives what `fit`
/// gives.
#[test]
fn the_fit_of_tables_checks_the_grid_before_it_asks_for_the_swing() {
    let th = Thresholds::default();
    let (d, s) = tables(1.5, 3.0, 1.0, &th, Edge::Rise);
    let want = fit(&th, Edge::Rise, &d, &s, 0.7).unwrap();
    assert_eq!(fit_tables(&th, true, &d, &s, || Some(0.7)).unwrap(), want);
    // Tables on two grids: no swing is asked for.
    let mut other = s.clone();
    other.index_2.pop();
    other.values.truncate(other.values.len() - 3);
    assert_eq!(
        fit_tables(&th, true, &d, &other, || panic!("asked for the swing")),
        Err(FitFail::NoGrid)
    );
    for bad in [None, Some(0.0), Some(f64::NAN)] {
        assert_eq!(fit_tables(&th, true, &d, &s, || bad), Err(FitFail::NoSwing));
    }
}
