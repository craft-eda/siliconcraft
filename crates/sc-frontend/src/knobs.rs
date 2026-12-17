//! The knobs of the RTL frontend.

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValues, Knobs};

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
        /// Whether the decoded read of an unpacked array with a computed index, and a `case` over constant labels of one index whose rows are signals, is one `onehot_mux` over the hits of its rows, in place of an OR of ANDs. The value is the same: the hits are exclusive. `datapath.array_marks` then marks the read as a region. Off: an array read is the OR of ANDs and a `case` is a `onehot_mux` with no mark.
        array_marks: bool = true, any, proposed, experimental, semantic;
        /// The fewest rows (arms of a `case`) an array read must have for `frontend.array_marks` to mark it; a smaller read keeps the OR of ANDs. This is the only threshold: lowering marks every read that the frontend marked.
        array_min_rows: i64 = 16, range(2, i64::MAX), proposed, experimental, semantic;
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
            array_marks: k.array_marks,
            array_min_rows: nonneg("array_min_rows", k.array_min_rows)?,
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
        assert_eq!(defs.len(), 4);
        assert_eq!(defs[0].name, "frontend.array_warn_bits");
        assert_eq!(defs[0].default, KnobValue::Int(4096));
        assert_eq!(defs[0].class, KnobClass::Semantic);
        assert_eq!(defs[1].name, "frontend.unroll_limit");
        assert_eq!(defs[1].default, KnobValue::Int(65536));
        assert_eq!(defs[1].class, KnobClass::Semantic);
        assert!(matches!(defs[0].provenance, Provenance::Measured(_)));
        assert_eq!(defs[1].provenance, Provenance::Proposed);
        assert_eq!(defs[2].name, "frontend.array_marks");
        assert_eq!(defs[2].default, KnobValue::Bool(true));
        assert_eq!(defs[3].name, "frontend.array_min_rows");
        assert_eq!(defs[3].default, KnobValue::Int(16));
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
}
