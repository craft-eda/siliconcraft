//! The advice that goes with a length the database units cannot hold exactly.

use craft_core::units::{DbuPerMicron, MAX_SCALE, UnitError};
use craft_core::work::Probe;

/// What to do about a length that is not whole DBU: the scale to use, or that none up to
/// [`MAX_SCALE`] works. Empty for an error that a scale cannot fix. Starts with `; `.
#[must_use]
pub fn scale_advice(dbu: DbuPerMicron, v: f64, e: &UnitError) -> String {
    scale_advice_counted(dbu, v, e, &Probe::off())
}

/// [`scale_advice`], counting the steps of the search for a scale into `probe`.
#[must_use]
pub fn scale_advice_counted(dbu: DbuPerMicron, v: f64, e: &UnitError, probe: &Probe) -> String {
    let have = dbu.get();
    if !matches!(e, UnitError::NotExact { .. }) {
        return format!("; lib.synthetic.scale is {have}");
    }
    match dbu.exact_scale_counted(v, MAX_SCALE, probe) {
        Some(s) => format!("; lib.synthetic.scale is {have}, use {s} or a multiple of it"),
        None => {
            format!("; lib.synthetic.scale is {have} and no scale up to {MAX_SCALE} makes it exact")
        }
    }
}
