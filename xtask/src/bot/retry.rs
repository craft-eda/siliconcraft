//! `bot retry`: the next attempt of a run that lost its VM.

use anyhow::Result;

use super::{Cause, ISSUE_LABEL};
use crate::cmd;

/// The attempt after `attempt` and its provisioning model: attempts 1 and 2 are spot, 3 is
/// standard, then none. A cause other than a lost VM is not retried.
#[must_use]
pub fn next(attempt: u32, cause: Cause) -> Option<(u32, &'static str)> {
    if cause == Cause::Other {
        return None;
    }
    match attempt {
        1 => Some((2, "spot")),
        2 => Some((3, "standard")),
        _ => None,
    }
}

/// The body of the issue comment for a run without a VM.
fn note(cause: Cause, attempt: u32, run_url: &str) -> String {
    let why = match cause {
        Cause::Preempted => "the VM was preempted",
        Cause::Stockout => "there was no capacity to create the VM",
        Cause::Other => "the run failed",
    };
    format!("Attempt {attempt} has no result: {why}. All attempts are used. Run: {run_url}")
}

fn open_issue() -> Result<Option<String>> {
    let n = cmd::output(
        "gh",
        &[
            "issue",
            "list",
            "--label",
            ISSUE_LABEL,
            "--state",
            "open",
            "--json",
            "number",
            "--jq",
            ".[0].number // empty",
        ],
    )?;
    let n = n.trim();
    Ok((!n.is_empty()).then(|| n.to_owned()))
}

/// The line of the step output that tells the workflow whether a next attempt was started: the
/// rows of a run with no next attempt are recorded from the bucket by the `cleanup` job.
#[must_use]
pub fn output_line(started: bool) -> String {
    format!("next={started}\n")
}

fn set_output(started: bool) {
    use std::io::Write as _;
    if let Some(path) = std::env::var_os("GITHUB_OUTPUT")
        && let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path)
    {
        let _ = f.write_all(output_line(started).as_bytes());
    }
}

/// Runs the retry step.
pub fn run(attempt: u32, cause: Cause, force: bool, run_url: &str) -> Result<()> {
    set_output(next(attempt, cause).is_some());
    if let Some((attempt, provisioning)) = next(attempt, cause) {
        return cmd::run(
            "gh",
            &[
                "workflow",
                "run",
                "bench-nightly.yml",
                "--ref",
                "main",
                "-f",
                &format!("attempt={attempt}"),
                "-f",
                &format!("provisioning={provisioning}"),
                "-f",
                &format!("force={force}"),
            ],
        );
    }
    if cause == Cause::Other {
        eprintln!("not retried: the red run is the signal");
        return Ok(());
    }
    let body = note(cause, attempt, run_url);
    match open_issue()? {
        Some(n) => cmd::run("gh", &["issue", "comment", &n, "--body", &body]),
        None => cmd::run(
            "gh",
            &[
                "issue",
                "create",
                "--title",
                "Scheduled benchmark has no VM",
                "--label",
                ISSUE_LABEL,
                "--body",
                &body,
            ],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_ladder() {
        for cause in [Cause::Preempted, Cause::Stockout] {
            assert_eq!(next(1, cause), Some((2, "spot")));
            assert_eq!(next(2, cause), Some((3, "standard")));
            assert_eq!(next(3, cause), None);
            assert_eq!(next(4, cause), None);
        }
        for attempt in 1..=4 {
            assert_eq!(next(attempt, Cause::Other), None);
        }
    }

    #[test]
    fn the_output_says_whether_a_next_attempt_started() {
        assert_eq!(output_line(true), "next=true\n");
        assert_eq!(output_line(false), "next=false\n");
    }

    #[test]
    fn the_note_names_the_cause_and_the_run() {
        assert_eq!(
            note(Cause::Stockout, 3, "https://x/run/1"),
            "Attempt 3 has no result: there was no capacity to create the VM. All attempts are used. Run: https://x/run/1"
        );
        assert!(note(Cause::Preempted, 3, "u").contains("preempted"));
    }
}
