//! The knobs of the RTL frontend.

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValues, Knobs};

use crate::exchange::bundle::{Compat, SlangOptions};
use crate::lower::LowerOptions;

sc_api::knobs! {
    /// Knobs of the RTL frontend.
    pub struct FrontendKnobs in "frontend" {
        /// The storage above which lowering warns, in bits: an unpacked array variable (`RTL0212`) and a constant table (an unpacked parameter) that a computed index reads (`RTL0250`). The measured default comes from variable arrays only.
        array_warn_bits: i64 = 4096, range(0, i64::MAX), measured("Ibex and EPFL, docs/design/frontend-and-synthesis/rtl-frontend"), experimental, semantic;
        /// The most loop iterations, and the most inlined subroutine calls, that one procedure
        /// unrolls. The loops of a procedure count together, nested loops included, and so do
        /// the loops of the subroutines that it calls.
        unroll_limit: i64 = 65536, range(1, i64::MAX), proposed, experimental, semantic;
        /// The compatibility mode of slang (`--compat`): `default` reads the language of IEEE 1800-2023, `vcs` also accepts what another tool accepts and the standard does not (note `RTL0411` lists it). `all` is not offered.
        compat: String = "default", one_of("default", "vcs"), literature("slang command-line reference, --compat"), experimental, semantic;
        /// Accept a name that is used before its declaration (`--allow-use-before-declare` of slang). The standard does not allow it; the note `RTL0412` says it is on.
        allow_use_before_declare: bool = false, any, literature("slang command-line reference, --allow-use-before-declare"), experimental, semantic;
        /// The time scale of a design element that has none (`--timescale` of slang): `none` leaves slang's `MissingTimeScale` error for an element without one when another has one, `1ns/1ns` gives such elements that time scale (note `RTL0413`).
        default_timescale: String = "none", one_of("none", "1ns/1ns"), literature("slang command-line reference, --timescale"), experimental, semantic;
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
        let k = FrontendKnobs::from_values(v)?;
        let bad = |name: &str, value: &str| {
            Diagnostic::new(
                sc_api::diag::API0004,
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
            default_timescale: match k.default_timescale.as_str() {
                "none" => None,
                scale @ "1ns/1ns" => Some(scale.to_owned()),
                other => return Err(bad("default_timescale", other)),
            },
            translate_off: k.translate_off,
            synthesis_define: k.synthesis_define,
        })
    }
}

