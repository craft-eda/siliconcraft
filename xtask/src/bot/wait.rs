//! `bot wait-runner`: wait until the runner of the VM has registered and is online.
//!
//! A VM that never boots or is preempted before its runner registers would leave the `bench` job
//! queued for a day. The wait fails after a bounded number of polls so `cleanup` can delete the VM.

use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::cmd;

/// Seconds between two polls.
const POLL_SECONDS: u64 = 15;

/// Whether the runner `name` is in the JSON of `actions/runners` and online.
fn runner_online(json: &str, name: &str) -> Result<bool> {
    let v: serde_json::Value = serde_json::from_str(json).context("runners are not JSON")?;
    let runners = v["runners"].as_array().context("no runners list")?;
    Ok(runners
        .iter()
        .any(|r| r["name"] == name && r["status"] == "online"))
}

/// The number of polls that fill `minutes`.
fn polls(minutes: u64) -> u64 {
    (minutes * 60).div_ceil(POLL_SECONDS)
}

/// Polls until the runner is online. The loop is bounded by count, not by the clock.
pub fn run(name: &str, timeout_min: u64) -> Result<()> {
    let repo = crate::runner::repo()?;
    let path = format!("repos/{repo}/actions/runners?per_page=100");
    for i in 0..polls(timeout_min) {
        if i > 0 {
            std::thread::sleep(Duration::from_secs(POLL_SECONDS));
        }
        if runner_online(&cmd::output("gh", &["api", &path])?, name)? {
            println!("runner {name} is online");
            return Ok(());
        }
    }
    bail!("runner {name} did not come online in {timeout_min} minutes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(status: &str) -> String {
        format!(
            r#"{{"total_count":2,"runners":[{{"name":"other","status":"online"}},{{"name":"sc-bench-1-1-1","status":"{status}"}}]}}"#
        )
    }

    #[test]
    fn online_offline_and_absent() {
        assert!(runner_online(&list("online"), "sc-bench-1-1-1").unwrap());
        assert!(!runner_online(&list("offline"), "sc-bench-1-1-1").unwrap());
        assert!(!runner_online(&list("online"), "sc-bench-1-2-1").unwrap());
        assert!(!runner_online(r#"{"runners":[]}"#, "x").unwrap());
        assert!(runner_online("{}", "x").is_err());
    }

    #[test]
    fn the_poll_count_fills_the_timeout() {
        assert_eq!(polls(20), 80);
        assert_eq!(polls(1), 4);
    }
}
