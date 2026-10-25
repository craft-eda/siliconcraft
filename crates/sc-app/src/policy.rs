//! The severity policy: what a run does with warnings and notes.

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::{KnobValue, KnobValues};

use crate::codes;
use crate::registry::Registry;

/// What the policy does with a diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Drop the diagnostic.
    Allow,
    /// Report it as a warning.
    Warn,
    /// Report it as an error.
    Deny,
}

impl Level {
    fn parse(s: &str) -> Option<Level> {
        match s {
            "allow" => Some(Level::Allow),
            "warn" => Some(Level::Warn),
            "deny" => Some(Level::Deny),
            _ => None,
        }
    }
}

/// The severity policy of one step: a level per code and the `diag.deny_warnings` switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    levels: BTreeMap<String, Level>,
    deny_warnings: bool,
}

/// The value of knob `name`: from `v`, else the default the registry publishes.
fn value<'a>(v: &'a KnobValues, reg: &'a Registry, name: &str) -> Option<&'a KnobValue> {
    v.get(name).or_else(|| reg.knob(name).map(|d| &d.default))
}

impl Policy {
    /// Reads the policy from `diag.policy` and `diag.deny_warnings` in `v`. A knob that
    /// `v` lacks has the default of the registry.
    ///
    /// # Errors
    /// `APP0401` if a key of `diag.policy` is not a registered diagnostic code. `APP0203`
    /// if a level is not `allow`, `warn` or `deny`.
    pub fn from_knobs(v: &KnobValues, reg: &Registry) -> Result<Policy, Diagnostic> {
        let mut levels = BTreeMap::new();
        if let Some(KnobValue::Map(m)) = value(v, reg, "diag.policy") {
            for (code, level) in m {
                if reg.code(code).is_none() {
                    return Err(Diagnostic::error(
                        codes::CODE_UNKNOWN,
                        format!(
                            "`diag.policy` names `{code}`, which is not a diagnostic code; \
                             list the codes with `sc explain`"
                        ),
                    ));
                }
                let Some(l) = Level::parse(level) else {
                    return Err(Diagnostic::error(
                        codes::KNOB_VALUE,
                        format!(
                            "`diag.policy` sets `{code}` to `{level}`; \
                             the levels are `allow`, `warn` and `deny`"
                        ),
                    ));
                };
                levels.insert(code.clone(), l);
            }
        }
        let deny_warnings = matches!(
            value(v, reg, "diag.deny_warnings"),
            Some(KnobValue::Bool(true))
        );
        Ok(Policy {
            levels,
            deny_warnings,
        })
    }

    /// Applies the policy to one diagnostic. Errors pass unchanged. For a warning or a
    /// note, the level of its code decides: `allow` drops it (`None`), `warn` makes it a
    /// warning and `deny` an error. Without a level, `diag.deny_warnings` turns a warning
    /// into an error.
    #[must_use]
    pub fn apply(&self, d: Diagnostic) -> Option<Diagnostic> {
        if d.severity == Severity::Error {
            return Some(d);
        }
        let severity = match self.levels.get(d.code.as_str()) {
            Some(Level::Allow) => return None,
            Some(Level::Warn) => Severity::Warning,
            Some(Level::Deny) => Severity::Error,
            None if self.deny_warnings && d.severity == Severity::Warning => Severity::Error,
            None => d.severity,
        };
        Some(Diagnostic { severity, ..d })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::command::Registry as _;
    use sc_api::diag::Code;
    use sc_api::knob::Knobs;

    use super::*;

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add_codes(sc_api::diag::CODES);
        r.add_knobs(crate::knobs::DiagKnobs::defs());
        r.finish().unwrap()
    }

    fn policy(entries: &[(&str, &str)], deny_warnings: bool) -> Policy {
        let reg = reg();
        let mut v = KnobValues::new();
        v.insert(
            "diag.policy".into(),
            KnobValue::Map(
                entries
                    .iter()
                    .map(|(k, l)| ((*k).to_owned(), (*l).to_owned()))
                    .collect(),
            ),
        );
        v.insert("diag.deny_warnings".into(), KnobValue::Bool(deny_warnings));
        Policy::from_knobs(&v, &reg).unwrap()
    }

    const CODE: Code = Code::new("API0001");

    #[test]
    fn policy_table() {
        let warning = || Diagnostic::warning(CODE, "w");
        let note = || Diagnostic::note(CODE, "n");
        let error = || Diagnostic::error(CODE, "e");
        assert_eq!(
            policy(&[("API0001", "allow")], false).apply(warning()),
            None
        );
        let d = policy(&[("API0001", "deny")], false).apply(note()).unwrap();
        assert_eq!(d.severity, Severity::Error);
        let d = policy(&[("API0001", "allow")], false)
            .apply(error())
            .unwrap();
        assert_eq!(d.severity, Severity::Error);
        let d = policy(&[], true).apply(warning()).unwrap();
        assert_eq!(d.severity, Severity::Error);
        let d = policy(&[("API0001", "warn")], true)
            .apply(warning())
            .unwrap();
        assert_eq!(d.severity, Severity::Warning);
        let d = policy(&[("API0001", "warn")], false).apply(note()).unwrap();
        assert_eq!(d.severity, Severity::Warning);
        let d = policy(&[], true).apply(note()).unwrap();
        assert_eq!(d.severity, Severity::Note);
        let d = policy(&[], false).apply(warning()).unwrap();
        assert_eq!(d.severity, Severity::Warning);
    }

    #[test]
    fn policy_unknown_code() {
        let reg = reg();
        let mut v = KnobValues::new();
        v.insert(
            "diag.policy".into(),
            KnobValue::Map([("ZZ9999".to_owned(), "deny".to_owned())].into()),
        );
        let d = Policy::from_knobs(&v, &reg).unwrap_err();
        assert_eq!(d.code.as_str(), "APP0401");
        assert!(d.message.contains("ZZ9999"));
    }
}
