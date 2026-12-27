//! `bot merge-check`: may the workflow merge this results pull request?

use anyhow::{Context, Result, bail};

use super::{BOT_LOGIN, BRANCH_PREFIX, RESULTS_PREFIX};
use crate::cmd;

/// The name of the check run of the light job of the pull request workflow
/// (`.github/workflows/pr.yml`).
const CI_CHECK: &str = "light";

/// What the decision needs to know about a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFacts {
    pub head_ref: String,
    pub author: String,
    /// Every path the pull request touches (a rename counts both names).
    pub files: Vec<String>,
    /// Whether the head commit has a completed, successful `light` check run.
    pub ci_success: bool,
}

/// `Ok` when the pull request may be merged, else the first reason it may not.
///
/// # Errors
/// The reason, as text.
pub fn check(f: &PrFacts) -> Result<(), String> {
    if !f.head_ref.starts_with(BRANCH_PREFIX) {
        return Err(format!("branch {} is not {BRANCH_PREFIX}*", f.head_ref));
    }
    if f.author != BOT_LOGIN {
        return Err(format!("author {} is not {BOT_LOGIN}", f.author));
    }
    if f.files.is_empty() {
        return Err("the pull request changes no file".to_owned());
    }
    if let Some(p) = f.files.iter().find(|p| !p.starts_with(RESULTS_PREFIX)) {
        return Err(format!("{p} is outside {RESULTS_PREFIX}"));
    }
    if !f.ci_success {
        return Err("ci did not pass on the head commit".to_owned());
    }
    Ok(())
}

/// Whether the JSON of `commits/<sha>/check-runs` has a completed, successful run named `light`.
fn ci_passed(json: &str) -> Result<bool> {
    let v: serde_json::Value = serde_json::from_str(json).context("check runs are not JSON")?;
    let runs = v["check_runs"].as_array().context("no check_runs")?;
    Ok(runs.iter().any(|r| {
        r["name"] == CI_CHECK && r["status"] == "completed" && r["conclusion"] == "success"
    }))
}

/// The head branch, author, head commit of a pull request from the JSON of `pulls/<n>`.
fn head_of(json: &str) -> Result<(String, String, String)> {
    let v: serde_json::Value =
        serde_json::from_str(json).context("the pull request is not JSON")?;
    let get = |p: &[&str]| -> Result<String> {
        let mut x = &v;
        for k in p {
            x = &x[*k];
        }
        x.as_str()
            .map(str::to_owned)
            .with_context(|| format!("no {}", p.join(".")))
    };
    Ok((
        get(&["head", "ref"])?,
        get(&["user", "login"])?,
        get(&["head", "sha"])?,
    ))
}

/// Collects the facts of pull request `n` with `gh api` (the REST form gives the App's login as
/// `<slug>[bot]`, which `gh pr view` does not).
fn facts(n: u64) -> Result<PrFacts> {
    let repo = crate::runner::repo()?;
    let pull = cmd::output("gh", &["api", &format!("repos/{repo}/pulls/{n}")])?;
    let (head_ref, author, oid) = head_of(&pull)?;
    let files = cmd::output(
        "gh",
        &[
            "api",
            "--paginate",
            &format!("repos/{repo}/pulls/{n}/files"),
            "--jq",
            ".[] | .filename, (.previous_filename // empty)",
        ],
    )?
    .lines()
    .map(str::to_owned)
    .collect();
    let runs = cmd::output(
        "gh",
        &[
            "api",
            &format!("repos/{repo}/commits/{oid}/check-runs?check_name={CI_CHECK}&per_page=100"),
        ],
    )?;
    Ok(PrFacts {
        head_ref,
        author,
        files,
        ci_success: ci_passed(&runs)?,
    })
}

/// Runs the check for pull request `n`.
pub fn run(n: u64) -> Result<()> {
    match check(&facts(n)?) {
        Ok(()) => {
            println!("pull request {n} may be merged");
            Ok(())
        }
        Err(why) => bail!("pull request {n} must not be merged: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> PrFacts {
        PrFacts {
            head_ref: "bench/nightly-20261110-024700".into(),
            author: BOT_LOGIN.into(),
            files: vec![
                "bench/results/corpus/sc-elaborate/a.json".into(),
                "bench/results/corpus/sc-synth-sky130/b.json".into(),
            ],
            ci_success: true,
        }
    }

    #[test]
    fn results_only_passes() {
        assert_eq!(check(&good()), Ok(()));
    }

    #[test]
    fn outside_path_fails_naming_it() {
        let mut f = good();
        f.files.push("docs/x.md".into());
        assert_eq!(
            check(&f),
            Err("docs/x.md is outside bench/results/".to_owned())
        );
    }

    #[test]
    fn foreign_author_fails() {
        let mut f = good();
        f.author = "mallory".into();
        assert_eq!(
            check(&f),
            Err("author mallory is not siliconcraft-bot[bot]".to_owned())
        );
    }

    #[test]
    fn wrong_branch_fails() {
        let mut f = good();
        f.head_ref = "feature/x".into();
        assert_eq!(
            check(&f),
            Err("branch feature/x is not bench/nightly-*".to_owned())
        );
    }

    #[test]
    fn red_ci_fails() {
        let mut f = good();
        f.ci_success = false;
        assert_eq!(
            check(&f),
            Err("ci did not pass on the head commit".to_owned())
        );
    }

    #[test]
    fn a_pull_request_without_files_fails() {
        let mut f = good();
        f.files.clear();
        assert_eq!(
            check(&f),
            Err("the pull request changes no file".to_owned())
        );
    }

    #[test]
    fn ci_needs_a_completed_successful_run_named_light() {
        let run = |name: &str, status: &str, conclusion: &str| {
            format!(
                r#"{{"check_runs":[{{"name":"{name}","status":"{status}","conclusion":"{conclusion}"}}]}}"#
            )
        };
        assert!(ci_passed(&run("light", "completed", "success")).unwrap());
        assert!(!ci_passed(&run("light", "completed", "failure")).unwrap());
        assert!(!ci_passed(&run("light", "in_progress", "null")).unwrap());
        assert!(!ci_passed(&run("docs", "completed", "success")).unwrap());
        assert!(!ci_passed(r#"{"check_runs":[]}"#).unwrap());
        assert!(ci_passed("nope").is_err());
    }

    #[test]
    fn the_head_is_read_from_the_pull_request() {
        let j = r#"{"head":{"ref":"bench/nightly-1","sha":"abc"},"user":{"login":"siliconcraft-bot[bot]"}}"#;
        assert_eq!(
            head_of(j).unwrap(),
            (
                "bench/nightly-1".to_owned(),
                "siliconcraft-bot[bot]".to_owned(),
                "abc".to_owned()
            )
        );
        assert!(head_of("{}").is_err());
    }
}
