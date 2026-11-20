//! Estimate mode: the fitted planes of the delay and the output slew of an arc.
//!
//! The delay of an arc and output edge is `d = a + b*h + c*s + e*ln(s)` with the gain
//! `h = C_load / C_in` and the input slew `s`. The output slew is the plane `s_out = f + g*h + k*s`.
//! The gain-normalised linear form is the logical effort model (I. Sutherland, B. Sproull,
//! D. Harris, *Logical Effort: Designing Fast CMOS Circuits*, Morgan Kaufmann, 1999); the
//! design page "Cell delay model" gives the fit and its evidence.
//!
//! The fit is sampled on a gain and a slew range only. `Fit` clips the slew to its range but
//! not the gain, so this module clamps the gain to `[gain_lo, gain_hi]` before it calls the
//! delay and the slew plane, and reports the query as out of range when the gain or the slew was
//! outside. A synthetic fit (`samples == 0`, the Bookshelf library) has no sampled range and is
//! never clamped.
//!
//! The gain clamp follows spec section 4. An arc without a fit reads its tables.

use super::nldm::{delay_args, lookup_vars, table_arc};
use super::packed::{ArcRec, PackedLib};
use super::{ArcOut, DelayCalc};
use crate::types::Rf;

/// The delay calculator of estimate mode.
#[derive(Clone, Copy, Debug)]
pub struct Estimate;

impl DelayCalc for Estimate {
    fn arc(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        in_slew: f64,
        load_ff: f64,
        out: Rf,
    ) -> Option<ArcOut> {
        if a.unit_ps.is_some() {
            return table_arc(lib, a, in_slew, load_ff, out);
        }
        let Some(f) = lib.fit_of(a) else {
            // No fit (for example a fit that cannot be used): read the tables. The
            // packed library reports the count as `TIM0302`.
            return table_arc(lib, a, in_slew, load_ff, out);
        };
        let (fit, slew) = match out {
            Rf::Rise => (f.rise.as_ref(), f.rise_slew.as_ref()),
            Rf::Fall => (f.fall.as_ref(), f.fall_slew.as_ref()),
        };
        // An arc with a table for one output edge only has a fit for that edge only; the other
        // edge has no delay, as in the tables.
        let fit = fit?;
        let h_raw = if a.from_cap_ff > 0.0 {
            load_ff / a.from_cap_ff
        } else {
            0.0
        };
        let (h, clamped, gain_clamped) = if fit.samples == 0 {
            (h_raw, false, false)
        } else {
            // `max` and `min` return the bound for a NaN input, so the gain is always a number.
            (
                h_raw.max(fit.gain_lo).min(fit.gain_hi),
                !fit.in_range(h_raw, in_slew),
                h_raw > fit.gain_hi,
            )
        };
        let slew_ps = match slew {
            Some(s) => s.slew_ps(h, super::gain::slew_input(fit, in_slew)),
            // The fit has no slew plane: read the transition table at the evaluated load.
            None => lookup_vars(
                a.slew[out.idx()].as_ref()?,
                &lib.data,
                delay_args(in_slew, load_ff),
            ),
        };
        let r = super::finish(ArcOut {
            delay: fit.delay_ps(h, in_slew),
            slew: slew_ps,
            clamped,
            gain_clamped,
        });
        Some(r)
    }

    fn check(
        &self,
        lib: &PackedLib,
        a: &ArcRec,
        data_slew: f64,
        clk_slew: f64,
        data: Rf,
    ) -> Option<f64> {
        super::nldm::check(lib, a, data_slew, clk_slew, data)
    }
}
