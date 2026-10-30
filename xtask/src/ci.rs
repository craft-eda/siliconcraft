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
    cmd::run(
        "cargo",
        &["check", "-p", "sc-app", "--features", "tracy", "--locked"],
    )?;
    cmd::run(
        "cargo",
        &["check", "-p", "sc-cli", "--features", "tracy", "--locked"],
    )?;
    // `sc watch` is behind the `tui` feature and `sc shell` behind the `shell` feature. The
    // clippy run above covers both (all features); the workspace tests below do not.
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "-p",
            "sc-cli",
            "--features",
            "tui,shell",
            "--locked",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )?;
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
