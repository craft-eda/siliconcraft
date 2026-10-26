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

/// The directory that holds the nix GC roots of the fetched libraries.
fn gcroots_dir(home: &Path) -> PathBuf {
    home.join(".cache/siliconcraft/gcroots")
}

/// The packages that `--gcroots` roots, each as `(flake attribute, out-link name)`.
const GCROOT_PACKAGES: [(&str, &str); 2] =
    [(".#sky130-hd", "sky130-hd"), (".#ispd2005", "ispd2005")];

/// Builds the sky130 library and the ISPD 2005 benchmarks with out-links in the
/// GC-root directory, so the runner's nix garbage collection keeps the files between
/// runs.
pub fn gcroots() -> Result<()> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let dir = gcroots_dir(Path::new(&home));
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for (attr, name) in GCROOT_PACKAGES {
        let link = dir.join(name);
        let link = link.to_string_lossy();
        cmd::run("nix", &["build", attr, "--out-link", &link])?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcroots_dir_is_under_home() {
        assert_eq!(
            gcroots_dir(Path::new("/home/u")),
            Path::new("/home/u/.cache/siliconcraft/gcroots")
        );
    }
}
