//! The diagnostic codes of this crate.
//!
//! Ranges: `RTL00xx` RTL sources, `RTL01xx` the exchange, `RTL02xx` lowering, `RTL03xx`
//! constructs, `RTL04xx` slang diagnostics.

use sc_api::diag::CodeInfo;

/// Every code of this crate, each with a summary and an explanation that ends with its
/// severity.
pub const CODES: &[CodeInfo] = &[];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_rtl_prefix_and_end_with_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("RTL"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            assert!(
                ["error", "warning", "note"]
                    .iter()
                    .any(|v| c.explanation.ends_with(&format!("Severity: {v}."))),
                "{s}"
            );
        }
    }
}
