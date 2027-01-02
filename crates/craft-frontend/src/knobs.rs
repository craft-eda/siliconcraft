//! The knobs of the RTL frontend.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValues, Knobs};

use crate::lower::LowerOptions;

craft_api::knobs! {
    /// Knobs of the RTL frontend.
    pub struct FrontendKnobs in "frontend" {
        /// The storage above which lowering warns, in bits: an unpacked array variable (`RTL0212`) and a constant table (an unpacked parameter) that a computed index reads (`RTL0250`). The measured default comes from variable arrays only. It has no effect on VHDL.
        array_warn_bits: i64 = 4096, range(0, i64::MAX), measured("Ibex and EPFL, docs/design/frontend-and-synthesis/rtl-frontend"), experimental, semantic;
        /// What reads SystemVerilog and Verilog: `slang` is the slang worker, `astli` the library `astli`, linked in-process, which needs no worker. `astli` does not read every construct yet (`RTL0441`) and refuses a design that also has VHDL sources (`RTL0443`). `frontend.compat` and `frontend.allow_use_before_declare` have no effect on it (`RTL0446`). It reads neither `frontend.unroll_limit` nor `frontend.array_warn_bits`. A design of VHDL sources alone does not depend on this knob.
        sv_reader: String = "slang", one_of("slang", "astli"), proposed, experimental, semantic;
        /// The most loop iterations, and the most inlined subroutine calls, that one procedure
        /// unrolls. The loops of a procedure count together, nested loops included, and so do
        /// the loops of the subroutines that it calls. It has no effect on VHDL.
        unroll_limit: i64 = 65536, range(1, i64::MAX), proposed, experimental, semantic;
    }
}

/// What reads the `SystemVerilog` and Verilog sources of a design (`frontend.sv_reader`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvReader {
    /// The slang worker, whose exchange this crate lowers.
    Slang,
    /// The library `astli`, through `sc-astli`.
    Astli,
}

impl SvReader {
    /// The reader from resolved knob values.
    ///
    /// # Errors
    /// `API0003` when a value is missing or has the wrong type, `API0004` when it is not one of
    /// the choices.
    pub fn from_knobs(v: &KnobValues) -> Result<SvReader, Diagnostic> {
        match FrontendKnobs::from_values(v)?.sv_reader.as_str() {
            "slang" => Ok(SvReader::Slang),
            "astli" => Ok(SvReader::Astli),
            other => Err(Diagnostic::new(
                craft_api::diag::API0004,
                format!("knob `frontend.sv_reader` has the value `{other}`, which is not a choice"),
            )),
        }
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
                    craft_api::diag::API0003,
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
    use craft_api::knob::{KnobClass, KnobValue, Provenance};

    use super::*;

    #[test]
    fn knob_defaults_match_spec() {
        let defs = FrontendKnobs::defs();
        assert_eq!(defs.len(), 3);
        assert_eq!(defs[0].name, "frontend.array_warn_bits");
        assert_eq!(defs[0].default, KnobValue::Int(4096));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(defs[1].name, "frontend.sv_reader");
        assert_eq!(defs[1].default, KnobValue::Str("slang".into()));
        assert_eq!(defs[1].class, KnobClass::Semantic);
        assert_eq!(defs[2].name, "frontend.unroll_limit");
        assert_eq!(defs[2].default, KnobValue::Int(65536));
        assert_eq!(defs[2].class, KnobClass::Semantic);
        assert!(matches!(defs[0].provenance, Provenance::Measured(_)));
        assert_eq!(defs[2].provenance, Provenance::Proposed);
        let k = FrontendKnobs::default();
        assert_eq!((k.array_warn_bits, k.unroll_limit), (4096, 65536));
        let o = LowerOptions::defaults();
        assert_eq!((o.array_warn_bits, o.unroll_limit), (4096, 65536));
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
    fn the_reader_comes_from_its_knob() {
        let mut v = values(100, 7);
        assert_eq!(SvReader::from_knobs(&v).unwrap(), SvReader::Slang);
        v.insert("frontend.sv_reader".into(), KnobValue::Str("astli".into()));
        assert_eq!(SvReader::from_knobs(&v).unwrap(), SvReader::Astli);
        v.insert("frontend.sv_reader".into(), KnobValue::Str("ghdl".into()));
        let e = SvReader::from_knobs(&v).unwrap_err();
        assert_eq!(e.code().as_str(), "API0004");
        assert_eq!(
            e.message,
            "knob `frontend.sv_reader` has the value `ghdl`, which is not a choice"
        );
    }
}
