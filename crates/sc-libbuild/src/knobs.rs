//! The `lib.fit` knobs: the delay fit knobs as registry knobs.

use crate::fit::FitKnobs;
use crate::synthetic::SyntheticKnobs;

craft_api::knobs! {
    /// The knobs of the delay fit, as the registry declares them. [`LibFitKnobs::fit_knobs`]
    /// converts them to [`FitKnobs`].
    pub struct LibFitKnobs in "lib.fit" {
        /// The smallest sampled gain.
        gain_min: f64 = 0.5, any, measured("Cell delay model"), experimental, semantic;
        /// The step between sampled gains.
        gain_step: f64 = 0.25, any, measured("Cell delay model"), experimental, semantic;
        /// The number of sampled gains.
        gain_samples: i64 = 16, range(1, 65535), measured("Cell delay model"), experimental, semantic;
        /// The smallest sampled slew, in multiples of the reference slew.
        slew_lo: f64 = 0.25, any, measured("Cell delay model"), experimental, semantic;
        /// The largest sampled slew, in multiples of the reference slew.
        slew_hi: f64 = 8.0, any, measured("Cell delay model"), experimental, semantic;
        /// The number of sampled slews, log spaced from `slew_lo` to `slew_hi`.
        slew_samples: i64 = 9, range(1, 65535), measured("Cell delay model"), experimental, semantic;
        /// Whether the fit has the `ln(s)` term.
        log_term: bool = true, any, measured("Cell delay model"), experimental, semantic;
    }
}

impl LibFitKnobs {
    /// The fit knobs. A sample count that does not fit `u32` becomes 0, which the build
    /// reports as `LB0030`.
    #[must_use]
    pub fn fit_knobs(&self) -> FitKnobs {
        FitKnobs {
            gain_min: self.gain_min,
            gain_step: self.gain_step,
            gain_samples: u32::try_from(self.gain_samples).unwrap_or(0),
            slew_lo: self.slew_lo,
            slew_hi: self.slew_hi,
            slew_samples: u32::try_from(self.slew_samples).unwrap_or(0),
            log_term: self.log_term,
        }
    }
}

craft_api::knobs! {
    /// The knobs of the synthetic library, as the registry declares them.
    /// [`LibSyntheticKnobs::synthetic_knobs`] converts them to [`SyntheticKnobs`].
    pub struct LibSyntheticKnobs in "lib.synthetic" {
        /// Database units per Bookshelf unit, from 1 to 1,000,000.
        scale: i64 = 1, range(1, i64::from(craft_core::units::MAX_SCALE)), measured("ispd2005"), experimental, semantic;
        /// The delay of every arc, in ps.
        unit_delay_ps: f64 = 1.0, any, proposed, experimental, semantic;
    }
}

impl LibSyntheticKnobs {
    /// The synthetic knobs. A scale that does not fit `u32` becomes 0, which the build reports
    /// as `LB0014`.
    #[must_use]
    pub fn synthetic_knobs(&self) -> SyntheticKnobs {
        SyntheticKnobs {
            scale: u32::try_from(self.scale).unwrap_or(0),
            unit_delay_ps: self.unit_delay_ps,
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobValues, Knobs};

    use super::*;

    #[test]
    fn synthetic_scale_upper_bound_is_the_shared_constant() {
        let d = LibSyntheticKnobs::defs()
            .into_iter()
            .find(|d| d.name == "lib.synthetic.scale")
            .unwrap();
        assert_eq!(
            d.ty.range_text(),
            Some(format!("1 to {}", craft_core::units::MAX_SCALE))
        );
    }

    #[test]
    fn lib_fit_defaults_match() {
        assert_eq!(LibFitKnobs::default().fit_knobs(), FitKnobs::default());
    }

    #[test]
    fn registry_defaults_match() {
        let mut v = KnobValues::new();
        for d in LibFitKnobs::defs() {
            v.insert(d.name, d.default);
        }
        let k = LibFitKnobs::from_values(&v).unwrap();
        assert_eq!(k.fit_knobs(), FitKnobs::default());
    }

    #[test]
    fn lib_fit_names() {
        let names: Vec<String> = LibFitKnobs::defs().into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "lib.fit.gain_min",
                "lib.fit.gain_step",
                "lib.fit.gain_samples",
                "lib.fit.slew_lo",
                "lib.fit.slew_hi",
                "lib.fit.slew_samples",
                "lib.fit.log_term",
            ]
        );
    }

    #[test]
    fn impossible_count_maps_to_zero() {
        let k = LibFitKnobs {
            gain_samples: -1,
            slew_samples: i64::MAX,
            ..LibFitKnobs::default()
        };
        let f = k.fit_knobs();
        assert_eq!((f.gain_samples, f.slew_samples), (0, 0));
    }

    #[test]
    fn synthetic_knobs_defaults_match() {
        assert_eq!(
            LibSyntheticKnobs::default().synthetic_knobs(),
            SyntheticKnobs::default()
        );
        let mut v = KnobValues::new();
        for d in LibSyntheticKnobs::defs() {
            v.insert(d.name, d.default);
        }
        let k = LibSyntheticKnobs::from_values(&v).unwrap();
        assert_eq!(k.synthetic_knobs(), SyntheticKnobs::default());
    }
}
