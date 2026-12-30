//! The release `siliconcraft` binary and the sky130 library of the benches: building them, running
//! the binary, and the commit text of a nix file or of this tree.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pulp::kit_table::CONFIG;

/// The cargo arguments of the release `siliconcraft`.
pub const SC_RELEASE_BUILD: &[&str] = &["build", "--release", "-p", "sc-cli", "--locked"];

/// The release `siliconcraft` binary, built now, in a target folder that this source tree owns
/// ([`xtask::claim::claim_target`]).
///
/// # Errors
/// When the target folder builds another source tree, the build fails or the binary is missing.
pub fn sc_binary(root: &Path) -> Result<PathBuf> {
    let target = xtask::claim::target_dir(root);
    xtask::claim::claim_target(root, &target)?;
    crate::cmd::run("cargo", SC_RELEASE_BUILD)?;
    let bin = target.join("release").join("siliconcraft");
    if !bin.is_file() {
        bail!("{} was not built", bin.display());
    }
    Ok(bin)
}

/// Runs `siliconcraft` with `args` and returns its output, or an error with it when `siliconcraft` fails.
pub(crate) fn sc(bin: &Path, args: &[String]) -> Result<String> {
    let out = Command::new(bin)
        .args(args)
        .args(["--color", "never"])
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    if !out.status.success() {
        bail!(
            "sc {} failed ({}):\n{}{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// The compiled sky130 library under `out/designs`, always rebuilt with `bin`, so it never
/// outlives a change of its inputs or of the build id of `siliconcraft`.
pub fn build_sclib(root: &Path, hd: &Path, bin: &Path) -> Result<PathBuf> {
    build_sclib_of(
        root,
        hd,
        bin,
        "sky130_fd_sc_hd__tt_025C_1v80.lib",
        "sky130_fd_sc_hd.sclib",
    )
}

/// [`build_sclib`] for the Liberty file `liberty` of the kit folder `hd`, written to `out_name`
/// in `out/designs/`. The corner libraries of a multi-corner run are built this way.
///
/// # Errors
/// `siliconcraft lib build` fails or `SC_ORFS` is not set.
pub fn build_sclib_of(
    root: &Path,
    hd: &Path,
    bin: &Path,
    liberty: &str,
    out_name: &str,
) -> Result<PathBuf> {
    let out = root.join("out/designs").join(out_name);
    std::fs::create_dir_all(root.join("out/designs"))?;
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    let (tech, cells) = sky130_lefs()?;
    let config = std::fs::read_to_string(root.join(CONFIG))
        .with_context(|| format!("cannot read {CONFIG}"))?;
    let mut args: Vec<String> = vec!["lib".into(), "build".into()];
    args.extend([
        "--liberty".into(),
        hd.join(liberty).display().to_string(),
        "--tech-lef".into(),
        tech.display().to_string(),
        "--cell-lefs".into(),
        cells.display().to_string(),
    ]);
    args.extend(via_rc_args(&config)?);
    args.extend(["--out".into(), out.display().to_string()]);
    sc(bin, &args)?;
    Ok(out)
}

/// The `--via-rc` argument of the sky130 library from the `via_rc` rows of its entry in the
/// reference config (none: no argument).
///
/// # Errors
/// The config does not parse or has no library `sky130_hd`.
pub fn via_rc_args(config_text: &str) -> Result<Vec<String>> {
    crate::pulp::kit::rc_args(config_text, crate::pulp::kit::Kit::SKY130)
}

/// The technology LEF and the merged cell LEF of the sky130hd platform of the pinned ORFS
/// (`SC_ORFS`), the same files the reference flow reads, from which every sky130 kit library
/// of the harness is built. The Liberty file stays the one of the PDK (`SC_SKY130_HD`).
///
/// # Errors
/// `SC_ORFS` is not set or a file is missing.
pub fn sky130_lefs() -> Result<(PathBuf, PathBuf)> {
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#synth`)")?;
    // Stays code: `build_sclib` is the sky130 library of the pinned designs.
    let (platform, [tech, cells]) = crate::pulp::kit::Kit::SKY130.platform_files()?;
    let dir = orfs.join("flow/platforms").join(platform);
    let (tech, cells) = (dir.join(tech), dir.join(cells));
    for f in [&tech, &cells] {
        if !f.is_file() {
            bail!("{} does not exist (SC_ORFS)", f.display());
        }
    }
    Ok((tech, cells))
}

/// The commit text of the first `rev = "..."` of a nix file.
pub fn nix_rev(nix: &str) -> Option<&str> {
    let rest = nix.split("rev = \"").nth(1)?;
    rest.split('"').next()
}

/// The commit of the repository at `root`, `+dirty` when the tree has changes.
pub fn repo_commit(root: &Path) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let head = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    match git(&["status", "--porcelain"]) {
        Some(s) if !s.is_empty() => format!("{head}+dirty"),
        _ => head,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The via rows of the repository are the `set_layer_rc -via` lines of the platform
    /// `setRC.tcl` they copy (a mutation of a digit in `synth.toml` fails).
    #[test]
    fn the_sky130_via_resistance_is_the_platform_one() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let args = super::via_rc_args(&text).unwrap();
        assert_eq!(args.len(), 2, "{args:?}");
        assert_eq!(args[0], "--via-rc");
        let rows: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        let set_rc = "set_layer_rc -via mcon -resistance 9.249146E-3\n\
            set_layer_rc -via via -resistance 4.5E-3\n\
            set_layer_rc -via via2 -resistance 3.368786E-3\n\
            set_layer_rc -via via3 -resistance 0.376635E-3\n\
            set_layer_rc -via via4 -resistance 0.00580E-3\n";
        let want: Vec<(String, f64)> = set_rc
            .lines()
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                (w[2].to_owned(), w[4].parse().unwrap())
            })
            .collect();
        let got: Vec<(String, f64)> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["layer"].as_str().unwrap().to_owned(),
                    r["resistance_kohm"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn nix_revisions_are_read() {
        assert_eq!(nix_rev("a { rev = \"abc\"; }"), Some("abc"));
        assert_eq!(nix_rev("none"), None);
    }
}
