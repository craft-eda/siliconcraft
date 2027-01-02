//! The Elmore slew model of a wire and the buffer load limit that follows from the slew limit
//! (`Resizer::computeSlewShapeFactor`, `findBufferLoadLimitImpliedByDriverSlew`).

use craft_db::LibSet;
use craft_db::library::Thresholds;
use sc_buffer::BufferCell;
use sc_timing::stage::StageCalc;

use super::buftree::MARGIN_PCT;

/// The shape factor of a wire slew for the library thresholds `th` (`computeSlewShapeFactor`):
/// the slew of an RC stage is this factor times its time constant. A rising edge is mirrored
/// into a falling one; the factor is the larger one of the two edges, `ln(high / low)` of the
/// crossings divided by the slew derate, with 10 % pessimism \[@bakoglu90\].
#[must_use]
pub fn shape_of(th: &Thresholds) -> f64 {
    // Rise: both thresholds flip (1 - upper, 1 - lower); fall: as given. Crossing times of
    // exp(-t) are -ln(threshold).
    let rise =
        ((1.0 - th.slew_lower_rise_pct / 100.0) / (1.0 - th.slew_upper_rise_pct / 100.0)).ln();
    let fall = (th.slew_upper_fall_pct / th.slew_lower_fall_pct).ln();
    rise.max(fall) / th.slew_derate * 1.1
}

/// The shape factor for the libraries of a run. The default library is the first one of the
/// set, as for the published resizer; a library with other thresholds follows it.
#[must_use]
pub fn shape_factor(libs: &LibSet) -> f64 {
    shape_of(&libs.libs[0].library.thresholds)
}

/// `x` less the margin `pct` in percent (`slew_margin_`, `cap_margin_`, `maxSlewMargined`).
pub(super) fn margined(x: f64, pct: f64) -> f64 {
    x * (1.0 - pct / 100.0)
}

/// The Elmore delay of a wire of resistance `r_w` and capacitance `c_w` into a load `cap`, in
/// the unit of the product (kOhm times fF is ps) \[@elmore48\]: `r_w (c_w / 2 + cap)`. This is a
/// lumped closed-form model of one wire segment, not the tree Elmore of `craft_core::rc::elmore`:
/// the repair works on one segment at a time and has no RC tree to sweep.
pub(super) fn wire_rc(r_w: f64, c_w: f64, cap: f64) -> f64 {
    r_w * (c_w / 2.0 + cap)
}

/// The slew a wire adds, the Elmore delay of the wire times the shape factor `shape`
/// (`estimateSlewsInTree`, `repairNetWire`): `shape r_w (c_w / 2 + cap)`.
pub(super) fn wire_slew(r_w: f64, c_w: f64, cap: f64, shape: f64) -> f64 {
    wire_rc(r_w, c_w, cap) * shape
}

/// The load a buffer can drive before its output slew passes the limit (`findBufferLoadLimit
/// ImpliedByDriverSlew`): a bisection to 1 %.
pub(super) fn slew_load_limit(
    calc: &StageCalc<'_>,
    b: &BufferCell,
    out_pin: u16,
    drive_res: f64,
) -> f64 {
    let max_slew = margined(b.out_max_trans, MARGIN_PCT);
    let in_slew = margined(b.in_max_trans, MARGIN_PCT);
    load_at_slew(
        |load| calc.gate_slew_ps(b.cell, out_pin, in_slew, load),
        max_slew,
        drive_res,
    )
}

