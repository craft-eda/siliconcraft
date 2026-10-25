//! Build-cache statistics.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cmd;

pub fn stats() -> Result<()> {
    if std::env::var_os("RUSTC_WRAPPER").is_some_and(|w| w == "sccache") && cmd::exists("sccache") {
        cmd::run("sccache", &["--show-stats"])?;
    } else {
        eprintln!("cache: sccache is not active (run inside `nix develop`)");
    }
    Ok(())
}

/// Deletes `CARGO_TARGET_DIR`, or the workspace `target/` when it is unset.
pub fn clean_target(root: &Path) -> Result<()> {
    let dir =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    if dir.exists() {
        eprintln!("cache: deleting {}", dir.display());
        std::fs::remove_dir_all(&dir)
            .with_context(|| format!("cannot delete {}", dir.display()))?;
    }
    Ok(())
}
