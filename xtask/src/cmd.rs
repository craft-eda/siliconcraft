//! Running external programs.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

/// `1` when `git status --porcelain` output lists anything, else `0`.
fn dirty_flag(porcelain: &str) -> &'static str {
    if porcelain.trim().is_empty() {
        "0"
    } else {
        "1"
    }
}

/// Runs `git args…` in `dir` and returns its trimmed standard output, or `None` on any failure.
fn git_in(dir: Option<&Path>, args: &[&str]) -> Option<String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    let out = c.args(args).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}

/// The build id variables for the repository at `dir` (the current directory for `None`).
/// If git fails, it prints one note and returns no variables, so the build id is unknown.
fn compute_build_env(dir: Option<&Path>) -> Vec<(String, String)> {
    let commit = git_in(dir, &["rev-parse", "HEAD"]);
    let status = git_in(dir, &["--no-optional-locks", "status", "--porcelain"]);
    if let (Some(commit), Some(status)) = (commit, status) {
        vec![
            ("SC_GIT_COMMIT".to_owned(), commit),
            ("SC_GIT_DIRTY".to_owned(), dirty_flag(&status).to_owned()),
        ]
    } else {
        eprintln!("note: git failed, so cargo builds get no SC_GIT_COMMIT (build id unknown)");
        Vec::new()
    }
}

/// The build id variables for `cargo` children: `SC_GIT_COMMIT` (`git rev-parse HEAD`) and
/// `SC_GIT_DIRTY` (`1` when `git status --porcelain` lists anything, else `0`).
///
/// They are computed once per xtask run. If git fails, there are none. Only
/// the `sc` binary (`crates/sc-cli/src/main.rs`) reads them. They are not set for xtask itself, so a new commit
/// does not rebuild xtask.
pub fn build_env() -> &'static [(String, String)] {
    static ENV: OnceLock<Vec<(String, String)>> = OnceLock::new();
    ENV.get_or_init(|| compute_build_env(None))
}

/// A command for `program args…`, with the build id variables when it is `cargo`.
fn command(program: &str, args: &[&str]) -> Command {
    let mut c = Command::new(program);
    c.args(args);
    if program == "cargo" {
        c.envs(build_env().iter().map(|(k, v)| (k, v)));
    }
    c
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
    let status = command(program, args)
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
    let out = command(program, args)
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
    let out = command(program, args)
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
    use super::*;

    fn get<'a>(env: &'a [(String, String)], k: &str) -> Option<&'a str> {
        env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn build_env_has_commit() {
        let env = build_env();
        let commit = get(env, "SC_GIT_COMMIT").unwrap();
        assert_eq!(commit.len(), 40);
        assert!(commit.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(matches!(get(env, "SC_GIT_DIRTY"), Some("0" | "1")));
    }

    #[test]
    fn dirty_flag_reads_porcelain() {
        assert_eq!(dirty_flag(""), "0");
        assert_eq!(dirty_flag("\n"), "0");
        assert_eq!(dirty_flag("?? new.rs\n"), "1");
        assert_eq!(dirty_flag(" M src/main.rs\n"), "1");
    }

    #[test]
    fn no_repository_gives_no_variables() {
        let dir = std::env::temp_dir().join(format!("sc-xtask-norepo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Stop git from finding a repository above the temporary directory.
        let ceiling = dir.parent().unwrap();
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .env("GIT_CEILING_DIRECTORIES", ceiling)
            .args(["rev-parse", "HEAD"])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        if out.success() {
            // The temporary directory sits in a repository: the check cannot run here.
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        assert_eq!(compute_build_env(Some(&dir)).len(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_cargo_gets_the_variables() {
        let names = |c: &Command| {
            c.get_envs()
                .map(|(k, _)| k.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let cargo = names(&command("cargo", &["build"]));
        assert!(cargo.contains(&"SC_GIT_COMMIT".to_owned()));
        assert!(cargo.contains(&"SC_GIT_DIRTY".to_owned()));
        assert_eq!(names(&command("git", &["status"])).len(), 0);
    }
}
