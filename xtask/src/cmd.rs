//! Running external programs.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// The build id variables for `cargo` children: `SC_GIT_COMMIT` (`git rev-parse HEAD`) and
/// `SC_GIT_DIRTY` (`1` when `git status --porcelain` lists anything, else `0`).
///
/// Only `sc_cli::build_id()` reads them. They are not set for xtask itself, so a new commit
/// does not rebuild xtask.
pub fn build_env() -> Result<Vec<(String, String)>> {
    let commit = output("git", &["rev-parse", "HEAD"])?.trim().to_owned();
    let dirty = !output("git", &["status", "--porcelain"])?.trim().is_empty();
    Ok(vec![
        ("SC_GIT_COMMIT".to_owned(), commit),
        ("SC_GIT_DIRTY".to_owned(), u8::from(dirty).to_string()),
    ])
}

/// A command for `program args…`, with the build id variables when it is `cargo`.
fn command(program: &str, args: &[&str]) -> Result<Command> {
    let mut c = Command::new(program);
    c.args(args);
    if program == "cargo" {
        c.envs(build_env()?);
    }
    Ok(c)
}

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
    let status = command(program, args)?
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
    let out = command(program, args)?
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
    let out = command(program, args)?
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

#[cfg(test)]
mod tests {
    use super::build_env;

    #[test]
    fn build_env_has_commit() {
        let env = build_env().unwrap();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let commit = get("SC_GIT_COMMIT").unwrap();
        assert_eq!(commit.len(), 40);
        assert!(commit.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(matches!(get("SC_GIT_DIRTY"), Some("0" | "1")));
    }
}
