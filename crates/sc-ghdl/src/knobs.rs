//! The knobs that set the GHDL options, and the mapping from resolved knob values to
//! [`GhdlOptions`]. The knob names live under `frontend.*`.

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValues, Knobs};

use crate::bundle::{GhdlOptions, VhdlStd};

sc_api::knobs! {
    /// Knobs of the GHDL options that change what VHDL is read.
    pub struct GhdlKnobs in "frontend" {
        /// The VHDL language edition (`--std` of GHDL): `vhdl-1993`, `vhdl-2008` (default) or `vhdl-2019`.
        vhdl_std: String = "vhdl-2008", one_of("vhdl-1993", "vhdl-2008", "vhdl-2019"), literature("IEEE Std 1076-2008 and GHDL command-line reference, --std"), experimental, semantic;
        /// Relax strict VHDL semantic checks (`-frelaxed` of GHDL). Off by default; a note says when it is on.
        vhdl_relaxed: bool = false, any, literature("GHDL command-line reference, -frelaxed"), experimental, semantic;
    }
}

impl GhdlOptions {
    /// The GHDL options from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when a value is missing or has the wrong type, `API0004` when a choice is not
    /// one of the values of its knob.
    pub fn from_knobs(v: &KnobValues) -> Result<GhdlOptions, Diagnostic> {
        let k = GhdlKnobs::from_values(v)?;
        let std = match k.vhdl_std.as_str() {
            "vhdl-1993" => VhdlStd::Vhdl1993,
            "vhdl-2008" => VhdlStd::Vhdl2008,
            "vhdl-2019" => VhdlStd::Vhdl2019,
            other => {
                return Err(Diagnostic::new(
                    sc_api::diag::API0004,
                    format!(
                        "knob `frontend.vhdl_std` has the value `{other}`, which is not a choice"
                    ),
                ));
            }
        };
        Ok(GhdlOptions {
            std,
            relaxed: k.vhdl_relaxed,
        })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobClass, KnobValue, Provenance};

    use super::*;

    #[test]
    fn knob_defaults_match_options() {
        let defs = GhdlKnobs::defs();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "frontend.vhdl_std");
        assert_eq!(defs[0].default, KnobValue::Str("vhdl-2008".into()));
        assert_eq!(defs[1].name, "frontend.vhdl_relaxed");
        assert_eq!(defs[1].default, KnobValue::Bool(false));
        for d in &defs {
            assert_eq!(d.class, KnobClass::Semantic, "{}", d.name);
            assert!(
                matches!(d.provenance, Provenance::Literature(_)),
                "{}",
                d.name
            );
        }
        let mut v = KnobValues::new();
        for d in &defs {
            v.insert(d.name.clone(), d.default.clone());
        }
        assert_eq!(GhdlOptions::from_knobs(&v), Ok(GhdlOptions::default()));
        v.insert(
            "frontend.vhdl_std".into(),
            KnobValue::Str("vhdl-1993".into()),
        );
        v.insert("frontend.vhdl_relaxed".into(), KnobValue::Bool(true));
        assert_eq!(
            GhdlOptions::from_knobs(&v),
            Ok(GhdlOptions {
                std: VhdlStd::Vhdl1993,
                relaxed: true,
            })
        );
    }
}
