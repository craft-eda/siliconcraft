//! The CI entry point. The workflow runs only `cargo xtask ci`, so a local run
//! checks exactly what CI checks.

use anyhow::Result;

use crate::{cache, cmd, layers, workspace_root};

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
    layers::check(&workspace_root())?;
    cache::stats()
}
