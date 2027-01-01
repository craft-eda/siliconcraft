//! `bot push-base`: the commit a push run on `main` compares with.
//!
//! A push run checks the crates that changed since its base. The commit before the push is not
//! enough: the run of that commit may have failed, may have been cancelled while it waited, or may
//! have skipped the check for a `Local-CI` trailer, and its changes would then be in no run. The
//! base is the head of the newest run whose check itself passed. The check of a push run is found
//! by the name of its step, and only a workflow that takes its base from here has a step of that
//! name, so everything up to such a head was checked. The full check of the nightly run counts too.
//! Without such a run the base is the zero hash, which `cargo xtask ci --affected` takes as a full
//! run.

use anyhow::{Context, Result};
use serde_json::Value;

use crate::cmd;

/// The name of the check step of a push run (`ci.yml`).
pub const PUSH_STEP: &str = "Check since the last checked commit";

/// The name of the check step of the nightly run (`nightly.yml`).
pub const NIGHTLY_STEP: &str = "Full check";

/// The base that gives a full run.
const NONE: &str = "0000000000000000000000000000000000000000";

/// How many green runs of a workflow are looked at.
const RUNS: usize = 50;

/// A green run on `main`.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    created: String,
    id: u64,
    head: String,
    /// The step that holds the check.
    step: &'static str,
}

/// The runs in the JSON of `actions/workflows/<file>/runs`.
fn runs(json: &str, step: &'static str) -> Result<Vec<Run>> {
    let page: Value = serde_json::from_str(json).context("the runs are not JSON")?;
    page["workflow_runs"]
        .as_array()
        .context("no list of runs")?
        .iter()
        .map(|r| {
            Ok(Run {
                created: r["created_at"]
                    .as_str()
                    .context("a run has no date")?
                    .into(),
                id: r["id"].as_u64().context("a run has no id")?,
                head: r["head_sha"].as_str().context("a run has no head")?.into(),
                step,
            })
        })
        .collect()
}

/// Whether a step `name` passed in the JSON of `actions/runs/<id>/jobs`. A skipped step did not.
fn step_passed(json: &str, name: &str) -> Result<bool> {
    let page: Value = serde_json::from_str(json).context("the jobs are not JSON")?;
    let jobs = page["jobs"].as_array().context("no list of jobs")?;
    Ok(jobs
        .iter()
        .filter_map(|j| j["steps"].as_array())
        .flatten()
        .any(|s| s["name"] == name && s["conclusion"] == "success"))
}

/// The head of the newest run that is in the history of the pushed commit and whose check passed.
fn pick(
    mut runs: Vec<Run>,
    in_history: impl Fn(&str) -> bool,
    mut checked: impl FnMut(&Run) -> Result<bool>,
) -> Result<Option<String>> {
    // The dates are UTC in one format, so the order of the text is the order in time.
    runs.sort_by(|a, b| (&b.created, b.id).cmp(&(&a.created, a.id)));
    for r in runs {
        if in_history(&r.head) && checked(&r)? {
            return Ok(Some(r.head));
        }
    }
    Ok(None)
}

fn find() -> Result<Option<String>> {
    let repo = crate::runner::repo()?;
    let api = |path: &str| cmd::output("gh", &["api", &format!("repos/{repo}/actions/{path}")]);
    let list = |file: &str, filter: &str, step| {
        let path =
            format!("workflows/{file}/runs?branch=main&status=success{filter}&per_page={RUNS}");
        runs(&api(&path)?, step)
    };
    let mut all = list("ci.yml", "&event=push", PUSH_STEP)?;
    all.extend(list("nightly.yml", "", NIGHTLY_STEP)?);
    pick(
        all,
        |head| cmd::output("git", &["merge-base", "--is-ancestor", head, "HEAD"]).is_ok(),
        |r| step_passed(&api(&format!("runs/{}/jobs?per_page=100", r.id))?, r.step),
    )
}

/// Prints the base on the standard output. A question to GitHub that fails gives the full run, not
/// a smaller one.
pub fn run() {
    let base = find().unwrap_or_else(|e| {
        eprintln!("::warning::push-base: {e:#}");
        None
    });
    if base.is_none() {
        eprintln!("push-base: no checked run found, so this run is full");
    }
    println!("{}", base.as_deref().unwrap_or(NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_of(created: &str, id: u64, head: &str) -> Run {
        Run {
            created: created.to_owned(),
            id,
            head: head.to_owned(),
            step: PUSH_STEP,
        }
    }

    fn jobs(conclusion: &str) -> String {
        format!(
            r#"{{"jobs":[{{"name":"launch","steps":[{{"name":"Set up job","conclusion":"success"}}]}},{{"name":"ci","steps":[{{"name":"{PUSH_STEP}","conclusion":"{conclusion}"}}]}},{{"name":"publish"}}]}}"#
        )
    }

    #[test]
    fn the_runs_are_read_from_the_answer() {
        let json = r#"{"total_count":1,"workflow_runs":[{"id":7,"head_sha":"abc","created_at":"2026-12-30T15:52:13Z"}]}"#;
        assert_eq!(
            runs(json, PUSH_STEP).unwrap(),
            [run_of("2026-12-30T15:52:13Z", 7, "abc")]
        );
        assert!(runs(r#"{"message":"Not Found"}"#, PUSH_STEP).is_err());
    }

    /// A run with a `Local-CI` trailer is green and skips the step. A run of a workflow without the
    /// step had the commit before its push as its base.
    #[test]
    fn only_a_step_that_passed_is_a_check() {
        assert!(step_passed(&jobs("success"), PUSH_STEP).unwrap());
        assert!(!step_passed(&jobs("skipped"), PUSH_STEP).unwrap());
        assert!(!step_passed(&jobs("failure"), PUSH_STEP).unwrap());
        assert!(!step_passed(&jobs("success"), NIGHTLY_STEP).unwrap());
        assert!(step_passed("{}", PUSH_STEP).is_err());
    }

    #[test]
    fn the_base_is_the_newest_checked_run_in_the_history() {
        let all = || {
            vec![
                run_of("2026-12-30T10:00:00Z", 1, "old"),
                run_of("2026-12-30T13:00:00Z", 4, "elsewhere"),
                run_of("2026-12-30T12:00:00Z", 3, "trailer"),
                run_of("2026-12-30T11:00:00Z", 2, "checked"),
            ]
        };
        let base = pick(
            all(),
            |h| h != "elsewhere",
            |r| {
                assert_ne!(r.head, "elsewhere");
                Ok(r.head != "trailer")
            },
        );
        assert_eq!(base.unwrap().as_deref(), Some("checked"));
        assert_eq!(pick(all(), |_| true, |_| Ok(false)).unwrap(), None);
        assert!(pick(all(), |_| true, |_| anyhow::bail!("HTTP 502")).is_err());
    }

    /// No checked run must give the full run. An empty base would be the merge base with
    /// `origin/main`, which is the pushed commit itself.
    #[test]
    fn no_checked_run_gives_the_full_run() {
        assert_eq!(crate::affected::resolve_base(Some(NONE)), None);
    }
}
