//! The Elmore slew model of a wire and the buffer load limit that follows from the slew limit
//! (`Resizer::computeSlewShapeFactor`, `findBufferLoadLimitImpliedByDriverSlew`).

use sc_buffer::BufferCell;
use sc_timing::stage::StageCalc;

use super::buftree::MARGIN_PCT;

/// The shape factor of a wire slew (`computeSlewShapeFactor`) for the library thresholds 20 % and
/// 80 % and derate 1, with the 10 % pessimism.
#[must_use]
pub fn shape_factor() -> f64 {
    4.0_f64.ln() * 1.1
}

pub(super) fn margined(x: f64) -> f64 {
    x * (1.0 - MARGIN_PCT / 100.0)
}

/// The load a buffer can drive before its output slew passes the limit (`findBufferLoadLimit
/// ImpliedByDriverSlew`): a bisection to 1 %.
pub(super) fn slew_load_limit(
    calc: &StageCalc<'_>,
    b: &BufferCell,
    out_pin: u16,
    drive_res: f64,
) -> f64 {
    let max_slew = margined(b.out_max_trans);
    let in_slew = margined(b.in_max_trans);
    if !max_slew.is_finite() || drive_res == 0.0 {
        return f64::INFINITY;
    }
    let obj = |load: f64| {
        calc.gate_slew_ps(b.cell, out_pin, in_slew, load)
            .map_or(f64::NEG_INFINITY, |s| s - max_slew)
    };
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
