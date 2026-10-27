//! The knob namespaces of placement. Only `place.global` has knobs so far, and none is
//! registered yet: the struct holds the defaults and the range check, and the command layer
//! reads the values.

use sc_api::diag::Diagnostic;

use crate::codes::BAD_DENSITY_KNOB;
use crate::gp::spectral::BINS_MAX;

/// Knobs of `place.global` (namespace `place.global`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalKnobs {
    /// The target density `rho_t`, above 0 and at most 1 (ePlace15 section 3.2, Eqs. 4 and 13).
    /// Default 1: ePlace15 section 7.1, p. A:25, sets the density upper bound "as 100% for every
    /// benchmark" of the ISPD 2005 suite, which has no specific density constraint.
    pub target_density: f64,
    /// The largest bin count per side, a power of two from 2 to 4096. Default 1024, the upper
    /// bound of ePlace15 section 6.1, p. A:21.
    pub bins_max: usize,
    /// The share of the movable cells, by count, dropped at each end of the area order before
    /// the mean that gives the filler size, from 0 up to but not including 0.5. Default 0.1:
    /// ePlace15 section 3.2, p. A:8, drops the top and bottom 10 percent.
    pub filler_trim: f64,
}

impl Default for GlobalKnobs {
    fn default() -> Self {
        Self {
            target_density: 1.0,
            bins_max: 1024,
            filler_trim: 0.1,
        }
    }
}

impl GlobalKnobs {
    /// Checks the ranges of the density knobs.
    ///
    /// # Errors
    ///
    /// `PLC0312` for a target density outside `(0, 1]`, a filler trim outside `[0, 0.5)` (NaN
    /// included) or a bin cap that is not a power of two in `2..=4096`.
    pub fn check_density(&self) -> Result<(), Diagnostic> {
        if !(self.target_density > 0.0 && self.target_density <= 1.0) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "target_density {} is not above 0 and at most 1",
                    self.target_density
                ),
            ));
        }
        if !(0.0..0.5).contains(&self.filler_trim) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "filler_trim {} is not from 0 up to but not including 0.5",
                    self.filler_trim
                ),
            ));
        }
        if !self.bins_max.is_power_of_two() || !(2..=BINS_MAX).contains(&self.bins_max) {
            return Err(Diagnostic::new(
                BAD_DENSITY_KNOB,
                format!(
                    "bins_max {} is not a power of two in 2..={BINS_MAX}",
                    self.bins_max
                ),
            ));
        }
        Ok(())
    }
}

/// Knobs of macro legalisation (namespace `place.mlg`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MlgKnobs;

/// Knobs of `place.detailed` (namespace `place.dp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DpKnobs;

/// Knobs of timing-driven net weights (namespace `place.timing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimingKnobs;

/// Knobs of `place.legalize` (namespace `place.lg`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LgKnobs;
