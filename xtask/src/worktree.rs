//! Agent worktrees: `cargo xtask worktree create|remove`.
//!
//! `create` and `remove` are the Claude Code `WorktreeCreate` and `WorktreeRemove` hooks
//! (`.claude/settings.json`). `create` adds `.claude/worktrees/<name>` on a new branch at
//! `origin/main`; `remove` takes a worktree away again when git would lose nothing.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde::Deserialize;

/// The seconds `git fetch` may take in `create` before the cached `origin/main` is used.
const FETCH_SECONDS: u64 = 10;

#[derive(Subcommand)]
pub enum Action {
    /// The `WorktreeCreate` hook: read the JSON input on stdin, add the worktree
    /// `.claude/worktrees/<name>` on the branch `worktree-<name>` at a freshly fetched
    /// `origin/main` and print its path.
    Create,
    /// The `WorktreeRemove` hook: read the JSON input on stdin, remove the worktree, and its
    /// branch when `origin/main` contains it.
    Remove,
}

/// Runs the command.
///
/// # Errors
/// The input is wrong or git fails.
pub fn run(action: &Action) -> Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    match action {
        Action::Create => {
            let path = create(&std::env::current_dir()?, &input)?;
            println!("{}", path.display());
            Ok(())
        }
        Action::Remove => remove(&input),
    }
}

#[derive(Deserialize)]
struct CreateInput {
    name: String,
    cwd: Option<PathBuf>,
}

#[derive(Deserialize)]
struct RemoveInput {
    worktree_path: PathBuf,
}

/// Adds the worktree named in the `WorktreeCreate` input `json` and returns its path.
///
/// # Errors
/// The input is wrong, `origin/main` is unknown or git fails.
pub fn create(cwd: &Path, json: &str) -> Result<PathBuf> {
    let input: CreateInput = serde_json::from_str(json).context("the WorktreeCreate input")?;
    let name = input.name;
    let valid = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.contains("..");
    if !valid {
        bail!("bad worktree name `{name}`");
    }
    let repo = main_checkout(input.cwd.as_deref().unwrap_or(cwd))?;
    let folder = repo.join(".claude/worktrees");
    fs::create_dir_all(&folder)?;
    // The folder may be a symlink to another disk. Claude Code refuses a path through a
    // symlink inside the repository, so the resolved path is the one printed.
    let path = folder.canonicalize()?.join(&name);

    if !fetch_origin_main(&repo, FETCH_SECONDS) {
        eprintln!("worktree: fetch failed, using the cached origin/main");
    }
    git(&repo, &["rev-parse", "--verify", "--quiet", "origin/main"])
        .context("there is no origin/main")?;
    let branch = format!("worktree-{name}");
    let target = path.to_str().context("the path is not UTF-8")?;
    if git(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
    {
        bail!("the branch {branch} exists; choose another worktree name or delete the branch");
    }
    if path.exists() {
        bail!("{} exists; choose another worktree name", path.display());
    }
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            target,
            "origin/main",
        ],
    )?;

    Ok(path)
}

/// Removes the worktree named in the `WorktreeRemove` input `json`, and its branch when
/// `origin/main` contains it.
///
/// # Errors
/// The input is wrong or git fails.
pub fn remove(json: &str) -> Result<()> {
    let input: RemoveInput = serde_json::from_str(json).context("the WorktreeRemove input")?;
    let path = input.worktree_path;
    if !path.is_dir() {
        return Ok(());
    }
    let repo = main_checkout(&path)?;
    // Work that git would not keep is a reason to keep the worktree: uncommitted changes,
    // untracked files that are not ignored, and anything ignored under `.scratch/` (specs and
    // experiment results live there).
    if !git(&path, &["status", "--porcelain"])?.trim().is_empty() {
        bail!(
            "{} has uncommitted or untracked files, kept",
            path.display()
        );
    }
    let scratch = git(
        &path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
            ".scratch",
        ],
    )?;
    if !scratch.trim().is_empty() {
        bail!("{} has files under .scratch/, kept", path.display());
    }
    let branch = git(&path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .map(|b| b.trim().to_owned());
    let target = path.to_str().context("the path is not UTF-8")?;
    git(&repo, &["worktree", "remove", "--force", target])?;
    // Only the branch that `create` made, and only when `origin/main` contains it.
    if let Some(branch) = branch.filter(|b| b.starts_with("worktree-")) {
        let merged = git(
            &repo,
            &["merge-base", "--is-ancestor", &branch, "origin/main"],
        )
        .is_ok();
        if merged {
            git(&repo, &["branch", "-D", &branch])?;
        }
    }
    Ok(())
}

