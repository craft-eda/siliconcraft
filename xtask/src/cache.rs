//! Build-cache statistics.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cmd;

/// Whether cargo compiles through sccache.
pub fn sccache_active() -> bool {
    std::env::var_os("RUSTC_WRAPPER")
        .is_some_and(|w| w == "sccache" || w.to_string_lossy().ends_with("-sc-rustc-wrapper"))
        && cmd::exists("sccache")
}

pub fn stats() -> Result<()> {
    if sccache_active() {
        cmd::run("sccache", &["--show-stats"])?;
    } else if std::env::var_os("SILICONCRAFT_BUILD_CACHE").is_some_and(|c| c == "mbx") {
        cmd::run("mbx", &["cache", "stats"])?;
    } else {
        eprintln!("cache: no build cache is active (run inside `nix develop`)");
    }
    Ok(())
}

/// The directory that holds the nix GC roots of the fetched libraries.
fn gcroots_dir(home: &Path) -> PathBuf {
    home.join(".cache/siliconcraft/gcroots")
}

/// The packages `cargo xtask ci` needs, each as `(flake attribute, out-link name)`.
const CI_PACKAGES: [(&str, &str); 4] = [
    (".#sky130-hd", "sky130-hd"),
    (".#sky130-sram", "sky130-sram"),
    (".#sky130-io", "sky130-io"),
    (".#ihp-io", "ihp-io"),
];

/// The packages that only `nix develop .#bench` needs: the ISPD 2005 benchmarks, the contest
/// scripts and Limbo.
const BENCH_PACKAGES: [(&str, &str); 6] = [
    (".#ispd2005", "ispd2005"),
    (".#ispd2005-scripts", "ispd2005-scripts"),
    (".#ispd2008", "ispd2008"),
    (".#ispd2008-eval", "ispd2008-eval"),
    (".#limbo-src", "limbo-src"),
    (".#limbo-bookshelf-dump", "limbo-bookshelf-dump"),
];

/// The packages that only `nix develop .#ref` needs: the external timing references
/// (`OpenSTA`, `OpenROAD`), the reference synthesis tool (Yosys), the sign-off
/// checker rIC3 with the PDK clock gate model it is checked against, and the RTL of the pinned
/// gate-level designs (Ibex and `common_cells`), the PULP and rtl-bench suites, whose
/// elaboration flow Yosys runs, and the driver of mockturtle and the EPFL suite that
/// `cargo xtask oracle logic` uses.
const REF_PACKAGES: [(&str, &str); 11] = [
    (".#opensta", "opensta"),
    (".#openroad", "openroad"),
    (".#yosys", "yosys"),
    (".#ric3", "ric3"),
    (".#sky130-models", "sky130-models"),
    (".#ibex-src", "ibex-src"),
    (".#common-cells-src", "common-cells-src"),
    (".#rtl-bench", "rtl-bench"),
    (".#equiv-tools", "equiv-tools"),
    (".#mockturtle-driver", "mockturtle-driver"),
    (".#epfl", "epfl"),
];

/// The packages that only `nix develop .#synth` needs: the pinned workers (slang), the
/// equivalence tools (the slang driver, certifaiger with `CaDiCaL` and lrat-trim; the manifest
/// roots their closure) and the RTL corpus (Ibex, the EPFL suite, sv-tests, `common_cells` and
/// the rtl-bench suite).
const SYNTH_PACKAGES: [(&str, &str); 7] = [
    (".#sc-workers", "sc-workers"),
    (".#equiv-tools", "equiv-tools"),
    (".#ibex-src", "ibex-src"),
    (".#epfl", "epfl"),
    (".#sv-tests", "sv-tests"),
    (".#common-cells-src", "common-cells-src"),
    (".#rtl-bench", "rtl-bench"),
];

