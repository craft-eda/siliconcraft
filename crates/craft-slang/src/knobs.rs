//! The knobs that set the slang options, and the mapping from resolved knob values to
//! [`SlangOptions`]. The knob names stay `frontend.*`.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValues, Knobs};

use crate::bundle::{Compat, SlangOptions};

craft_api::knobs! {
    /// Knobs of the slang options that change what is read.
    pub struct SlangKnobs in "frontend" {
        /// The compatibility mode of slang (`--compat`): `default` reads the language of IEEE 1800-2023, `vcs` also accepts what another tool accepts and the standard does not (note `RTL0411` lists it). `all` is not offered.
        compat: String = "default", one_of("default", "vcs"), literature("slang command-line reference, --compat"), experimental, semantic;
        /// Accept a name that is used before its declaration (`--allow-use-before-declare` of slang). The standard does not allow it; the note `RTL0412` says it is on.
        allow_use_before_declare: bool = false, any, literature("slang command-line reference, --allow-use-before-declare"), experimental, semantic;
        /// Skip the text between the comment directives `translate_off` and `translate_on` (the six spellings that `read_slang` of Yosys reads by default: `pragma`, `synopsys`, `synthesis` or `xilinx`, then `translate_off` or `synthesis_off`). On, as in a synthesis read (an exception to the off default of the slang options, approved by the owner on 2026-10-28); the note `RTL0414` counts the regions skipped.
        translate_off: bool = true, any, literature("sv-elab, fixup_options and slang command-line reference, --translate-off-format"), experimental, semantic;
        /// Define the macro `SYNTHESIS` as `1` (`read_slang` of Yosys does, unless `--no-synthesis-define`), so `ifdef SYNTHESIS` code is selected the way a synthesis flow selects it. On, by the same owner-approved exception; the note `RTL0415` lists the defines in effect.
        synthesis_define: bool = true, any, literature("sv-elab, fixup_options"), experimental, semantic;
    }
}

impl SlangOptions {
    /// The slang options from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when a value is missing or has the wrong type, `API0004` when a choice is not
    /// one of the values of its knob.
    pub fn from_knobs(v: &KnobValues) -> Result<SlangOptions, Diagnostic> {
        let k = SlangKnobs::from_values(v)?;
        let bad = |name: &str, value: &str| {
            Diagnostic::new(
                craft_api::diag::API0004,
                format!("knob `frontend.{name}` has the value `{value}`, which is not a choice"),
            )
        };
        Ok(SlangOptions {
            compat: match k.compat.as_str() {
                "default" => Compat::Default,
                "vcs" => Compat::Vcs,
                other => return Err(bad("compat", other)),
            },
            allow_use_before_declare: k.allow_use_before_declare,
            translate_off: k.translate_off,
            synthesis_define: k.synthesis_define,
        })
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::{KnobClass, KnobValue, Provenance};

    use super::*;

    #[test]
    fn knob_defaults_match_the_options() {
        let defs = SlangKnobs::defs();
        assert_eq!(defs.len(), 4);
        // The slang options change what is read, so they are semantic.
        assert_eq!(defs[0].name, "frontend.compat");
        assert_eq!(defs[0].default, KnobValue::Str("default".into()));
        assert_eq!(defs[1].name, "frontend.allow_use_before_declare");
        assert_eq!(defs[1].default, KnobValue::Bool(false));
        // There is no knob for the time scale: the settings of the request fix it.
        assert!(defs.iter().all(|d| !d.name.contains("timescale")));
        // Read as a synthesis flow reads: both are on, and each has its note.
        assert_eq!(defs[2].name, "frontend.translate_off");
        assert_eq!(defs[2].default, KnobValue::Bool(true));
        assert_eq!(defs[3].name, "frontend.synthesis_define");
        assert_eq!(defs[3].default, KnobValue::Bool(true));
        for d in &defs {
            assert_eq!(d.class, KnobClass::Semantic, "{}", d.name);
            assert!(
                matches!(d.provenance, Provenance::Literature(_)),
                "{}",
                d.name
            );
        }
        assert_eq!(
            SlangOptions::default(),
            SlangOptions {
                compat: Compat::Default,
                allow_use_before_declare: false,
                translate_off: true,
                synthesis_define: true,
            }
        );
    }

    fn defaults() -> KnobValues {
        let mut v = KnobValues::new();
        for d in SlangKnobs::defs() {
            v.insert(d.name.clone(), d.default.clone());
        }
        v
    }

    #[test]
    fn options_come_from_knob_values() {
        let mut v = defaults();
        assert_eq!(
            SlangOptions::from_knobs(&v).unwrap(),
            SlangOptions::default()
        );
        v.insert("frontend.compat".into(), KnobValue::Str("vcs".into()));
        v.insert(
            "frontend.allow_use_before_declare".into(),
            KnobValue::Bool(true),
        );
        v.insert("frontend.translate_off".into(), KnobValue::Bool(false));
        v.insert("frontend.synthesis_define".into(), KnobValue::Bool(false));
        assert_eq!(
            SlangOptions::from_knobs(&v).unwrap(),
            SlangOptions {
                compat: Compat::Vcs,
                allow_use_before_declare: true,
                translate_off: false,
                synthesis_define: false,
            }
        );
        // A value that is not a choice is an error, not a default.
        v.insert("frontend.compat".into(), KnobValue::Str("all".into()));
        let e = SlangOptions::from_knobs(&v).unwrap_err();
        assert_eq!(
            e.message,
            "knob `frontend.compat` has the value `all`, which is not a choice"
        );
        let e = SlangOptions::from_knobs(&KnobValues::new()).unwrap_err();
        assert_eq!(e.message, "knob `frontend.compat` has no value");
    }
}
