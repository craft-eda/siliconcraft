//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks.
//!
//! Property tests run with the fixed seed `PROPTEST_RNG_SEED=20261025`, so a CI
//! failure repeats locally. To try another seed, run
//! `PROPTEST_RNG_SEED=<number> cargo nextest run --workspace`. Open-ended
//! exploration belongs in `cargo xtask fuzz`.

use anyhow::{Context, Result};
use clap::CommandFactory;

use crate::{
    Cli, cache, cmd, coverage, docs, examples, help_examples, layers, lints, workspace_root,
};

/// The fixed seed of property tests in CI.
const PROPTEST_SEED: &str = "20261025";

/// Exercise the pure API and patched runtime without workspace feature unification.
fn isolated_tests(root: &std::path::Path) -> Result<()> {
    for features in [&[][..], &["--features", "command_line"][..]] {
        let mut args = vec![
            "nextest",
            "run",
            "-p",
            "sc-api",
            "--no-default-features",
            "--locked",
        ];
        args.extend_from_slice(features);
        cmd::run_with(
            "cargo",
            &args,
            None,
            &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
        )?;
    }
    rayon_runtime_tests(root)
}

/// Test the excluded dependency's actual constructor in an isolated process.
fn rayon_runtime_tests(root: &std::path::Path) -> Result<()> {
    let target = root.join("target");
    cmd::run_with(
        "cargo",
        &[
            "nextest",
            "run",
            "--manifest-path",
            "third-party/rayon-core/Cargo.toml",
            "--target-dir",
            target
                .to_str()
                .context("workspace target path is not UTF-8")?,
            "--lib",
            "--locked",
            "--test-threads",
            "1",
            "sleep::allocation_tests::sleep_condvars_are_initialized_before_dispatch",
        ],
        None,
        &[("PROPTEST_RNG_SEED", PROPTEST_SEED)],
    )
}

/// Check both locked graphs built by CI against the shared dependency policy.
fn dependency_policy() -> Result<()> {
    cmd::run("cargo", &["deny", "--locked", "check"])?;
    cmd::run(
        "cargo",
        &[
            "deny",
            "--manifest-path",
            "third-party/rayon-core/Cargo.toml",
            "--locked",
            "check",
        ],
    )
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
    isolated_tests(&root)?;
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
    dependency_policy()?;
    layers::check(&root)?;
    coverage::run()?;
    lints::check(&root)?;
    examples::run(&root, false, None)?;
    help_examples::run(&root, false)?;
    docs::run(&root, docs::Action::Build, &Cli::command())?;
    cache::stats()
}
