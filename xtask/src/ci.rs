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

/// The mutation control run of the equivalence model: every seeded rule fault must be caught by
/// at least one rule check.
const MUTATION_CONTROLS: &[&str] = &[
    "nextest",
    "run",
    "-p",
    "sc-equiv-model",
    "--features",
    "mutation-controls",
    "--locked",
];

/// The checks of the repository's text: files and commit messages.
fn repo_text_checks(root: &Path) -> Result<()> {
    conflict::check(root)?;
    trailers::check(root)
}

/// The mutation control run, with the fixed property test seed.
fn mutation_controls() -> Result<()> {
    cmd::run_with(
        "cargo",
        MUTATION_CONTROLS,
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )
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
    mutation_controls()?;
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
    use super::*;

    /// The text of `run` (before this test module).
    fn run_text() -> &'static str {
        let src = include_str!("ci.rs");
        let start = src.find("pub fn run()").unwrap_or(0);
        let end = src.find("#[cfg(test)]").unwrap_or(src.len());
        &src[start..end]
    }

    #[test]
    fn ci_runs_mutation_controls() {
        assert!(
            run_text().contains("mutation_controls()?;"),
            "the step list of ci.rs must run the mutation controls"
        );
        let pos = MUTATION_CONTROLS.iter().position(|a| *a == "--features");
        assert_eq!(
            pos.and_then(|i| MUTATION_CONTROLS.get(i + 1)),
            Some(&"mutation-controls")
        );
        assert!(MUTATION_CONTROLS.contains(&"sc-equiv-model"));
        let src = include_str!("ci.rs");
        let helper = src.find("fn mutation_controls()").unwrap_or(0);
        let body = &src[helper..helper + 200];
        assert!(body.contains("MUTATION_CONTROLS") && body.contains("PROPTEST_RNG_SEED"));
    }
}
