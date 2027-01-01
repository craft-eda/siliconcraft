//! Process-runner helpers of the reference and corpus commands: the measured child run, the log
//! tail, the memory-cap check, tool versions and the half-perimeter wirelength metric line.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The wall time limit of each stage when `--timeout` is omitted.
pub(crate) const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap of each stage when `--mem-cap-gib` is omitted.
pub(crate) const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// Refuses a memory cap above `available_kib`, the `MemAvailable` of the host when the run
/// starts. The cap is enforced by sampling the resident sets of the run, so a cap above the
/// memory that is free leaves the kernel to kill the run (or another process) before the cap
/// does.
pub(crate) fn check_mem_cap(cap_gib: u64, available_kib: u64) -> Result<()> {
    let free_gib = available_kib / (1024 * 1024);
    if cap_gib > free_gib {
        bail!(
            "--mem-cap-gib {cap_gib} is above the {free_gib} GiB of memory available on \
             the host (MemAvailable of /proc/meminfo); lower it or free memory"
        );
    }
    Ok(())
}

/// `MemAvailable` of `/proc/meminfo`, in KiB.
pub(crate) fn mem_available_kib() -> Result<u64> {
    let t = std::fs::read_to_string("/proc/meminfo").context("cannot read /proc/meminfo")?;
    t.lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .context("/proc/meminfo has no MemAvailable")
}

/// The Tcl procedure that prints the cell count and the half-perimeter wirelength of the
/// signal and clock nets in database units (`METRIC <step> cells <n> hpwl_dbu <v>`): the
/// bounding box of the pin positions of every net with two pins or more, like `sc-place`'s
/// `hpwl`. An instance pin sits at the centre of the bounding box of its shapes in the instance
/// (`getBBox`, the oriented master pin box), an I/O pin at the centre of its box, the same
/// positions as `sc-place` takes, so the two totals are equal.
pub(crate) const HPWL_PROC: &str = r#"proc sc_report {step} {
  set block [ord::get_db_block]
  set total 0
  foreach net [$block getNets] {
    if {[$net getSigType] ni {SIGNAL CLOCK}} { continue }
    set xs {}
    set ys {}
    foreach it [$net getITerms] {
      set bb [$it getBBox]
      lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
      lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
    }
    foreach bt [$net getBTerms] {
      set bb [$bt getBBox]
      lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
      lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
    }
    if {[llength $xs] < 2} { continue }
    set total [expr {$total + ([tcl::mathfunc::max {*}$xs] - [tcl::mathfunc::min {*}$xs]) + ([tcl::mathfunc::max {*}$ys] - [tcl::mathfunc::min {*}$ys])}]
  }
  puts "METRIC $step cells [llength [$block getInsts]] hpwl_dbu $total"
}
"#;

/// The terminal type of a program that runs Yosys. Yosys drives `yosys-abc` through a pipe and
/// waits for its answer. With `TERM` set to `dumb` (the shell of a batch job), to nothing or to an
/// unknown name, and with no `TERM`, both wait for ever (Yosys 0.70); with `xterm`, `vt100`,
/// `linux` and `tmux-256color` they do not. So the terminal of the caller is not passed on.
const TERM: &str = "xterm";

/// Sets the environment of a program that runs Yosys or the ORFS Makefile: [`TERM`], and no
/// `make` variable of the caller, so a `make` that runs this command passes nothing on.
pub(crate) fn tool_env(cmd: &mut Command) -> &mut Command {
    cmd.env("TERM", TERM)
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .env_remove("MAKELEVEL")
}

/// Runs `argv` under the hidden `bench corpus measure` in `work`, with its log as `<name>.log`
/// and its measurement as `<name>.measure.json` in `logs`. Reused instead of calling
/// `proctree::measure_tree` in this process: its reported CPU time and peak memory are those of
/// every child the calling process ever waited for, so the measured run needs a fresh process.
/// The environment is that of [`tool_env`].
pub(crate) fn measure(
    exe: &Path,
    work: &Path,
    logs: &Path,
    name: &str,
    timeout_s: u64,
    mem_cap_gib: u64,
    argv: &[String],
) -> Result<(crate::pulp::proctree::Measured, PathBuf)> {
    let log = logs.join(format!("{name}.log"));
    let out = logs.join(format!("{name}.measure.json"));
    let cap_kib = mem_cap_gib * 1024 * 1024;
    let mut cmd = Command::new(exe);
    cmd.args(["bench", "corpus", "measure", "--timeout"])
        .arg(timeout_s.to_string())
        .arg("--cap-kib")
        .arg(cap_kib.to_string())
        .arg("--log")
        .arg(&log)
        .arg("--out")
        .arg(&out)
        .arg("--")
        .args(argv)
        .current_dir(work);
    let st = tool_env(&mut cmd)
        .status()
        .context("cannot start `bench corpus measure`")?;
    let m: crate::pulp::proctree::Measured = std::fs::read_to_string(&out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| crate::pulp::proctree::no_measurement(&out, st))?;
    Ok((m, log))
}

