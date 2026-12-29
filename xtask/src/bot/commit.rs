//! `bot pick-commit`: which commit a retry of the nightly measures.
//!
//! The workflow file is the one of `main`, but the VM runs the commands of the commit it
//! measures. A retry names the commit of the first attempt so that the finished rows are found;
//! when that commit lacks a command the workflow calls, every step that needs it fails. The
//! contract is the number in `bench/nightly-api`: it goes up in the change that makes the
//! workflow call a command older commits do not have. A commit with another number than the
//! workflow's (or with none) is not measured; the retry measures the head of `main` instead, and
//! the rows of the first attempt stay in the bucket under their own commit.

use anyhow::{Context, Result};

use crate::cmd;

/// The file with the number, relative to the workspace root.
pub const API_FILE: &str = "bench/nightly-api";

/// The commit to measure (`None` for the head of `main`) and the reason when it is not the
/// requested one. `have` is the text of the contract file at the requested commit.
#[must_use]
pub fn pick(
    requested: Option<&str>,
    want: &str,
    have: Option<&str>,
) -> (Option<String>, Option<String>) {
    let Some(c) = requested.filter(|c| !c.is_empty()) else {
        return (None, None);
    };
    match have.map(str::trim) {
        Some(h) if h == want.trim() => (Some(c.to_owned()), None),
        h => (
            None,
            Some(format!(
                "commit {c} has the nightly contract {} and the workflow needs {}: the retry measures the head of main",
                h.filter(|h| !h.is_empty()).unwrap_or("none"),
                want.trim()
            )),
        ),
    }
}

/// Prints the commit to measure (nothing for the head of `main`) on the standard output and the
/// reason on the standard error.
pub fn run(commit: Option<&str>) -> Result<()> {
    let want = std::fs::read_to_string(crate::workspace_root().join(API_FILE))
        .with_context(|| format!("cannot read {API_FILE}"))?;
    let have = match commit.filter(|c| !c.is_empty()) {
        Some(c) => {
            let spec = format!("{c}:{API_FILE}");
            let text = cmd::output_any("git", &["show", &spec])?;
            (!text.is_empty()).then_some(text)
        }
        None => None,
    };
    let (picked, why) = pick(commit, &want, have.as_deref());
    if let Some(w) = why {
        eprintln!("::warning::{w}");
    }
    println!("{}", picked.unwrap_or_default());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_request_is_the_head_of_main() {
        assert_eq!(pick(None, "1\n", None), (None, None));
        assert_eq!(pick(Some(""), "1\n", None), (None, None));
    }

    #[test]
    fn a_commit_with_the_same_contract_is_kept() {
        assert_eq!(
            pick(Some("abc"), "2\n", Some("2")),
            (Some("abc".to_owned()), None)
        );
    }

    #[test]
    fn a_commit_with_another_or_no_contract_is_not_measured() {
        for have in [Some("1\n"), None, Some("")] {
            let (c, why) = pick(Some("abc"), "2\n", have);
            assert_eq!(c, None);
            let why = why.unwrap();
            assert!(why.contains("abc") && why.contains("needs 2"), "{why}");
        }
    }

    #[test]
    fn the_repository_has_a_number() {
        let t = std::fs::read_to_string(crate::workspace_root().join(API_FILE)).unwrap();
        assert!(t.trim().parse::<u32>().is_ok());
    }
}