impl LowerOptions {
    /// The options at the default value of every knob.
    ///
    /// # Panics
    /// Never: the defaults are in range, which a test checks.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "the defaults of the knobs are in range, which a test checks"
    )]
    pub fn defaults() -> LowerOptions {
        let mut v = KnobValues::new();
        for d in FrontendKnobs::defs() {
            v.insert(d.name.clone(), d.default.clone());
        }
        LowerOptions::from_knobs(&v).expect("the knob defaults are valid")
    }

    /// The options of lowering from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when a value is missing, has the wrong type or is negative.
    pub fn from_knobs(v: &KnobValues) -> Result<LowerOptions, Diagnostic> {
        let k = FrontendKnobs::from_values(v)?;
        let nonneg = |name: &str, x: i64| {
            u64::try_from(x).map_err(|_| {
                Diagnostic::new(
                    sc_api::diag::API0003,
                    format!("knob `frontend.{name}` is negative"),
                )
            })
        };
        Ok(LowerOptions {
            array_warn_bits: nonneg("array_warn_bits", k.array_warn_bits)?,
            unroll_limit: nonneg("unroll_limit", k.unroll_limit)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::knob::{KnobClass, KnobValue, Provenance};

    use super::*;

    #[test]
    fn knob_defaults_match_spec() {
        let defs = FrontendKnobs::defs();
        assert_eq!(defs.len(), 7);
        assert_eq!(defs[0].name, "frontend.array_warn_bits");
        assert_eq!(defs[0].default, KnobValue::Int(4096));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(defs[1].name, "frontend.unroll_limit");
        assert_eq!(defs[1].default, KnobValue::Int(65536));
        assert_eq!(defs[1].class, KnobClass::Semantic);
        assert!(matches!(defs[0].provenance, Provenance::Measured(_)));
        assert_eq!(defs[1].provenance, Provenance::Proposed);
        // The slang options change what is read, so they are semantic and off by default.
        assert_eq!(defs[2].name, "frontend.compat");
        assert_eq!(defs[2].default, KnobValue::Str("default".into()));
        assert_eq!(defs[3].name, "frontend.allow_use_before_declare");
        assert_eq!(defs[3].default, KnobValue::Bool(false));
        assert_eq!(defs[4].name, "frontend.default_timescale");
        assert_eq!(defs[4].default, KnobValue::Str("none".into()));
        // Read as a synthesis flow reads: both are on, and each has its note.
        assert_eq!(defs[5].name, "frontend.translate_off");
        assert_eq!(defs[5].default, KnobValue::Bool(true));
        assert_eq!(defs[6].name, "frontend.synthesis_define");
        assert_eq!(defs[6].default, KnobValue::Bool(true));
        for d in &defs[2..] {
            assert_eq!(d.class, KnobClass::Semantic, "{}", d.name);
            assert!(
                matches!(d.provenance, Provenance::Literature(_)),
                "{}",
                d.name
            );
        }
        let k = FrontendKnobs::default();
        assert_eq!((k.array_warn_bits, k.unroll_limit), (4096, 65536));
        let o = LowerOptions::defaults();
        assert_eq!((o.array_warn_bits, o.unroll_limit), (4096, 65536));
        assert_eq!(
            SlangOptions::default(),
            SlangOptions {
                compat: Compat::Default,
                allow_use_before_declare: false,
                default_timescale: None,
                translate_off: true,
                synthesis_define: true,
            }
        );
    }

    /// The defaults with `array` and `unroll` set.
    fn values(array: i64, unroll: i64) -> KnobValues {
        let mut v = KnobValues::new();
        for d in FrontendKnobs::defs() {
            v.insert(d.name.clone(), d.default.clone());
        }
        v.insert("frontend.array_warn_bits".into(), KnobValue::Int(array));
        v.insert("frontend.unroll_limit".into(), KnobValue::Int(unroll));
        v
    }

    #[test]
    fn options_come_from_knob_values() {
        let o = LowerOptions::from_knobs(&values(100, 7)).unwrap();
        assert_eq!((o.array_warn_bits, o.unroll_limit), (100, 7));
        let e = LowerOptions::from_knobs(&values(-1, 7)).unwrap_err();
        assert_eq!(e.message, "knob `frontend.array_warn_bits` is negative");
        let e = LowerOptions::from_knobs(&KnobValues::new()).unwrap_err();
        assert_eq!(e.message, "knob `frontend.array_warn_bits` has no value");
    }

    #[test]
    fn slang_options_come_from_knob_values() {
        let mut v = values(1, 1);
        assert_eq!(
            SlangOptions::from_knobs(&v).unwrap(),
            SlangOptions::default()
        );
        v.insert("frontend.compat".into(), KnobValue::Str("vcs".into()));
        v.insert(
            "frontend.allow_use_before_declare".into(),
            KnobValue::Bool(true),
        );
        v.insert(
            "frontend.default_timescale".into(),
            KnobValue::Str("1ns/1ns".into()),
        );
        v.insert("frontend.translate_off".into(), KnobValue::Bool(false));
        v.insert("frontend.synthesis_define".into(), KnobValue::Bool(false));
        assert_eq!(
            SlangOptions::from_knobs(&v).unwrap(),
            SlangOptions {
                compat: Compat::Vcs,
                allow_use_before_declare: true,
                default_timescale: Some("1ns/1ns".into()),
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
        assert_eq!(e.message, "knob `frontend.array_warn_bits` has no value");
    }
}
