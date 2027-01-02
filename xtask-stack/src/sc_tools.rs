//! The release `siliconcraft` binary and the sky130 library of the benches: building them, running
//! the binary, and the commit text of a nix file or of this tree.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::corpus::{Job, step_text};
use crate::pulp::kit::Kit;
use crate::pulp::kit_table::{CONFIG, Config};

/// The cargo arguments of the release `siliconcraft`.
pub const SC_RELEASE_BUILD: &[&str] = &["build", "--release", "-p", "siliconcraft", "--locked"];

/// The release `siliconcraft` binary, built now, in a target folder that this source tree owns
/// ([`xtask::claim::claim_target`]).
///
/// # Errors
/// When the target folder builds another source tree, the build fails or the binary is missing.
pub fn sc_binary(root: &Path) -> Result<PathBuf> {
    let target = xtask::claim::target_dir(root);
    xtask::claim::claim_target(root, &target)?;
    // The executable is the one cargo says it built, not a fixed path: a binary that was renamed
    // or built into another place cannot leave an old file in use.
    let out = Command::new("cargo")
        .args(SC_RELEASE_BUILD)
        .arg("--message-format=json-render-diagnostics")
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("cannot run cargo")?;
    if !out.status.success() {
        bail!("`cargo build` of siliconcraft failed ({})", out.status);
    }
    let bin = executable_of(&String::from_utf8_lossy(&out.stdout), "siliconcraft")
        .context("cargo built no `siliconcraft` executable")?;
    if !bin.is_file() {
        bail!("{} was not built", bin.display());
    }
    Ok(bin)
}

