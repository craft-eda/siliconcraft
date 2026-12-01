//! The build id: the tool version with the source commit.

/// The build id of the tool, as text, and whether the commit is known.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildId {
    /// `<version>+<commit>`, with `.dirty` appended for a modified tree.
    pub text: String,
    /// False if the commit is unknown.
    pub known: bool,
}

impl BuildId {
    /// Builds the id from the package version, the commit (the first 12 characters are
    /// used) and whether the working tree had changes. Without a commit the id is
    /// `<version>+unknown` and `known` is false.
    #[must_use]
    pub fn from_parts(version: &str, commit: Option<&str>, dirty: bool) -> BuildId {
        match commit {
            Some(c) => {
                let short: String = c.chars().take(12).collect();
                let suffix = if dirty { ".dirty" } else { "" };
                BuildId {
                    text: format!("{version}+{short}{suffix}"),
                    known: true,
                }
            }
            None => BuildId {
                text: format!("{version}+unknown"),
                known: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_id_forms() {
        let a = BuildId::from_parts("0.0.0", None, false);
        assert_eq!(a.text, "0.0.0+unknown");
        assert!(!a.known);
        let b = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), true);
        assert_eq!(b.text, "0.0.0+0123456789ab.dirty");
        assert!(b.known);
    }
}
