//! `bot results-pr`: commit the new result files and open the pull request.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use super::{BOT_LOGIN, BRANCH_PREFIX, RESULTS_PREFIX};
use crate::cmd;

/// The commit subject and pull request title.
#[must_use]
pub fn subject(ids: &[&str], sha: &str) -> String {
    let short: String = sha.chars().take(7).collect();
    format!("bench(results): corpus {} at {short}", ids.join(", "))
}

/// The branch of a run; `date` is the UTC time, `YYYYMMDD-HHMMSS`.
#[must_use]
pub fn branch(date: &str) -> String {
    format!("{BRANCH_PREFIX}{date}")
}

/// Fails unless every summary file exists.
pub fn check_summaries(files: &[PathBuf]) -> Result<()> {
    for f in files {
        if !f.is_file() {
            bail!("missing summary {}: the sweep wrote no result", f.display());
        }
    }
    Ok(())
}

/// The target id of a summary: the heading `### <target id>`.
fn target_id(summary: &str) -> Option<&str> {
    summary.lines().next()?.strip_prefix("### ").map(str::trim)
}

/// The paths of the new files in `git status --porcelain -uall`. Only untracked files under
/// `bench/results/` are allowed; any other change is an error naming the line.
fn new_result_files(porcelain: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for line in porcelain.lines().filter(|l| !l.is_empty()) {
        match line.strip_prefix("?? ") {
            Some(p) if p.starts_with(RESULTS_PREFIX) => out.push(p.to_owned()),
            _ => bail!("unexpected change in the tree: {line}"),
        }
    }
    Ok(out)
}

/// The numbers of the open pull requests that a new one replaces: head `bench/nightly-*` other
/// than `new_branch`, opened by the bot. `json` is the answer of `GET pulls?state=open`.
fn replaced(json: &str, new_branch: &str) -> Result<Vec<u64>> {
    let v: serde_json::Value = serde_json::from_str(json).context("pull requests are not JSON")?;
    let items = v.as_array().context("pull requests are not a list")?;
    Ok(items
        .iter()
        .filter(|p| {
            let head = p["head"]["ref"].as_str().unwrap_or_default();
            head.starts_with(BRANCH_PREFIX) && head != new_branch && p["user"]["login"] == BOT_LOGIN
        })
        .filter_map(|p| p["number"].as_u64())
        .collect())
}

/// The summaries as the body of the pull request, one after the other, then the line that names
/// where the run folders were uploaded (when they were).
fn body(summaries: &[String], artifacts: Option<&str>) -> String {
    let mut parts: Vec<String> = summaries.iter().map(|s| s.trim_end().to_owned()).collect();
    if let Some(url) = artifacts {
        parts.push(format!("Run folders: {url}"));
    }
    parts.join("\n\n") + "\n"
}

/// The git commands that start the branch of the pull request. It starts at the current `main`
/// of the remote, not at the measured commit: GitHub compares the workflow files of a new branch
/// with the default branch, so a branch on a `main` that has moved on since the measurement would
/// look like a change of the workflows and be refused (the App has no `workflows` permission).
/// The new result files are untracked, so they stay in the working tree across the checkout; each
/// file records the measured commit itself.
fn branch_commands(branch: &str) -> [Vec<&str>; 2] {
    [
        vec!["fetch", "origin", "main"],
        vec!["checkout", "-b", branch, "FETCH_HEAD"],
    ]
}

/// Runs the step.
pub fn run(
    sha: &str,
    summary: &[PathBuf],
    artifacts: Option<&str>,
    name: &str,
    email: &str,
) -> Result<()> {
    check_summaries(summary)?;
    let texts = summary
        .iter()
        .map(|f| std::fs::read_to_string(f).with_context(|| format!("cannot read {}", f.display())))
        .collect::<Result<Vec<_>>>()?;
    let ids: Vec<&str> = texts
        .iter()
        .map(|t| target_id(t).context("a summary without a target heading"))
        .collect::<Result<_>>()?;
    let porcelain = cmd::output("git", &["status", "--porcelain", "-uall"])?;
    if new_result_files(&porcelain)?.is_empty() {
        eprintln!("no new result files: no pull request");
        return Ok(());
    }
    let date = cmd::output("date", &["-u", "+%Y%m%d-%H%M%S"])?;
    let branch = branch(date.trim());
    let title = subject(&ids, sha);
    for args in branch_commands(&branch) {
        cmd::run("git", &args)?;
    }
    cmd::run("git", &["add", "--", RESULTS_PREFIX])?;
    commit(name, email, &title)?;
    cmd::run("git", &["push", "origin", &branch])?;
    let repo = crate::runner::repo()?;
    let open = cmd::output(
        "gh",
        &[
            "api",
            &format!("repos/{repo}/pulls?state=open&per_page=100"),
        ],
    )?;
    let old = replaced(&open, &branch)?;
    let url = cmd::output(
        "gh",
        &[
            "pr",
            "create",
            "--base",
            "main",
            "--head",
            &branch,
            "--title",
            &title,
            "--body",
            &body(&texts, artifacts),
        ],
    )?;
    let url = url.trim();
    let number = url
        .rsplit('/')
        .next()
        .with_context(|| format!("no pull request number in `{url}`"))?;
    println!("opened {url}");
    for n in old {
        cmd::run(
            "gh",
            &[
                "pr",
                "close",
                &n.to_string(),
                "--comment",
                &format!("Replaced by #{number}"),
                "--delete-branch",
            ],
        )?;
    }
    Ok(())
}

