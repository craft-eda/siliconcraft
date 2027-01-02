//! The severity policy: what a run does with warnings and notes.

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Severity};
use craft_api::knob::{KnobValue, KnobValues};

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

/// The error for a `diag.*` knob that is missing or has the wrong form. The resolved knobs
/// always hold all `diag.*` knobs, checked against their definitions, so this is a bug.
fn malformed(name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        craft_api::diag::API0003,
        format!("knob `{name}` {why}; this is a bug in the resolved knobs"),
    )
}

impl Policy {
    /// Reads the policy from `diag.policy` and `diag.deny_warnings` in `v`.
    ///
    /// # Errors
    /// `APP0401` if a key of `diag.policy` is not a registered diagnostic code. `API0003`
    /// if `diag.policy` or `diag.deny_warnings` is missing or has the wrong form, which
    /// is a bug: resolved knobs hold both, checked.
    pub fn from_knobs(v: &KnobValues, reg: &Registry) -> Result<Policy, Diagnostic> {
        let Some(KnobValue::Map(map)) = v.get("diag.policy") else {
            return Err(malformed("diag.policy", "is missing or is not a table"));
        };
        let Some(KnobValue::Bool(deny_warnings)) = v.get("diag.deny_warnings") else {
            return Err(malformed(
                "diag.deny_warnings",
                "is missing or is not a bool",
            ));
        };
        let mut levels = BTreeMap::new();
        for (code, level) in map {
            if reg.code(code).is_none() {
                return Err(Diagnostic::new(
                    codes::CODE_UNKNOWN,
                    format!(
                        "`diag.policy` names `{code}`, which is not a diagnostic code; \
                         see the codes reference page"
                    ),
                ));
            }
            let Some(l) = Level::parse(level) else {
                return Err(malformed(
                    "diag.policy",
                    &format!("sets `{code}` to `{level}`, not `allow`, `warn` or `deny`"),
                ));
            };
            levels.insert(code.clone(), l);
        }
        Ok(Policy {
            levels,
            deny_warnings: *deny_warnings,
        })
    }

    /// Applies the policy to one diagnostic. Errors pass unchanged. For a warning or a
    /// note, the level of its code decides: `allow` drops it (`None`), `warn` makes it a
    /// warning and `deny` an error. Without a level, `diag.deny_warnings` turns a warning
    /// into an error.
    #[must_use]
    pub fn apply(&self, d: Diagnostic) -> Option<Diagnostic> {
        if d.severity() == Severity::Error {
            return Some(d);
        }
        let severity = match self.levels.get(d.code().as_str()) {
            Some(Level::Allow) => return None,
            Some(Level::Warn) => Severity::Warning,
            Some(Level::Deny) => Severity::Error,
            None if self.deny_warnings && d.severity() == Severity::Warning => Severity::Error,
            None => d.severity(),
        };
        Some(d.with_severity(severity))
    }
}

#[cfg(test)]
mod tests {
    use craft_api::command::Registry as _;
    use craft_api::diag::Code;
    use craft_api::knob::Knobs;

    use super::*;

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add_codes(craft_api::diag::CODES);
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

    const CODE: Code = craft_api::diag::API0001;

    #[test]
    fn policy_table() {
        let warning = || Diagnostic::new(CODE, "w").with_severity(Severity::Warning);
        let note = || Diagnostic::new(CODE, "n").with_severity(Severity::Note);
        let error = || Diagnostic::new(CODE, "e");
        assert_eq!(
            policy(&[("API0001", "allow")], false).apply(warning()),
            None
        );
        let d = policy(&[("API0001", "deny")], false).apply(note()).unwrap();
        assert_eq!(d.severity(), Severity::Error);
        let d = policy(&[("API0001", "allow")], false)
            .apply(error())
            .unwrap();
        assert_eq!(d.severity(), Severity::Error);
        let d = policy(&[], true).apply(warning()).unwrap();
        assert_eq!(d.severity(), Severity::Error);
        let d = policy(&[("API0001", "warn")], true)
            .apply(warning())
            .unwrap();
        assert_eq!(d.severity(), Severity::Warning);
        let d = policy(&[("API0001", "warn")], false).apply(note()).unwrap();
        assert_eq!(d.severity(), Severity::Warning);
        let d = policy(&[], true).apply(note()).unwrap();
        assert_eq!(d.severity(), Severity::Note);
        let d = policy(&[], false).apply(warning()).unwrap();
        assert_eq!(d.severity(), Severity::Warning);
    }

    #[test]
    fn policy_note_and_warn_levels() {
        let note = || Diagnostic::new(CODE, "n").with_severity(Severity::Note);
        assert_eq!(policy(&[("API0001", "allow")], false).apply(note()), None);
        let d = policy(&[("API0001", "warn")], true).apply(note()).unwrap();
        assert_eq!(d.severity(), Severity::Warning);
    }

    #[test]
    fn policy_malformed_knobs() {
        let reg = reg();
        let d = Policy::from_knobs(&KnobValues::new(), &reg).unwrap_err();
        assert_eq!(d.code().as_str(), "API0003");
        let mut v = KnobValues::new();
        v.insert("diag.policy".into(), KnobValue::Bool(true));
        v.insert("diag.deny_warnings".into(), KnobValue::Bool(false));
        assert_eq!(
            Policy::from_knobs(&v, &reg).unwrap_err().code().as_str(),
            "API0003"
        );
        v.insert("diag.policy".into(), KnobValue::Map(BTreeMap::new()));
        v.insert("diag.deny_warnings".into(), KnobValue::Int(1));
        assert_eq!(
            Policy::from_knobs(&v, &reg).unwrap_err().code().as_str(),
            "API0003"
        );
    }

    #[test]
    fn policy_unknown_code() {
        let reg = reg();
        let mut v = KnobValues::new();
        v.insert(
            "diag.policy".into(),
            KnobValue::Map([("ZZ9999".to_owned(), "deny".to_owned())].into()),
        );
        v.insert("diag.deny_warnings".into(), KnobValue::Bool(false));
        let d = Policy::from_knobs(&v, &reg).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0401");
        assert!(d.message.contains("ZZ9999"));
    }
}
