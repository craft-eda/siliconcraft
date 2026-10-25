//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks.

use anyhow::Result;
use clap::CommandFactory;

use crate::{Cli, cache, cmd, docs, layers, workspace_root};

pub fn run() -> Result<()> {
    cmd::run("cargo", &["fmt", "--all", "--check"])?;
    cmd::run(
        "cargo",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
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
    let root = workspace_root();
    layers::check(&root)?;
    docs::run(&root, docs::Action::Build, &Cli::command())?;
    cache::stats()
}