/// The executable of the last `compiler-artifact` message of the binary target `name` in the
/// JSON output of `cargo build --message-format json`.
#[must_use]
pub fn executable_of(json_lines: &str, name: &str) -> Option<PathBuf> {
    json_lines
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact" && v["target"]["name"] == name)
        .filter(|v| {
            v["target"]["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|x| x == "bin"))
        })
        .filter_map(|v| v["executable"].as_str().map(PathBuf::from))
        .next_back()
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

/// [`build_sclib`] with the wire data of the handle `kit`, which is sky130 with or without its model.
///
/// # Errors
/// As [`build_sclib_of`].
pub(crate) fn build_kit_sclib(root: &Path, hd: &Path, bin: &Path, kit: Kit) -> Result<PathBuf> {
    let name = format!("{}.sclib", kit.library_name("sky130_fd_sc_hd"));
    build_with(
        root,
        hd,
        bin,
        ("sky130_fd_sc_hd__tt_025C_1v80.lib", &name),
        kit,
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
    build_with(root, hd, bin, (liberty, out_name), Kit::SKY130)
}

fn build_with(
    root: &Path,
    hd: &Path,
    bin: &Path,
    (liberty, out_name): (&str, &str),
    kit: Kit,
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
    args.extend(crate::pulp::kit::rc_args(&config, kit)?);
    args.extend(["--out".into(), out.display().to_string()]);
    sc(bin, &args)?;
    Ok(out)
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
    // Stays code: `build_sclib` is the sky130 library of the benches.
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

/// The whole flow text: the front steps of `job` (the library at `sclib`) and then `steps`.
#[cfg(test)]
pub(crate) fn flow_text(job: &Job, sclibs: &[PathBuf], steps: &str) -> Result<String> {
    flow_text_with(job, sclibs, steps, None)
}

/// The flow text with the `black_boxes` param of `elaborate`, when given.
pub(crate) fn flow_text_with(
    job: &Job,
    sclibs: &[PathBuf],
    steps: &str,
    black_boxes: Option<&serde_json::Value>,
) -> Result<String> {
    let paths = |v: &[PathBuf]| -> Vec<String> {
        v.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    };
    let load = serde_json::json!({"corner": "tt", "sclib": paths(sclibs)});
    let read = job.read_params();
    let mut elaborate = serde_json::json!({"top": job.top, "parameters": job.parameters});
    if let Some(b) = black_boxes {
        elaborate["black_boxes"] = b.clone();
    }
    let mut text = String::new();
    text += &step_text("load", "lib.load", &load)?;
    text.push('\n');
    text += &step_text("read", "read", &read)?;
    text.push('\n');
    text += &step_text("elaborate", "elaborate", &elaborate)?;
    text.push('\n');
    text += steps;
    Ok(text)
}

/// The `--set` value of `synth.dont_use`.
pub(crate) fn dont_use_set(list: &[String]) -> Result<String> {
    Ok(format!("synth.dont_use={}", serde_json::to_string(list)?))
}

/// One `siliconcraft run` in `work` with `extra` arguments; the output and the exit status.
pub(crate) fn sc_leg(
    sc: &Path,
    dont_use: &[String],
    sets: &[String],
    work: &Path,
    extra: &[&str],
) -> Result<(String, bool)> {
    let out = std::process::Command::new(sc)
        .args(["run", "flow.toml", "--color", "never"])
        .args(extra)
        .args(["--set", &dont_use_set(dont_use)?])
        .args(["--set", "run.self_check=true"])
        .args(sets)
        .current_dir(work)
        .output()
        .with_context(|| format!("cannot run {}", sc.display()))?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((log, out.status.success()))
}

/// Our flow for the fuzzer: the release `siliconcraft`, the library it loads and the `dont_use` list.
pub(crate) struct Ours {
    pub sc: PathBuf,
    pub sclib: PathBuf,
    pub dont_use: Vec<String>,
}

impl Ours {
    /// The tools of the flow: the release `siliconcraft` and a library built now, with the `dont_use` list of
    /// the library entry of `bench/reference/synth.toml`.
    pub(crate) fn new(root: &Path, cfg: &Config, library: &str) -> Result<Ours> {
        let hd = std::env::var_os("SC_SKY130_HD")
            .map(PathBuf::from)
            .context("SC_SKY130_HD is not set (run inside `nix develop .#synth`)")?;
        let sc = sc_binary(root)?;
        let sclib = crate::sc_tools::build_sclib(root, &hd, &sc)?;
        let lib = cfg
            .library
            .get(library)
            .with_context(|| format!("{CONFIG}: no library `{library}`"))?;
        Ok(Ours {
            sc,
            sclib,
            dont_use: lib.dont_use.clone(),
        })
    }

    /// Synthesises `rtl.sv` of the folder `dir` (top `top`) into `dir/netlist.v`: elaboration,
    /// a constraint file with one clock that names no port, lowering, removal of unread registers, logic optimisation, mapping, ties and `synth.check`.
    pub(crate) fn synthesise(&self, dir: &Path, top: &str) -> Result<()> {
        let steps = [
            (
                "load",
                "lib.load",
                serde_json::json!({"corner": "tt", "sclib": [self.sclib.to_string_lossy()]}),
            ),
            (
                "read",
                "read",
                serde_json::json!({"sources": ["rtl.sv"], "compilation_unit": "single"}),
            ),
            ("elaborate", "elaborate", serde_json::json!({"top": [top]})),
            (
                "constraints",
                "io.read_sdc",
                serde_json::json!({"files": ["rtl.sdc"]}),
            ),
            (
                "synthesize",
                "synthesize",
                serde_json::json!({"buffering": "off"}),
            ),
            ("check", "synth.check", serde_json::json!({})),
            (
                "verilog",
                "io.write_verilog",
                serde_json::json!({"out": "netlist.v", "hierarchy": "stored"}),
            ),
        ];
        let mut text = String::new();
        for (path, command, params) in steps {
            text += &step_text(path, command, &params)?;
            text.push('\n');
        }
        std::fs::write(dir.join("flow.toml"), text)?;
        // The stage `datapath` requires constraints; a clock without a port names nothing of
        // the module, so the file fits every module.
        std::fs::write(dir.join("rtl.sdc"), "create_clock -name any -period 10\n")?;
        let (log, ok) = sc_leg(&self.sc, &self.dont_use, &[], dir, &["--run-dir", "run"])?;
        std::fs::write(dir.join("sc.log"), &log)?;
        if ok {
            Ok(())
        } else {
            bail!("our flow failed:\n{}", tail(&log))
        }
    }
}

/// The last lines of a log, for an error message.
pub(crate) fn tail(log: &str) -> String {
    let lines: Vec<&str> = log.lines().rev().take(12).collect();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::executable_of;

    #[test]
    fn the_executable_is_the_one_cargo_names_for_the_binary_target() {
        let json = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"siliconcraft","kind":["lib"]},"executable":null}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"other","kind":["bin"]},"executable":"/t/release/other"}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"siliconcraft","kind":["bin"]},"executable":"/t/release/renamed"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
            "\n",
        );
        assert_eq!(
            executable_of(json, "siliconcraft"),
            Some(std::path::PathBuf::from("/t/release/renamed"))
        );
        assert_eq!(executable_of("not json\n", "siliconcraft"), None);
    }

    #[test]
    fn dont_use_set_is_a_json_list_of_the_knob() {
        let list = ["a__x".to_owned(), "b\"q".to_owned()];
        assert_eq!(
            super::dont_use_set(&list).unwrap(),
            r#"synth.dont_use=["a__x","b\"q"]"#
        );
        assert_eq!(super::dont_use_set(&[]).unwrap(), "synth.dont_use=[]");
    }

    use super::*;

    /// The via rows of the repository are the `set_layer_rc -via` lines of the platform
    /// `setRC.tcl` they copy (a mutation of a digit in `synth.toml` fails).
    #[test]
    fn the_sky130_via_resistance_is_the_platform_one() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let args = crate::pulp::kit::rc_args(&text, super::Kit::SKY130).unwrap();
        // The via rows, then the extraction tables of the kit (`--rcx-rules PATH`).
        assert_eq!(args.len(), 4, "{args:?}");
        assert_eq!(args[0], "--via-rc");
        assert_eq!(args[2], "--rcx-rules");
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
