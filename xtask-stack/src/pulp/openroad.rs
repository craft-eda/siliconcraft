//! The `OpenROAD` process helpers of the benches: run a tool under the process meter, run a
//! script with `openroad`, and the file set and reading part of a script for it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The wall time in seconds that a tool run may take unless the command line says otherwise.
pub(crate) const TOOL_TIMEOUT_S: u64 = 7200;

pub(crate) fn run_tool(
    work: &Path,
    name: &str,
    argv: &[String],
) -> Result<(crate::pulp::proctree::Measured, String)> {
    run_tool_within(work, name, argv, TOOL_TIMEOUT_S)
}

/// `run_tool` with a wall limit of `timeout_s` seconds.
pub(crate) fn run_tool_within(
    work: &Path,
    name: &str,
    argv: &[String],
    timeout_s: u64,
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let exe = std::env::current_exe().context("the xtask binary")?;
    let (m, log) = crate::pulp::proc::measure(&exe, work, work, name, timeout_s, 64, argv)?;
    if m.exit_code != Some(0) {
        bail!(
            "{name} failed ({m:?}):\n{}",
            crate::pulp::proc::tail(&log, 40)
        );
    }
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((m, text))
}

pub(crate) fn openroad(
    bin: &Path,
    work: &Path,
    name: &str,
    tcl: &str,
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let file = work.join(format!("{name}.tcl"));
    std::fs::write(&file, tcl)?;
    run_tool(
        work,
        name,
        &[
            bin.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            file.display().to_string(),
        ],
    )
}

/// The reference tool's files.
pub(crate) struct OrFiles {
    pub(crate) lefs: Vec<PathBuf>,
    pub(crate) libertys: Vec<PathBuf>,
    pub(crate) set_rc: PathBuf,
}

/// The reading part of a reference script.
pub(crate) fn or_read(files: &OrFiles, def: &Path, sdc: &Path) -> String {
    let mut t = String::new();
    for l in &files.lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    let _ = writeln!(t, "read_sdc {}", sdc.display());
    let _ = writeln!(t, "source {}", files.set_rc.display());
    t
}
