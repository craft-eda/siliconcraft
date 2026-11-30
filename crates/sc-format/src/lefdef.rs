//! What the LEF and DEF readers share: the published versions they check constructs against.
//!
//! The LEF/DEF 6.0 Language Reference is the primary reference of both readers. The What's
//! New documents of 5.8 and 6.0 list what each version adds, removes or changes; the 5.8
//! document lists only additions, so a 5.7 file is read with the 5.8 rules without them.

/// A published LEF or DEF version the readers check constructs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    /// Version 5.7: the 5.8 rules without the 5.8 additions.
    V5_7,
    /// Version 5.8.
    V5_8,
    /// Version 6.0.
    V6_0,
}

impl Version {
    /// The version as written in a `VERSION` statement.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Version::V5_7 => "5.7",
            Version::V5_8 => "5.8",
            Version::V6_0 => "6.0",
        }
    }

    /// The checked version that a `VERSION` statement names, or `None` for any other text.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "5.7" => Some(Version::V5_7),
            "5.8" => Some(Version::V5_8),
            "6.0" => Some(Version::V6_0),
            _ => None,
        }
    }
}

/// A construct that one version adds or removes: (context, name, first version, version that
/// removes it). The first version `V5_7` means "in 5.7 already".
pub type Introduced = (&'static str, &'static str, Version, Option<Version>);

/// The first version and the removing version of `(context, name)` in `table`, or `None` for a
/// construct that every checked version defines.
#[must_use]
pub fn range(
    table: &[Introduced],
    context: &str,
    name: &str,
) -> Option<(Version, Option<Version>)> {
    table
        .iter()
        .find(|(c, n, _, _)| *c == context && *n == name)
        .map(|(_, _, first, removed)| (*first, *removed))
}

/// Why `declared` does not define a construct with the range `(first, removed)`, if it does
/// not: the version that adds it, or the version that removes it.
#[must_use]
pub fn outside(
    declared: Version,
    first: Version,
    removed: Option<Version>,
) -> Option<(&'static str, Version)> {
    if declared < first {
        return Some(("defined from", first));
    }
    removed
        .filter(|r| declared >= *r)
        .map(|r| ("removed in", r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_names_the_checked_versions_only() {
        assert_eq!(Version::parse("5.7"), Some(Version::V5_7));
        assert_eq!(Version::parse("5.8"), Some(Version::V5_8));
        assert_eq!(Version::parse("6.0"), Some(Version::V6_0));
        for other in ["5.5", "6", "6.00", "", "5.8 "] {
            assert_eq!(Version::parse(other), None, "{other}");
        }
        for v in [Version::V5_7, Version::V5_8, Version::V6_0] {
            assert_eq!(Version::parse(v.as_str()), Some(v));
        }
    }

    #[test]
    fn outside_names_the_limit() {
        use Version::{V5_7, V5_8, V6_0};
        assert_eq!(outside(V5_7, V5_8, None), Some(("defined from", V5_8)));
        assert_eq!(outside(V5_8, V5_8, None), None);
        assert_eq!(outside(V6_0, V5_7, Some(V6_0)), Some(("removed in", V6_0)));
        assert_eq!(outside(V5_8, V5_7, Some(V6_0)), None);
    }
}
