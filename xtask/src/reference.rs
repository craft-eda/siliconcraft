//! `cargo xtask bench ref-tools`: smoke test of the external timing references.
//!
//! `OpenSTA` (GPL-3.0) and `OpenROAD` come from `nix develop .#ref` (`SC_OPENSTA`,
//! `SC_OPENROAD`). They are only ever run as separate processes, never linked. Each tool
//! reads the sky130 Liberty file and a netlist of one buffer, times the one path from the
//! input to the output against a virtual clock and must report a met setup slack.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// One buffer between a port and a port: the smallest netlist with a path.
const NETLIST: &str = "module top (a, y);\n  input a;\n  output y;\n  \
                       sky130_fd_sc_hd__buf_1 u0 (.A(a), .X(y));\nendmodule\n";

/// The Tcl script that both tools run. `{prelude}`, `{lib}` and `{netlist}` are replaced.
const SCRIPT: &str = "{prelude}read_liberty {lib}\n\
                      read_verilog {netlist}\n\
                      link_design top\n\
                      create_clock -name vclk -period 10\n\
                      set_input_delay 0 -clock vclk [get_ports a]\n\
                      set_output_delay 0 -clock vclk [get_ports y]\n\
                      report_checks -path_delay max -digits 3\n";

/// The tools: `(name, environment variable, binary under it, needs LEF)`. `OpenROAD` links a
/// design only after it has read the technology and the cells.
const TOOLS: [(&str, &str, &str, bool); 2] = [
    ("OpenSTA", "SC_OPENSTA", "bin/sta", false),
    ("OpenROAD", "SC_OPENROAD", "bin/openroad", true),
];

/// The slack of this smoke test as both tools print it with 3 digits. One buffer on a 10 ns
/// clock with zero input and output delay: 10 minus the buffer delay in the sky130 typical
/// library. It changes only with the pinned library or the pinned tools.
const EXPECTED_SLACK: &str = "9.948";

/// The printed slack in the first `slack (MET)` or `slack (VIOLATED)` line of a report.
/// The text is returned as printed, so the tools compare without rounding.
pub fn parse_slack(report: &str) -> Option<&str> {
    report.lines().find_map(|l| {
        let rest = l
            .trim()
            .strip_suffix("slack (MET)")
            .or_else(|| l.trim().strip_suffix("slack (VIOLATED)"))?
            .trim();
        rest.parse::<f64>().ok()?;
        Some(rest)
    })
}

/// The slack must be the expected one, so also positive (met).
fn check_slack(name: &str, slack: &str) -> Result<()> {
    if slack.parse::<f64>().is_ok_and(|s| s > 0.0) && slack == EXPECTED_SLACK {
        Ok(())
    } else {
        bail!("{name}: slack {slack} ns, expected {EXPECTED_SLACK} ns (met)")
    }
}

/// The binary of `tool`, from its environment variable.
pub(crate) fn binary(name: &str, var: &str, rel: &str) -> Result<PathBuf> {
    let root = std::env::var_os(var)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#ref`)"))?;
    let bin = Path::new(&root).join(rel);
    if !bin.is_file() {
        bail!("{name}: {} does not exist", bin.display());
    }
    Ok(bin)
}

/// Runs `bin` on `script` and returns its standard output.
pub(crate) fn run_script(name: &str, bin: &Path, script: &Path) -> Result<String> {
    let out = Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        bail!(
            "{name} exited with {}:\n{text}{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(text)
}

/// Runs both tools on the one-buffer netlist and prints the version and the slack of each.
pub fn run() -> Result<()> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let lib = Path::new(&hd).join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    if !lib.is_file() {
        bail!("{} does not exist", lib.display());
    }
    let dir = tempfile::tempdir().context("cannot create a temporary folder")?;
    let netlist = dir.path().join("top.v");
    std::fs::write(&netlist, NETLIST)?;
    let script = dir.path().join("smoke.tcl");
    let tlef = Path::new(&hd).join("sky130_fd_sc_hd__nom.tlef");
    let cell = Path::new(&hd).join("cells/sky130_fd_sc_hd__buf_1.lef");
    for f in [&tlef, &cell] {
        if !f.is_file() {
            bail!("{} does not exist", f.display());
        }
    }
    let mut slacks = Vec::new();
    for (name, var, rel, needs_lef) in TOOLS {
        let prelude = if needs_lef {
            format!("read_lef {}\nread_lef {}\n", tlef.display(), cell.display())
        } else {
            String::new()
        };
        let text = SCRIPT
            .replace("{prelude}", &prelude)
            .replace("{lib}", &lib.display().to_string())
            .replace("{netlist}", &netlist.display().to_string());
        std::fs::write(&script, text)?;
        let bin = binary(name, var, rel)?;
        let version = Command::new(&bin)
            .arg("-version")
            .output()
            .with_context(|| format!("cannot run {}", bin.display()))?;
        let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
        let report = run_script(name, &bin, &script)?;
        let slack = parse_slack(&report)
            .with_context(|| format!("{name}: no slack in the report:\n{report}"))?
            .to_owned();
        println!("{name} {version}: path a -> y, setup slack {slack} ns");
        check_slack(name, &slack)?;
        slacks.push((name, slack));
    }
    if let [(an, a), (bn, b)] = &slacks[..]
        && a != b
    {
        bail!("{an} ({a}) and {bn} ({b}) print different slacks for one buffer");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_is_read_from_a_report() {
        let met = "  10.00   data required time\n  -0.12   data arrival time\n  ---\n   9.876   slack (MET)\n";
        assert_eq!(parse_slack(met), Some("9.876"));
        let bad = "  -1.250   slack (VIOLATED)\n";
        assert_eq!(parse_slack(bad), Some("-1.250"));
    }

    #[test]
    fn no_slack_gives_none() {
        assert_eq!(parse_slack("no path\n"), None);
        assert_eq!(parse_slack("   slack (MET)\n"), None);
    }

    #[test]
    fn only_the_expected_met_slack_passes() {
        assert!(check_slack("T", "9.948").is_ok());
        let e = check_slack("T", "-9.948").unwrap_err().to_string();
        assert!(e.contains("slack -9.948 ns, expected 9.948"), "{e}");
        assert!(check_slack("T", "9.947").is_err());
    }

    #[test]
    fn missing_variable_is_named() {
        let e = binary("OpenSTA", "SC_NO_SUCH_TOOL_VARIABLE", "bin/sta")
            .unwrap_err()
            .to_string();
        assert!(e.contains("SC_NO_SUCH_TOOL_VARIABLE is not set"), "{e}");
    }
}