/// The packages that `--gcroots` roots: those of CI, with `bench` also those of the
/// benchmarks and with `synth` also the pinned workers. CI must not fetch the benchmarks or
/// build slang.
fn gcroot_packages(bench: bool, synth: bool, reference: bool) -> Vec<(&'static str, &'static str)> {
    let mut v = CI_PACKAGES.to_vec();
    if bench {
        v.extend(BENCH_PACKAGES);
    }
    if synth {
        v.extend(SYNTH_PACKAGES);
    }
    if reference {
        v.extend(REF_PACKAGES);
    }
    v
}

/// Builds the packages of [`gcroot_packages`] with out-links in the GC-root directory, so
/// the runner's nix garbage collection keeps the files between runs.
pub fn gcroots(bench: bool, synth: bool, reference: bool) -> Result<()> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let dir = gcroots_dir(Path::new(&home));
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for (attr, name) in gcroot_packages(bench, synth, reference) {
        let link = dir.join(name);
        let link = link.to_string_lossy();
        cmd::run("nix", &["build", attr, "--out-link", &link])?;
    }
    if reference {
        // The whole shell, not only its packages: the profile keeps the shell's closure (OpenROAD
        // and the rest of the flow) from garbage collection. The first run builds it once.
        let profile = ref_shell_profile(&dir);
        let profile = profile.to_string_lossy();
        cmd::run(
            "nix",
            &["develop", ".#ref", "--profile", &profile, "-c", "true"],
        )?;
    }
    Ok(())
}

/// The profile that roots the shell `.#ref`.
fn ref_shell_profile(gcroots: &Path) -> PathBuf {
    gcroots.join("ref-shell")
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
        let names = |bench| -> Vec<&str> {
            gcroot_packages(bench, false, false)
                .iter()
                .map(|p| p.1)
                .collect()
        };
        assert_eq!(
            names(false),
            ["sky130-hd", "sky130-sram", "sky130-io", "ihp-io"]
        );
        assert_eq!(
            names(true),
            [
                "sky130-hd",
                "sky130-sram",
                "sky130-io",
                "ihp-io",
                "ispd2005",
                "ispd2005-scripts",
                "ispd2008",
                "ispd2008-eval",
                "limbo-src",
                "limbo-bookshelf-dump"
            ]
        );
    }

    #[test]
    fn synth_roots_the_workers_and_the_corpus_and_nothing_else_changes() {
        let names: Vec<&str> = gcroot_packages(false, true, false)
            .iter()
            .map(|p| p.1)
            .collect();
        assert_eq!(
            names,
            [
                "sky130-hd",
                "sky130-sram",
                "sky130-io",
                "ihp-io",
                "sc-workers",
                "equiv-tools",
                "ibex-src",
                "epfl",
                "sv-tests",
                "common-cells-src",
                "rtl-bench"
            ]
        );
    }

    #[test]
    fn ref_roots_the_reference_tools_and_nothing_else_changes() {
        let names: Vec<&str> = gcroot_packages(false, false, true)
            .iter()
            .map(|p| p.1)
            .collect();
        assert_eq!(
            names,
            [
                "sky130-hd",
                "sky130-sram",
                "sky130-io",
                "ihp-io",
                "opensta",
                "openroad",
                "yosys",
                "ric3",
                "sky130-models",
                "ibex-src",
                "common-cells-src",
                "rtl-bench",
                "equiv-tools",
                "mockturtle-driver",
                "epfl"
            ]
        );
    }

    #[test]
    fn synth_and_ref_root_equiv_tools() {
        for (synth, reference) in [(true, false), (false, true)] {
            let packages = gcroot_packages(false, synth, reference);
            assert!(
                packages.contains(&(".#equiv-tools", "equiv-tools")),
                "synth {synth}, ref {reference}: {packages:?}"
            );
        }
        let ci: Vec<&str> = gcroot_packages(false, false, false)
            .iter()
            .map(|p| p.1)
            .collect();
        assert!(!ci.contains(&"equiv-tools"));
    }

    #[test]
    fn the_ref_shell_profile_is_in_the_gcroots() {
        assert_eq!(
            ref_shell_profile(&gcroots_dir(Path::new("/home/u"))),
            Path::new("/home/u/.cache/siliconcraft/gcroots/ref-shell")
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
