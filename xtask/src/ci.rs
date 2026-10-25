//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks.

use anyhow::Result;
use clap::CommandFactory;

use crate::{Cli, cache, cmd, docs, layers, workspace_root};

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
    cmd::run(
        "cargo",
        &[
            "nextest",
            "run",
            "--workspace",
            "--locked",
            "--no-tests=pass",
        ],
    )?;
    cmd::run("cargo", &["deny", "--locked", "check"])?;
    layers::check(&root)?;
    docs::run(&root, docs::Action::Build, &Cli::command())?;
    cache::stats()
}
