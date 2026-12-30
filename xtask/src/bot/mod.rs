//! `cargo xtask bot`: the steps of the scheduled benchmark that the GitHub App performs.
//!
//! `results-pr` opens the pull request with the new result files, `merge-check` decides whether
//! the workflow may merge it, `retry` starts the next attempt of a run that lost its VM. The calls
//! to `gh` and `git` are small functions; the decisions are pure and tested.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Subcommand, ValueEnum};

pub mod base;
mod commit;
mod merge;
mod pr;
mod retry;
mod wait;

/// The login of the App that opens the results pull requests. One place, so a rename is one line.
pub const BOT_LOGIN: &str = "siliconcraft-bot[bot]";

/// The branch prefix of the results pull requests.
pub const BRANCH_PREFIX: &str = "bench/nightly-";

/// The only folder a results pull request may change.
pub const RESULTS_PREFIX: &str = "bench/results/";

/// The label of the issue that reports a run without a VM.
pub const ISSUE_LABEL: &str = "C-bench-nightly";

/// Why a run has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Cause {
    /// The VM was taken away.
    Preempted,
    /// No capacity to create the VM.
    Stockout,
    /// Anything else: not retried, the red run is the signal.
    Other,
}

/// The actions of `bot`.
#[derive(Subcommand)]
pub enum Action {
    /// Commit the new files under `bench/results/`, push a `bench/nightly-*` branch, close the
    /// open results pull requests it replaces and open a new one with the summaries as body.
    ResultsPr {
        /// The commit the sweeps ran on.
        #[arg(long)]
        sha: String,
        /// A summary file written by `--summary` of a sweep; repeatable. Each must exist.
        #[arg(long = "summary", value_name = "FILE", required = true)]
        summary: Vec<PathBuf>,
        /// Where the run folders were uploaded (`bench upload` prints it); a line in the body.
        #[arg(long, value_name = "URL")]
        artifacts: Option<String>,
        /// The name of the author of the commit (no git config is changed).
        #[arg(long)]
        author_name: String,
        /// The e-mail of the author of the commit.
        #[arg(long)]
        author_email: String,
    },
    /// Fail unless the pull request only adds results, comes from the bot on a
    /// `bench/nightly-*` branch and passed `light` on its head commit.
    MergeCheck {
        /// The number of the pull request.
        pr: u64,
    },
    /// Start the next attempt of the benchmark, or report that the attempts are used up.
    Retry {
        /// The attempt that failed.
        #[arg(long)]
        attempt: u32,
        #[arg(long, value_enum)]
        cause: Cause,
        /// Pass `force` on to the next attempt.
        #[arg(long)]
        force: bool,
        /// The commit that the failed attempt measured; the next attempt measures the same one, so
        /// it finds the rows of the finished designs. The head of `main` when not given.
        #[arg(long)]
        commit: Option<String>,
        /// The URL of the failed run.
        #[arg(long)]
        run_url: String,
    },
    /// Print the commit the nightly measures: the one asked for when it has the nightly contract
    /// (`bench/nightly-api`) of this checkout, else nothing (the head of `main`) and a warning.
    PickCommit {
        /// The commit of the first attempt; empty or missing for the head of `main`.
        #[arg(long)]
        commit: Option<String>,
    },
    /// Print the commit a push run on `main` compares with: the head of the newest run whose check
    /// passed, or the zero hash (a full run) when there is none.
    PushBase,
    /// Wait until the runner of the benchmark VM is registered and online; fail after the
    /// timeout, so a VM that never came up does not leave the job queued.
    WaitRunner {
        /// The runner name (the name in the JIT config).
        #[arg(long)]
        name: String,
        /// How long to wait, in minutes.
        #[arg(long, default_value_t = 20)]
        timeout_min: u64,
    },
}

/// Runs an action.
///
/// # Errors
/// The error of the action.
pub fn run(action: &Action) -> Result<()> {
    match action {
        Action::ResultsPr {
            sha,
            summary,
            artifacts,
            author_name,
            author_email,
        } => pr::run(
            sha,
            summary,
            artifacts.as_deref(),
            author_name,
            author_email,
        ),
        Action::MergeCheck { pr } => merge::run(*pr),
        Action::Retry {
            attempt,
            cause,
            force,
            commit,
            run_url,
        } => retry::run(*attempt, *cause, *force, commit.as_deref(), run_url),
        Action::PickCommit { commit } => commit::run(commit.as_deref()),
        Action::PushBase => {
            base::run();
            Ok(())
        }
        Action::WaitRunner { name, timeout_min } => wait::run(name, *timeout_min),
    }
}