/// The load at which the output slew `slew_at` of a driver of resistance `drive_res` (kOhm)
/// reaches `max_slew` (`findSlewLoadCap`, `findBufferLoadLimitImpliedByDriverSlew`): the upper
/// bound starts at twice the load the resistance alone gives and doubles while it is below the
/// limit, then the bracket is bisected to 1 %; the answer is its lower end. A driver with no
/// resistance or a limit that is not finite has no load limit. A load with no slew counts as
/// below the limit.
pub(super) fn load_at_slew(
    slew_at: impl Fn(f64) -> Option<f64>,
    max_slew: f64,
    drive_res: f64,
) -> f64 {
    if !max_slew.is_finite() || drive_res == 0.0 {
        return f64::INFINITY;
    }
    let obj = |load: f64| slew_at(load).map_or(f64::NEG_INFINITY, |s| s - max_slew);
    let (mut c1, mut c2) = (0.0_f64, max_slew / drive_res * 2.0);
    let mut d1 = obj(c2);
    let mut guard = 0;
    while (c1 - c2).abs() > c1.max(c2) * 0.01 && guard < 200 {
        guard += 1;
        if d1 < 0.0 {
            c1 = c2;
            c2 *= 2.0;
            d1 = obj(c2);
        } else {
            let c3 = f64::midpoint(c1, c2);
            let d2 = obj(c3);
            if d2 < 0.0 {
                c1 = c3;
            } else {
                c2 = c3;
                d1 = d2;
            }
        }
    }
    c1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thr(low: f64, high: f64, derate: f64) -> Thresholds {
        Thresholds {
            slew_lower_rise_pct: low,
            slew_lower_fall_pct: low,
            slew_upper_rise_pct: high,
            slew_upper_fall_pct: high,
            slew_derate: derate,
            ..Thresholds::default()
        }
    }

    #[test]
    fn thresholds_20_80_give_ln4_with_the_pessimism() {
        assert!((shape_of(&thr(20.0, 80.0, 1.0)) - 4.0_f64.ln() * 1.1).abs() < 1e-12);
    }

    #[test]
    fn thresholds_10_90_give_ln9_with_the_pessimism() {
        assert!((shape_of(&thr(10.0, 90.0, 1.0)) - 9.0_f64.ln() * 1.1).abs() < 1e-12);
    }

    #[test]
    fn a_derate_of_one_half_doubles_the_factor() {
        let one = shape_of(&thr(20.0, 80.0, 1.0));
        assert!((shape_of(&thr(20.0, 80.0, 0.5)) - 2.0 * one).abs() < 1e-12);
    }

    #[test]
    fn the_larger_edge_decides() {
        let mut t = thr(20.0, 80.0, 1.0);
        t.slew_lower_fall_pct = 10.0;
        t.slew_upper_fall_pct = 90.0;
        assert!((shape_of(&t) - 9.0_f64.ln() * 1.1).abs() < 1e-12);
    }

    #[test]
    fn a_margin_takes_its_percent_off() {
        assert!((margined(200.0, 20.0) - 160.0).abs() < 1e-12);
        assert_eq!(margined(200.0, 0.0), 200.0);
    }

    #[test]
    fn a_wire_slew_is_the_shaped_elmore_delay() {
        // 2 kOhm and 10 fF into 5 fF: 2 * (5 + 5) = 20 ps, times 1.5.
        assert!((wire_rc(2.0, 10.0, 5.0) - 20.0).abs() < 1e-12);
        assert!((wire_slew(2.0, 10.0, 5.0, 1.5) - 30.0).abs() < 1e-12);
    }

    #[test]
    fn the_load_at_a_slew_is_found_to_one_percent() {
        // slew = 10 + 2 * load; limit 50 is reached at load 20; the answer is its lower end.
        let c = load_at_slew(|l| Some(10.0 + 2.0 * l), 50.0, 2.0);
        assert!((19.8..=20.0).contains(&c), "{c}");
        assert!(load_at_slew(Some, 50.0, 0.0).is_infinite());
        assert!(load_at_slew(Some, f64::INFINITY, 2.0).is_infinite());
        // A slew below the limit at every load the search tries leaves the lower end growing.
        assert!(load_at_slew(|_| Some(1.0), 50.0, 2.0) > 1e3);
        // A load with no slew counts as below the limit.
        assert!(load_at_slew(|_| None, 50.0, 2.0) > 1e3);
    }
}
