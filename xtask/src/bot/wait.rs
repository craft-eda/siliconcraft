//! `bot wait-runner`: wait until the runner of the VM has registered and is online.
//!
//! A VM that never boots or is preempted before its runner registers would leave the `bench` job
//! queued for a day. The wait fails after a bounded number of polls so `cleanup` can delete the VM.

use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::cmd;

/// Seconds between two polls.
const POLL_SECONDS: u64 = 15;

/// Whether the runner `name` is in the JSON of `actions/runners`, a list of its pages, and online.
fn runner_online(json: &str, name: &str) -> Result<bool> {
    let pages: Vec<serde_json::Value> =
        serde_json::from_str(json).context("runners are not a JSON list of pages")?;
    let mut online = false;
    for page in &pages {
        let runners = page["runners"].as_array().context("no runners list")?;
        online |= runners
            .iter()
            .any(|r| r["name"] == name && r["status"] == "online");
    }
    Ok(online)
}

/// The number of polls that fill `minutes`.
fn polls(minutes: u64) -> u64 {
    (minutes * 60).div_ceil(POLL_SECONDS)
}

/// Asks up to `polls` times whether the runner is online, with `pause` before every question but
/// the first. A question that fails counts as "not online yet": one failed request must not end
/// the wait. The error of the last question is returned when no question gave "online".
fn wait(
    polls: u64,
    mut pause: impl FnMut(),
    mut ask: impl FnMut() -> Result<bool>,
) -> Result<bool> {
    let mut last = Ok(false);
    for i in 0..polls {
        if i > 0 {
            pause();
        }
        last = ask();
        match &last {
            Ok(true) => return last,
            Ok(false) => {}
            Err(e) => eprintln!("wait-runner: {e:#}"),
        }
    }
    last
}

/// Polls until the runner is online. The loop is bounded by count, not by the clock.
pub fn run(name: &str, timeout_min: u64) -> Result<()> {
    let repo = crate::runner::repo()?;
    let path = format!("repos/{repo}/actions/runners?per_page=100");
    let online = wait(
        polls(timeout_min),
        || std::thread::sleep(Duration::from_secs(POLL_SECONDS)),
        || {
            let pages = cmd::output("gh", &["api", "--paginate", "--slurp", &path])?;
            runner_online(&pages, name)
        },
    )
    .with_context(|| format!("runner {name} did not come online in {timeout_min} minutes"))?;
    if !online {
        bail!("runner {name} did not come online in {timeout_min} minutes");
    }
    println!("runner {name} is online");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(status: &str) -> String {
        format!(
            r#"[{{"total_count":2,"runners":[{{"name":"other","status":"online"}}]}},{{"total_count":2,"runners":[{{"name":"sc-bench-1-1-1","status":"{status}"}}]}}]"#
        )
    }

    #[test]
    fn online_offline_and_absent() {
        assert!(runner_online(&list("online"), "sc-bench-1-1-1").unwrap());
        assert!(!runner_online(&list("offline"), "sc-bench-1-1-1").unwrap());
        assert!(!runner_online(&list("online"), "sc-bench-1-2-1").unwrap());
        assert!(!runner_online(r#"[{"runners":[]}]"#, "x").unwrap());
        assert!(runner_online("[{}]", "x").is_err());
    }

    #[test]
    fn the_poll_count_fills_the_timeout() {
        assert_eq!(polls(20), 80);
        assert_eq!(polls(1), 4);
    }

    #[test]
    fn a_failed_question_does_not_end_the_wait() {
        let mut answers = [Err(anyhow::anyhow!("HTTP 502")), Ok(false), Ok(true)].into_iter();
        let mut pauses = 0;
        assert!(wait(4, || pauses += 1, || answers.next().unwrap()).unwrap());
        assert_eq!(pauses, 2);
    }

    #[test]
    fn the_wait_ends_with_the_last_answer() {
        assert!(!wait(3, || {}, || Ok(false)).unwrap());
        let mut asked = 0;
        let e = wait(
            3,
            || {},
            || {
                asked += 1;
                Err(anyhow::anyhow!("HTTP 401"))
            },
        );
        assert_eq!(e.unwrap_err().to_string(), "HTTP 401");
        assert_eq!(asked, 3);
    }
}
