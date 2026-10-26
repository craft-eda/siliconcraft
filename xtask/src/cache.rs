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

/// The packages `cargo xtask ci` needs, each as `(flake attribute, out-link name)`.
const CI_PACKAGES: [(&str, &str); 1] = [(".#sky130-hd", "sky130-hd")];

/// The packages that only `nix develop .#bench` needs: the ISPD 2005 benchmarks and Limbo.
const BENCH_PACKAGES: [(&str, &str); 3] = [
    (".#ispd2005", "ispd2005"),
    (".#limbo-src", "limbo-src"),
    (".#limbo-bookshelf-dump", "limbo-bookshelf-dump"),
];

/// The packages that `--gcroots` roots: those of CI, and with `bench` also those of the
/// benchmarks. CI must not fetch the benchmarks.
fn gcroot_packages(bench: bool) -> Vec<(&'static str, &'static str)> {
    let mut v = CI_PACKAGES.to_vec();
    if bench {
        v.extend(BENCH_PACKAGES);
    }
    v
}

/// Builds the packages of [`gcroot_packages`] with out-links in the GC-root directory, so
/// the runner's nix garbage collection keeps the files between runs.
pub fn gcroots(bench: bool) -> Result<()> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let dir = gcroots_dir(Path::new(&home));
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for (attr, name) in gcroot_packages(bench) {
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
    fn ci_roots_do_not_include_the_benchmarks() {
        let names = |bench| -> Vec<&str> { gcroot_packages(bench).iter().map(|p| p.1).collect() };
        assert_eq!(names(false), ["sky130-hd"]);
        assert_eq!(
            names(true),
            ["sky130-hd", "ispd2005", "limbo-src", "limbo-bookshelf-dump"]
        );
    }

    #[test]
    fn gcroots_dir_is_under_home() {
        assert_eq!(
            gcroots_dir(Path::new("/home/u")),
            Path::new("/home/u/.cache/siliconcraft/gcroots")
        );
    }
}