/// The main checkout of the repository that holds `dir`.
fn main_checkout(dir: &Path) -> Result<PathBuf> {
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = PathBuf::from(common.trim());
    Ok(match common.file_name() {
        Some(n) if n == ".git" => common.parent().map_or(common.clone(), Path::to_path_buf),
        _ => common,
    })
}

/// Runs `command` in its own process group and waits at most `seconds`. False when it fails to
/// start, fails, or runs out of time (its group is then ended). The clock only decides when to
/// stop waiting; it never reaches a result.
#[allow(clippy::disallowed_methods)]
pub fn run_limited(command: &mut Command, seconds: u64) -> bool {
    use std::os::unix::process::CommandExt;
    let Ok(mut child) = command.process_group(0).spawn() else {
        return false;
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(seconds) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let group = format!("-{}", child.id());
                let _ = Command::new("kill").args(["-TERM", "--", &group]).status();
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Fetches `origin main`; false when that fails or takes longer than `seconds`.
pub fn fetch_origin_main(repo: &Path, seconds: u64) -> bool {
    run_limited(
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["fetch", "--quiet", "origin", "main"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(Stdio::null()),
        seconds,
    )
}

/// Standard output of `git -C dir args…`.
///
/// # Errors
/// Git fails; the message holds its standard error.
pub fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("cannot start git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

/// Standard output of `git -C dir args…` as text.
///
/// # Errors
/// Git fails.
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(dir, args)?).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(dir: &Path, args: &[&str]) {
        let mut all = vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        all.extend_from_slice(args);
        git(dir, &all).expect("git");
    }

    /// A repository with the files `a` and `b` on `main`: the origin of the tests.
    fn origin(root: &Path) -> PathBuf {
        let d = root.join("origin");
        fs::create_dir_all(&d).expect("mkdir");
        run_git(&d, &["init", "-q", "-b", "main"]);
        fs::write(d.join(".gitignore"), "/target\n").expect("write");
        fs::write(d.join("a"), "a\n").expect("write");
        fs::write(d.join("b"), "b\n").expect("write");
        run_git(&d, &["add", "."]);
        run_git(&d, &["commit", "-q", "-m", "init"]);
        d
    }

    /// A clone of `origin`, with its `HEAD` as `origin/main`.
    fn worktree(root: &Path, origin: &Path) -> PathBuf {
        git(root, &["clone", "-q", origin.to_str().expect("utf8"), "w"]).expect("clone");
        root.join("w")
    }

    #[test]
    fn create_input_is_parsed_from_the_hook_json() {
        let json =
            r#"{"session_id":"s","hook_event_name":"WorktreeCreate","cwd":"/x","name":"bold-oak"}"#;
        let input: CreateInput = serde_json::from_str(json).expect("parse");
        assert_eq!(input.name, "bold-oak");
        assert_eq!(input.cwd, Some(PathBuf::from("/x")));
        assert!(serde_json::from_str::<CreateInput>(r#"{"cwd":"/x"}"#).is_err());
        let json = r#"{"hook_event_name":"WorktreeRemove","worktree_path":"/w/x"}"#;
        let input: RemoveInput = serde_json::from_str(json).expect("parse");
        assert_eq!(input.worktree_path, PathBuf::from("/w/x"));
    }

    #[test]
    fn create_prints_the_resolved_path_and_remove_deletes_a_merged_branch() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        // `.claude/worktrees` is a symlink to another folder.
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("mkdir");
        fs::create_dir_all(repo.join(".claude")).expect("mkdir");
        std::os::unix::fs::symlink(&elsewhere, repo.join(".claude/worktrees")).expect("symlink");

        let json = format!(r#"{{"name":"t1","cwd":"{}"}}"#, repo.display());
        let path = create(&repo, &json).expect("create");
        assert_eq!(path, elsewhere.canonicalize().expect("canon").join("t1"));
        assert!(path.join("a").is_file());
        assert!(
            git(&repo, &["branch", "--list", "worktree-t1"])
                .expect("git")
                .contains("worktree-t1")
        );

        let json = format!(r#"{{"worktree_path":"{}"}}"#, path.display());
        remove(&json).expect("remove");
        assert!(!path.exists());
        assert!(
            !git(&repo, &["branch", "--list", "worktree-t1"])
                .expect("git")
                .contains("worktree-t1")
        );
    }

    #[test]
    fn remove_keeps_a_branch_that_origin_main_lacks() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        let json = format!(r#"{{"name":"t2","cwd":"{}"}}"#, repo.display());
        let path = create(&repo, &json).expect("create");
        fs::write(path.join("g"), "2\n").expect("write");
        run_git(&path, &["add", "."]);
        run_git(&path, &["commit", "-q", "-m", "work"]);
        remove(&format!(r#"{{"worktree_path":"{}"}}"#, path.display())).expect("remove");
        assert!(!path.exists());
        assert!(
            git(&repo, &["branch", "--list", "worktree-t2"])
                .expect("git")
                .contains("worktree-t2")
        );
    }

    fn remove_json(path: &Path) -> String {
        format!(r#"{{"worktree_path":"{}"}}"#, path.display())
    }

    #[test]
    fn remove_refuses_uncommitted_untracked_and_scratch_files() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        let json = format!(r#"{{"name":"t6","cwd":"{}"}}"#, repo.display());
        let path = create(&repo, &json).expect("create");
        fs::write(path.join(".gitignore"), "/target\n/.scratch/\n").expect("write");
        run_git(&path, &["add", "."]);
        run_git(&path, &["commit", "-q", "-m", "ignore scratch"]);
        // A change to a tracked file.
        fs::write(path.join("a"), "edited\n").expect("write");
        let err = remove(&remove_json(&path)).expect_err("dirty");
        assert!(
            err.to_string().contains("uncommitted or untracked"),
            "{err}"
        );
        run_git(&path, &["checkout", "--", "a"]);
        // An untracked file.
        fs::write(path.join("new"), "n\n").expect("write");
        assert!(remove(&remove_json(&path)).is_err());
        fs::remove_file(path.join("new")).expect("rm");
        // An ignored file under `.scratch/`.
        fs::create_dir(path.join(".scratch")).expect("mkdir");
        fs::write(path.join(".scratch/spec.md"), "x\n").expect("write");
        let err = remove(&remove_json(&path)).expect_err("scratch");
        assert!(err.to_string().contains(".scratch"), "{err}");
        assert!(path.is_dir());
        // Ignored build output alone does not keep the worktree.
        fs::remove_dir_all(path.join(".scratch")).expect("rm");
        fs::create_dir(path.join("target")).expect("mkdir");
        remove(&remove_json(&path)).expect("remove");
        assert!(!path.exists());
    }

    #[test]
    fn remove_deletes_only_branches_that_create_made() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        let path = tmp.path().join("other");
        let target = path.to_str().expect("utf8");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                target,
                "origin/main",
            ],
        )
        .expect("add");
        remove(&remove_json(&path)).expect("remove");
        assert!(!path.exists());
        assert!(
            git(&repo, &["branch", "--list", "feature"])
                .expect("git")
                .contains("feature")
        );
    }

    #[test]
    fn create_fails_clearly_when_the_branch_exists() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        git(&repo, &["branch", "worktree-t7", "origin/main"]).expect("branch");
        let json = format!(r#"{{"name":"t7","cwd":"{}"}}"#, repo.display());
        let err = create(&repo, &json).expect_err("exists");
        assert!(
            err.to_string().contains("branch worktree-t7 exists"),
            "{err}"
        );
        assert!(!repo.join(".claude/worktrees/t7").exists());
    }

    #[test]
    fn create_uses_the_cached_origin_when_the_fetch_fails() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        fs::remove_dir_all(&origin).expect("rm origin");
        let json = format!(r#"{{"name":"t3","cwd":"{}"}}"#, repo.display());
        assert!(create(&repo, &json).expect("create").join("a").is_file());
    }

    #[test]
    fn create_refuses_a_bad_name() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = origin(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        for name in ["../x", "a/b", "", ".hidden", "a..b"] {
            let json = format!(r#"{{"name":"{name}","cwd":"{}"}}"#, repo.display());
            let err = create(&repo, &json).expect_err(name);
            assert!(err.to_string().contains("bad worktree name"), "{err}");
        }
    }
}
