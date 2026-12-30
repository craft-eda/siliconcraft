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
    /// The time unit of the reports of the tool, in ns (the unit of the Liberty files).
    pub(crate) time_unit_ns: f64,
}

/// The Tcl that records the I/O delays while the SDC is read: `set_input_delay` and
/// `set_output_delay` are wrapped and store their arguments instead of acting, so that
/// [`IO_LATENCY_TCL`] can issue them again with the latency of the clock folded in. Every other
/// command of the file, the clocks, clock groups, uncertainty and false paths, is read as it is.
pub(crate) const IO_RECORD_TCL: &str = r#"set sc_io_calls {}
proc sc_io_record {cmd list} {
  global sc_io_calls
  lappend sc_io_calls [list $cmd $list]
}
foreach cmd {set_input_delay set_output_delay} {
  rename $cmd sc_orig_$cmd
  proc $cmd {args} "sc_io_record sc_orig_$cmd \$args"
}
"#;

/// The Tcl that puts the original commands back after the file is read.
const IO_RESTORE_TCL: &str = r"foreach cmd {set_input_delay set_output_delay} {
  rename $cmd {}
  rename sc_orig_$cmd $cmd
}
";

/// Reads `sdc` with the I/O delays recorded ([`IO_RECORD_TCL`]); [`IO_LATENCY_TCL`] issues them.
pub(crate) fn io_read_sdc(sdc: &Path) -> String {
    format!(
        "{IO_RECORD_TCL}read_sdc {}\n{IO_RESTORE_TCL}",
        sdc.display()
    )
}

/// The reading part of a reference script; with `io` the I/O delays are recorded
/// ([`io_read_sdc`]).
pub(crate) fn or_read_io(files: &OrFiles, def: &Path, sdc: &Path, io: bool) -> String {
    let mut t = String::new();
    for l in &files.lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    if io {
        t.push_str(&io_read_sdc(sdc));
    } else {
        let _ = writeln!(t, "read_sdc {}", sdc.display());
    }
    let _ = writeln!(t, "source {}", files.set_rc.display());
    t
}
