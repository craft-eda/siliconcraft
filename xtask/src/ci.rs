//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks.
//!
//! Property tests run with the fixed seed `PROPTEST_RNG_SEED=20261025`, so a CI
//! failure repeats locally. To try another seed, run
//! `PROPTEST_RNG_SEED=<number> cargo nextest run --workspace`. Open-ended
//! exploration belongs in `cargo xtask fuzz`.

use std::path::Path;

use anyhow::Result;
use clap::CommandFactory;

use crate::{
    Cli, cache, cmd, conflict, coverage, docs, examples, help_examples, layers, lints, trailers,
    workspace_root,
};

/// The fixed seed of property tests in CI.
const PROPTEST_SEED: &str = "20261025";

/// The checks of the repository's text: files and commit messages.
fn repo_text_checks(root: &Path) -> Result<()> {
    conflict::check(root)?;
    trailers::check(root)
}

/// The profiling feature must keep building.
fn tracy_checks() -> Result<()> {
    for krate in ["sc-app", "sc-cli"] {
        cmd::run(
            "cargo",
            &["check", "-p", krate, "--features", "tracy", "--locked"],
        )?;
    }
    Ok(())
}

pub fn run() -> Result<()> {
    let root = workspace_root();
    std::env::set_current_dir(&root)?;
    cmd::run("taplo", &["fmt", "--check"])?;
    cmd::run("cargo", &["fmt", "--all", "--check"])?;
    cmd::run(
        "cargo",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    // The optional features of sc-app must keep building and passing on their own.
    cmd::run(
        "cargo",
        &[
            "clippy",
            "-p",
            "sc-app",
            "--no-default-features",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    tracy_checks()?;
    sc_cli_without_tui()?;
    cmd::run_with(
        "cargo",
        &[
            "doc",
            "--workspace",
            "--no-deps",
            "--document-private-items",
            "--locked",
        ],
        None,
        &[("RUSTDOCFLAGS", "-D warnings")],
    )?;
    cmd::run("cargo-machete", &[])?;
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "--workspace",
            "--locked",
            "--no-tests=pass",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )?;
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "-p",
            "sc-app",
            "--no-default-features",
            "--locked",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )?;
    cmd::run("cargo", &["deny", "--locked", "check"])?;
    layers::check(&root)?;
    coverage::run()?;
    lints::check(&root)?;
    repo_text_checks(&root)?;
    examples::run(&root, false, None)?;
    help_examples::run(&root, false)?;
    docs::run(&root, docs::Action::Build, &Cli::command())?;
    cache::stats()
}

/// The terminal UI is the default feature `tui` of sc-cli; without it `sc run FLOW` still
/// builds and prints plain lines. The workspace runs cover the default.
fn sc_cli_without_tui() -> Result<()> {
    cmd::run(
        "cargo",
        &[
            "clippy",
            "-p",
            "sc-cli",
            "--no-default-features",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "-p",
            "sc-cli",
            "--no-default-features",
            "--locked",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )
}

#[cfg(test)]
mod tests {
    /// The mutation controls of `sc-equiv-model` run in the workspace test step: the crate names
    /// itself as a dev-dependency with the feature, so its test builds have it on, and
    /// `tests/mutations.rs` does not compile without it. No separate step runs them again.
    #[test]
    fn ci_runs_mutation_controls() {
        let ci = include_str!("ci.rs");
        let run =
            &ci[ci.find("pub fn run()").unwrap_or(0)..ci.find("#[cfg(test)]").unwrap_or(ci.len())];
        let live: Vec<&str> = run
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        // The nextest step of the whole workspace: `"nextest", "run", "--workspace"` in a row.
        let words: Vec<&str> = live
            .iter()
            .map(|l| l.trim().trim_end_matches(','))
            .filter(|l| l.starts_with('"') && l.ends_with('"'))
            .collect();
        assert!(
            words
                .windows(3)
                .any(|w| w == ["\"nextest\"", "\"run\"", "\"--workspace\""]),
            "the workspace nextest step must stay"
        );
        let manifest = include_str!("../../crates/sc-equiv-model/Cargo.toml");
        let dev = manifest
            .split("[dev-dependencies]")
            .nth(1)
            .unwrap_or_default();
        assert!(
            dev.lines().any(|l| l.starts_with("sc-equiv-model")
                && l.contains("features = [\"mutation-controls\"]")),
            "the self dev-dependency that turns on mutation-controls is missing"
        );
    }
}
