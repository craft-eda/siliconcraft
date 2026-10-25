//! Running external programs.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// Runs `program args…`, streaming its output, and fails on a non-zero exit.
pub fn run(program: &str, args: &[&str]) -> Result<()> {
    run_redacted(program, args, None)
}

/// Like [`run`], but prints `***` instead of `secret` in the echo and errors.
pub fn run_redacted(program: &str, args: &[&str], secret: Option<&str>) -> Result<()> {
    run_with(program, args, secret, &[])
}

/// Like [`run_redacted`], with extra environment variables for the child
/// (e.g. the host `PATH` outside `nix develop`).
pub fn run_with(
    program: &str,
    args: &[&str],
    secret: Option<&str>,
    env: &[(&str, &str)],
) -> Result<()> {
    let shown = args
        .iter()
        .map(|a| if Some(*a) == secret { "***" } else { a })
        .collect::<Vec<_>>()
        .join(" ");
    eprintln!("$ {program} {shown}");
    let status = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .status()
        .with_context(|| format!("cannot start `{program}`"))?;
    if !status.success() {
        bail!("`{program} {shown}` failed with {status}");
    }
    Ok(())
}

/// Runs `program args…` and returns its standard output.
pub fn output(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("cannot start `{program}`"))?;
    if !out.status.success() {
        bail!("`{program} {}` failed with {}", args.join(" "), out.status);
    }
    String::from_utf8(out.stdout).context("output is not UTF-8")
}

/// Runs `program args…` and returns its standard output whatever the exit code.
pub fn output_any(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("cannot start `{program}`"))?;
    String::from_utf8(out.stdout).context("output is not UTF-8")
}

/// Whether `program` can be started.
pub fn exists(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}