/// The last `n` lines of the file at `path`.
pub(crate) fn tail(path: &Path, n: usize) -> String {
    let t = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = t.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The `METRIC <tag> cells <n> hpwl_dbu <v>` line of [`HPWL_PROC`] in a log, as `(cells, hpwl)`.
pub(crate) fn parse_metric(log: &str, tag: &str) -> Option<(u64, f64)> {
    log.lines().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["METRIC", t, "cells", n, "hpwl_dbu", v] if *t == tag => {
                Some((n.parse().ok()?, v.parse().ok()?))
            }
            _ => None,
        }
    })
}

/// Runs `yosys -q -p <script>` and returns the standard output.
pub(crate) fn yosys(bin: &Path, args: &[&str]) -> Result<String> {
    let out = tool_env(Command::new(bin).args(args))
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        bail!(
            "yosys exited with {}:\n{text}{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that runs Yosys gets a terminal type with which `yosys-abc` answers, and not
    /// the one of the caller, and no `make` variable.
    #[test]
    fn a_tool_does_not_get_the_terminal_or_the_make_variables_of_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("env");
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "env > \"$0\""]).arg(&env);
        cmd.env("TERM", "dumb").env("MAKEFLAGS", "-j9");
        assert!(tool_env(&mut cmd).status().unwrap().success());
        let text = std::fs::read_to_string(&env).unwrap();
        let has = |p: &str| text.lines().any(|l| l.starts_with(p));
        assert!(text.lines().any(|l| l == "TERM=xterm"), "{text}");
        assert!(!has("MAKEFLAGS=") && !has("MAKELEVEL="), "{text}");
    }

    #[test]
    fn a_memory_cap_above_the_available_memory_is_refused() {
        let gib = 1024 * 1024;
        check_mem_cap(52, 52 * gib + 1).unwrap();
        let e = check_mem_cap(53, 52 * gib + 1).unwrap_err().to_string();
        assert!(
            e.contains("--mem-cap-gib 53 is above the 52 GiB of memory available"),
            "{e}"
        );
    }

    /// The procedure puts an instance pin at the centre of the bounding box of its shapes in the
    /// instance, as `sc-place` does (`PlaceModel::pin_off2`), and an I/O pin at the centre of
    /// its box; the mean of the shape centres (`getAvgXY`) differs from it on cells with
    /// several pin shapes. A mutation back to `getAvgXY` fails.
    #[test]
    fn the_wirelength_procedure_takes_the_centre_of_the_pin_box() {
        assert!(
            HPWL_PROC.contains(
                "foreach it [$net getITerms] {\n      set bb [$it getBBox]\n      \
                 lappend xs [expr {([$bb xMin] + [$bb xMax]) / 2.0}]\n      \
                 lappend ys [expr {([$bb yMin] + [$bb yMax]) / 2.0}]\n    }"
            ),
            "{HPWL_PROC}"
        );
        assert!(!HPWL_PROC.contains("getAvgXY"), "{HPWL_PROC}");
        assert!(
            HPWL_PROC.contains("foreach bt [$net getBTerms]"),
            "{HPWL_PROC}"
        );
    }

    #[test]
    fn metrics_are_read_by_tag() {
        let log = "x\nMETRIC repair cells 10 hpwl_dbu 1234.0\nMETRIC no_repair cells 9 hpwl_dbu 1200\nMETRIC bad cells x hpwl_dbu 1\n";
        assert_eq!(parse_metric(log, "repair"), Some((10, 1234.0)));
        assert_eq!(parse_metric(log, "no_repair"), Some((9, 1200.0)));
        assert_eq!(parse_metric(log, "bad"), None);
        assert_eq!(parse_metric(log, "sc"), None);
    }
}
