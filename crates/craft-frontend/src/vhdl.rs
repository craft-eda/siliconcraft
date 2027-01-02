//! The settings of `elaborate` that say how VHDL sources are read, whichever frontend reads them:
//! the edition of the language and the relaxed rules, with their knobs under `frontend.*`.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValues, Knobs};
use serde::{Deserialize, Serialize};

/// The VHDL language edition.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VhdlStd {
    /// IEEE Std 1076-1993.
    #[serde(rename = "vhdl-1993")]
    Vhdl1993,
    /// IEEE Std 1076-2008.
    #[default]
    #[serde(rename = "vhdl-2008")]
    Vhdl2008,
    /// IEEE Std 1076-2019.
    #[serde(rename = "vhdl-2019")]
    Vhdl2019,
}

impl VhdlStd {
    /// The name as the knob `frontend.vhdl_std` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vhdl1993 => "vhdl-1993",
            Self::Vhdl2008 => "vhdl-2008",
            Self::Vhdl2019 => "vhdl-2019",
        }
    }
}

/// How VHDL sources are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VhdlOptions {
    /// The language edition.
    pub std: VhdlStd,
    /// Accept forms outside the text of the standard. On by default.
    pub relaxed: bool,
}

impl Default for VhdlOptions {
    fn default() -> Self {
        VhdlOptions {
            std: VhdlStd::default(),
            relaxed: true,
        }
    }
}

craft_api::knobs! {
    /// Knobs of the options that change what VHDL is read.
    pub struct VhdlKnobs in "frontend" {
        /// The edition of the VHDL standard: `vhdl-1993`, `vhdl-2008` (default) or `vhdl-2019`. A design of VHDL alone is read as `vhdl-2008` only.
        vhdl_std: String = "vhdl-2008", one_of("vhdl-1993", "vhdl-2008", "vhdl-2019"), literature("IEEE Std 1076-2008"), experimental, semantic;
        /// Accept VHDL that IEEE 1076-2008 does not allow and that other tools read, the doubtful forms with a warning. On by default. Off means the strict rules of the standard, which refuse common code such as `others` in an element of another aggregate.
        vhdl_relaxed: bool = true, any, literature("IEEE Std 1076-2008, 9.3.3.3"), experimental, semantic;
    }
}

impl VhdlOptions {
    /// The options from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when a value is missing or has the wrong type, `API0004` when a choice is not
    /// one of the values of its knob.
    pub fn from_knobs(v: &KnobValues) -> Result<VhdlOptions, Diagnostic> {
        let k = VhdlKnobs::from_values(v)?;
        let all = [VhdlStd::Vhdl1993, VhdlStd::Vhdl2008, VhdlStd::Vhdl2019];
        let Some(std) = all.into_iter().find(|std| std.name() == k.vhdl_std) else {
            return Err(Diagnostic::new(
                craft_api::diag::API0004,
                format!(
                    "knob `frontend.vhdl_std` has the value `{}`, which is not a choice",
                    k.vhdl_std
                ),
            ));
        };
        Ok(VhdlOptions {
            std,
            relaxed: k.vhdl_relaxed,
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Provenance};

    use super::*;

    #[test]
    fn knob_defaults_match_options() {
        let defs = VhdlKnobs::defs();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "frontend.vhdl_std");
        assert_eq!(defs[0].default, KnobValue::Str("vhdl-2008".into()));
        assert_eq!(defs[1].name, "frontend.vhdl_relaxed");
        assert_eq!(defs[1].default, KnobValue::Bool(true));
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
        assert_eq!(VhdlOptions::from_knobs(&v), Ok(VhdlOptions::default()));
        v.insert(
            "frontend.vhdl_std".into(),
            KnobValue::Str("vhdl-1993".into()),
        );
        v.insert("frontend.vhdl_relaxed".into(), KnobValue::Bool(false));
        assert_eq!(
            VhdlOptions::from_knobs(&v),
            Ok(VhdlOptions {
                std: VhdlStd::Vhdl1993,
                relaxed: false,
            })
        );
        v.insert(
            "frontend.vhdl_std".into(),
            KnobValue::Str("vhdl-1987".into()),
        );
        let e = VhdlOptions::from_knobs(&v).unwrap_err();
        assert_eq!(e.code().as_str(), "API0004");
        assert_eq!(
            e.message,
            "knob `frontend.vhdl_std` has the value `vhdl-1987`, which is not a choice"
        );
    }

    #[test]
    fn an_edition_has_one_name() {
        for std in [VhdlStd::Vhdl1993, VhdlStd::Vhdl2008, VhdlStd::Vhdl2019] {
            assert_eq!(serde_json::to_value(std).unwrap(), std.name());
        }
    }
}