/// Commits with the given identity; no git config is changed.
fn commit(name: &str, email: &str, title: &str) -> Result<()> {
    cmd::run(
        "git",
        &[
            "-c",
            &format!("user.name={name}"),
            "-c",
            &format!("user.email={email}"),
            "commit",
            "-m",
            title,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_branch_starts_at_the_current_main_of_the_remote() {
        assert_eq!(
            branch_commands("bench/nightly-20261111-111015"),
            [
                vec!["fetch", "origin", "main"],
                vec![
                    "checkout",
                    "-b",
                    "bench/nightly-20261111-111015",
                    "FETCH_HEAD"
                ],
            ]
        );
    }

    #[test]
    fn subject_exact() {
        assert_eq!(
            subject(
                &["sc-elaborate", "rtl-bench/sc-elaborate", "sc-synth-sky130"],
                "1234567890abcdef1234567890abcdef12345678"
            ),
            "bench(results): corpus sc-elaborate, rtl-bench/sc-elaborate, sc-synth-sky130 at 1234567"
        );
    }

    #[test]
    fn the_branch_has_the_prefix() {
        assert_eq!(branch("20261110-024700"), "bench/nightly-20261110-024700");
    }

    #[test]
    fn missing_summary_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let there = tmp.path().join("a.md");
        std::fs::write(&there, "### t\n").unwrap();
        let gone = tmp.path().join("b.md");
        assert!(check_summaries(std::slice::from_ref(&there)).is_ok());
        let e = check_summaries(&[there, gone.clone()]).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "missing summary {}: the sweep wrote no result",
                gone.display()
            )
        );
    }

    #[test]
    fn the_target_comes_from_the_heading() {
        assert_eq!(target_id("### sc-elaborate\n\nx"), Some("sc-elaborate"));
        assert_eq!(target_id("nothing"), None);
    }

    #[test]
    fn only_untracked_results_are_allowed() {
        assert_eq!(
            new_result_files("?? bench/results/corpus/pulp/a/x.json\n").unwrap(),
            ["bench/results/corpus/pulp/a/x.json"]
        );
        assert_eq!(new_result_files("").unwrap(), Vec::<String>::new());
        for bad in [
            " M bench/results/corpus/pulp/a/x.json",
            "?? docs/x.md",
            " M Cargo.toml",
            "A  bench/results/x.json",
        ] {
            let e = new_result_files(bad).unwrap_err();
            assert_eq!(
                e.to_string(),
                format!("unexpected change in the tree: {bad}")
            );
        }
    }

    #[test]
    fn only_the_bots_older_results_pull_requests_are_replaced() {
        let j = r#"[
          {"number":1,"head":{"ref":"bench/nightly-old"},"user":{"login":"siliconcraft-bot[bot]"}},
          {"number":2,"head":{"ref":"bench/nightly-new"},"user":{"login":"siliconcraft-bot[bot]"}},
          {"number":3,"head":{"ref":"bench/nightly-x"},"user":{"login":"someone"}},
          {"number":4,"head":{"ref":"feature/y"},"user":{"login":"siliconcraft-bot[bot]"}}
        ]"#;
        assert_eq!(replaced(j, "bench/nightly-new").unwrap(), [1]);
        assert!(replaced("{}", "b").is_err());
    }

    #[test]
    fn the_body_joins_the_summaries() {
        assert_eq!(
            body(&["### a\n\nx\n".to_owned(), "### b\n".to_owned()], None),
            "### a\n\nx\n\n### b\n"
        );
    }

    #[test]
    fn the_body_names_the_uploaded_run_folders() {
        assert_eq!(
            body(
                &["### a\n".to_owned()],
                Some("s3://siliconcraft/ci/nightly/20261114T070000Z/")
            ),
            "### a\n\nRun folders: s3://siliconcraft/ci/nightly/20261114T070000Z/\n"
        );
    }
}
