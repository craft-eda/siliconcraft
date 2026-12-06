//! Agent worktrees: `cargo xtask worktree create|remove|clone`.
//!
//! `create` and `remove` are the Claude Code `WorktreeCreate` and `WorktreeRemove` hooks
//! (`.claude/settings.json`). `create` adds `.claude/worktrees/<name>` on a new branch at
//! `origin/main` and seeds its `target/` from the donor worktree, so the first build finds
//! nothing to compile. `clone` does the seeding alone, for a worktree made by hand.
//!
//! The donor is the worktree named by the git config key `sc.targetDonor`; unset means no
//! clone. The clone copies the donor's `target/` file by file with a copy-on-write clone
//! (`reflink-copy`: btrfs and XFS on Linux, APFS on macOS) and never falls back to a full copy.
//! Cargo rebuilds a crate whose source is newer than its build record, so the mtime of every
//! tracked file that is identical in both trees is copied from the donor.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use filetime::FileTime;
use serde::Deserialize;

/// The seconds `git fetch` may take in `create` before the cached `origin/main` is used.
const FETCH_SECONDS: u64 = 10;

/// The git config key that names the donor worktree.
pub const DONOR_KEY: &str = "sc.targetDonor";

#[derive(Subcommand)]
pub enum Action {
    /// The `WorktreeCreate` hook: read the JSON input on stdin, add the worktree
    /// `.claude/worktrees/<name>` on the branch `worktree-<name>` at a freshly fetched
    /// `origin/main`, clone the donor build into it and print its path.
    Create,
    /// The `WorktreeRemove` hook: read the JSON input on stdin, remove the worktree, and its
    /// branch when `origin/main` contains it.
    Remove,
    /// Clone the donor build (git config `sc.targetDonor`) into a worktree that has no
    /// `target/` yet (default: the worktree of the current directory).
    Clone {
        /// The worktree.
        path: Option<PathBuf>,
    },
}

/// Runs the command.
///
/// # Errors
/// The input is wrong or git fails.
pub fn run(action: &Action) -> Result<()> {
    match action {
        Action::Create => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            let path = create(&std::env::current_dir()?, &input)?;
            println!("{}", path.display());
            Ok(())
        }
        Action::Remove => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            remove(&input)
        }
        Action::Clone { path } => {
            let root = match path {
                Some(p) => p.clone(),
                None => {
                    PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?.trim())
                }
            };
            let donor = donor_of(&root)?;
            clone_target(&root, donor.as_deref(), &reflink)?;
            Ok(())
        }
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

    // From here on, an error takes the new worktree and branch away again.
    let finish = || -> Result<()> {
        let donor = donor_of(&repo)?;
        if let Err(e) = clone_target(&path, donor.as_deref(), &reflink) {
            eprintln!("worktree: target clone failed ({e:#}), the build starts from scratch");
        }
        if let Some(donor) = &donor
            && let Some(warning) = stale_donor(&repo, donor, now_unix(), &last_refresh_error)
        {
            eprintln!("worktree: warning: {warning}");
        }
        Ok(())
    };
    if let Err(e) = finish() {
        let _ = git(&repo, &["worktree", "remove", "--force", target]);
        let _ = git(&repo, &["branch", "-D", &branch]);
        return Err(e);
    }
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

/// The donor of the repository at `dir`: the git config `sc.targetDonor`, if set.
///
/// # Errors
/// Git cannot be started.
pub fn donor_of(dir: &Path) -> Result<Option<PathBuf>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "--get", DONOR_KEY])
        .stderr(Stdio::null())
        .output()
        .context("cannot start git")?;
    let value = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !value.is_empty()).then(|| PathBuf::from(value)))
}

/// A donor whose build is more than this many seconds behind the local `origin/main`
/// (committer times) makes `create` warn.
pub const STALE_SECONDS: i64 = 24 * 3600;

/// The seconds that `systemctl` and `journalctl` may take for the warning.
const SYSTEMD_SECONDS: u64 = 5;

/// The seconds since the Unix epoch. Only the age in the warning reads it.
#[allow(clippy::disallowed_methods)]
fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The committer time of `rev` in the repository at `dir`.
fn commit_time(dir: &Path, rev: &str) -> Option<i64> {
    git(dir, &["log", "-1", "--format=%ct", rev, "--"])
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// `seconds` as whole hours below two days, else as whole days.
fn span(seconds: i64) -> String {
    let hours = seconds.max(0) / 3600;
    if hours < 48 {
        format!("{hours} h")
    } else {
        format!("{} days", hours / 24)
    }
}

/// The warning for a donor whose build is more than [`STALE_SECONDS`] behind the local
/// `origin/main` of `repo` (committer times, after the fetch of `create`), or `None`. Its two
/// forms:
///
/// - `the donor <path> is stale: it built <commit> <age> ago, <n> commits and <time> behind
///   origin/main; last refresh error: <error>; new worktrees build the difference`
/// - the same with `it has no finished build (HEAD <commit>)` in place of `it built <commit>
///   <age> ago`, when `target/.donor-built` is missing or empty.
///
/// `<commit>` is 10 hex digits, `<age>` the time since the marker was written, `<n>` is `?`
/// when the commit is unknown in `repo`, and `<error>` is what `last_error` reports or `none
/// recorded`. `now` is the Unix time. No `origin/main`, or a commit time that git cannot give,
/// means no warning: the clone has already said what it could not do.
pub fn stale_donor(
    repo: &Path,
    donor: &Path,
    now: i64,
    last_error: &dyn Fn() -> Option<String>,
) -> Option<String> {
    let marker = donor.join("target").join(crate::donor::BUILT_MARKER);
    let built = fs::read_to_string(&marker)
        .ok()
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
        .and_then(|c| {
            let written = fs::metadata(&marker).ok()?;
            Some((
                c,
                FileTime::from_last_modification_time(&written).unix_seconds(),
            ))
        });
    let commit = match &built {
        Some((c, _)) => c.clone(),
        None => git(donor, &["rev-parse", "HEAD"]).ok()?.trim().to_owned(),
    };
    let main = commit_time(repo, "origin/main")?;
    let behind = main - commit_time(donor, &commit)?;
    if behind <= STALE_SECONDS {
        return None;
    }
    let short: String = commit.chars().take(10).collect();
    let what = match &built {
        Some((_, written)) => format!("it built {short} {} ago", span(now - written)),
        None => format!("it has no finished build (HEAD {short})"),
    };
    let commits = git(
        repo,
        &["rev-list", "--count", &format!("{commit}..origin/main")],
    )
    .map_or_else(|_| "?".to_owned(), |n| n.trim().to_owned());
    let error = last_error().unwrap_or_else(|| "none recorded".to_owned());
    Some(format!(
        "the donor {} is stale: {what}, {commits} commits and {} behind origin/main; last \
         refresh error: {error}; new worktrees build the difference",
        donor.display(),
        span(behind)
    ))
}

/// The standard output of `program args`, trimmed, when it succeeds within `seconds`; the
/// process is killed after that. The clock only decides when to stop waiting.
#[allow(clippy::disallowed_methods)]
fn output_within(program: &str, args: &[&str], seconds: u64) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then(|| out.trim().to_owned());
            }
            Ok(None) if start.elapsed() < Duration::from_secs(seconds) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The result and end time of the last run of a unit from the output of `systemctl show -p
/// LoadState -p Result -p ExecMainExitTimestamp`, when that run failed. `None` for a unit
/// that is not loaded or whose last run succeeded.
fn failed_run(show: &str) -> Option<(String, String)> {
    let field = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
            .to_owned()
    };
    if field("LoadState") != "loaded" || field("Result") == "success" {
        return None;
    }
    Some((field("Result"), field("ExecMainExitTimestamp")))
}

/// The last failed run of the refresh unit (`cargo xtask donor install`), from systemd:
/// `<unit> <result> at <end time>, last output: <line>`, where the line is the last line the
/// unit's processes wrote to the journal. `None` when the last run succeeded or systemd cannot
/// say within [`SYSTEMD_SECONDS`].
fn last_refresh_error() -> Option<String> {
    let unit = format!("{}.service", crate::donor::UNIT);
    let show = output_within(
        "systemctl",
        &[
            "--user",
            "show",
            &unit,
            "-p",
            "LoadState",
            "-p",
            "Result",
            "-p",
            "ExecMainExitTimestamp",
        ],
        SYSTEMD_SECONDS,
    )?;
    let (result, at) = failed_run(&show)?;
    let filter = format!("_SYSTEMD_USER_UNIT={unit}");
    let line = output_within(
        "journalctl",
        &["--user", &filter, "-n", "1", "-o", "cat", "--no-pager"],
        SYSTEMD_SECONDS,
    )
    .filter(|l| !l.is_empty())
    .unwrap_or_else(|| "none".to_owned());
    Some(format!("{unit} {result} at {at}, last output: {line}"))
}

/// What the clone did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `target/` was cloned from the donor at this commit.
    Cloned(String),
    /// Nothing was cloned; the reason (also printed, unless the clone was not wanted).
    Skipped(String),
}

/// A copy-on-write clone of one file.
pub type Cloner = dyn Fn(&Path, &Path) -> io::Result<()>;

fn reflink(from: &Path, to: &Path) -> io::Result<()> {
    reflink_copy::reflink(from, to)
}

/// The name of the lock file that `donor refresh` holds while it changes the donor.
pub const REFRESH_LOCK: &str = ".donor-refresh.lock";

/// How a lock is taken.
#[derive(Clone, Copy)]
pub enum Lock {
    /// Several holders at once: readers of the donor.
    Shared,
    /// One holder: the process that changes the donor.
    Exclusive,
}

/// Opens and locks `path` without waiting. `Ok(None)` when another process holds a lock that
/// conflicts. The lock lasts as long as the returned file is open.
///
/// # Errors
/// The file cannot be opened.
pub fn try_lock(path: &Path, mode: Lock) -> io::Result<Option<File>> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let taken = match mode {
        Lock::Shared => file.try_lock_shared(),
        Lock::Exclusive => file.try_lock(),
    };
    match taken {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Seeds `root/target` from the donor. Does nothing when `target/` exists or there is no donor.
/// Every other reason to skip is printed as one line.
///
/// # Errors
/// Git fails or a file cannot be written.
pub fn clone_target(root: &Path, donor: Option<&Path>, clone: &Cloner) -> Result<Outcome> {
    let skip = |why: String| {
        eprintln!("worktree: {why}, the build starts from scratch");
        Ok(Outcome::Skipped(why))
    };
    if root.join("target").exists() {
        return Ok(Outcome::Skipped("target/ exists".to_owned()));
    }
    let Some(donor) = donor else {
        return Ok(Outcome::Skipped(format!("git config {DONOR_KEY} is unset")));
    };
    if donor.canonicalize().ok() == root.canonicalize().ok() {
        return Ok(Outcome::Skipped("this is the donor".to_owned()));
    }
    let debug = donor.join("target/debug");
    if !debug.is_dir() {
        return skip(format!("the donor {} has no target/debug", donor.display()));
    }
    // A clone only reads the donor, so it takes both locks shared: several clones run at once.
    // Cargo holds `.cargo-lock` exclusively while it builds and `donor refresh` holds the
    // refresh lock exclusively while it moves the donor; either one means the files change.
    let cargo_lock = try_lock(&debug.join(".cargo-lock"), Lock::Shared);
    let refresh_lock = try_lock(&donor.join("target").join(REFRESH_LOCK), Lock::Shared);
    let (Ok(Some(_cargo)), Ok(Some(_refresh))) = (cargo_lock, refresh_lock) else {
        return skip("the donor build is busy".to_owned());
    };
    // The commit is read under the locks: it is the one the files belong to.
    let Ok(donor_head) = git(donor, &["rev-parse", "HEAD"]).map(|h| h.trim().to_owned()) else {
        return skip(format!("{} is not a git worktree", donor.display()));
    };
    if git(
        root,
        &["cat-file", "-e", &format!("{donor_head}^{{commit}}")],
    )
    .is_err()
    {
        return skip("the donor commit is unknown here".to_owned());
    }

    let tmp = root.join(format!("target.clone.{}", std::process::id()));
    if let Err(e) = copy_tree(&donor.join("target"), &tmp, clone) {
        let _ = fs::remove_dir_all(&tmp);
        return skip(format!("the donor cannot be cloned here ({e})"));
    }
    fs::rename(&tmp, root.join("target"))?;
    copy_mtimes(root, donor, &donor_head)?;
    let short = donor_head.chars().take(9).collect::<String>();
    eprintln!(
        "worktree: target/ cloned from {} (commit {short})",
        donor.display()
    );
    Ok(Outcome::Cloned(donor_head))
}

/// Copies the tree at `src` to `dst`: files by `clone`, symlinks as links, with permissions and
/// modification times.
fn copy_tree(src: &Path, dst: &Path, clone: &Cloner) -> io::Result<()> {
    fs::create_dir(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&from, &to, clone)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
            let meta = fs::symlink_metadata(&from)?;
            filetime::set_symlink_file_times(
                &to,
                FileTime::from_last_access_time(&meta),
                FileTime::from_last_modification_time(&meta),
            )?;
        } else if kind.is_file() {
            clone(&from, &to)?;
            let meta = fs::metadata(&from)?;
            fs::set_permissions(&to, meta.permissions())?;
            filetime::set_file_mtime(&to, FileTime::from_last_modification_time(&meta))?;
        }
    }
    fs::set_permissions(dst, fs::metadata(src)?.permissions())
}

/// Gives every tracked file of `root` that is identical to the donor's the donor's mtime. The
/// others keep the time of the checkout: the files that differ between the donor commit and
/// `HEAD`, and the files with uncommitted changes in either tree.
fn copy_mtimes(root: &Path, donor: &Path, donor_head: &str) -> Result<()> {
    let mut changed: BTreeSet<Vec<u8>> = BTreeSet::new();
    changed.extend(split_nul(&git_bytes(
        root,
        &["diff", "--name-only", "-z", donor_head, "HEAD"],
    )?));
    for tree in [root, donor] {
        let status = git_bytes(tree, &["status", "--porcelain=v1", "-z", "--no-renames"])?;
        changed.extend(
            split_nul(&status)
                .into_iter()
                .filter_map(|e| e.get(3..).map(<[u8]>::to_vec)),
        );
    }
    for name in split_nul(&git_bytes(root, &["ls-files", "-z"])?) {
        if changed.contains(&name) {
            continue;
        }
        let rel = PathBuf::from(bytes_to_os(&name));
        let (from, to) = (donor.join(&rel), root.join(&rel));
        let (Ok(source), Ok(_)) = (fs::symlink_metadata(&from), fs::symlink_metadata(&to)) else {
            continue;
        };
        let mtime = FileTime::from_last_modification_time(&source);
        if source.file_type().is_symlink() {
            filetime::set_symlink_file_times(&to, mtime, mtime)?;
        } else if source.is_file() {
            filetime::set_file_mtime(&to, mtime)?;
        }
    }
    Ok(())
}

fn bytes_to_os(bytes: &[u8]) -> std::ffi::OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
}

fn split_nul(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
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

    /// Copies a file; the temporary folders of the tests need not support clones.
    fn plain(from: &Path, to: &Path) -> io::Result<()> {
        fs::copy(from, to).map(|_| ())
    }

    fn refuse(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::other("no clones here"))
    }

    fn set_old(path: &Path) {
        filetime::set_file_mtime(path, FileTime::from_unix_time(1_000_000_000, 0)).expect("mtime");
    }

    fn mtime(path: &Path) -> FileTime {
        FileTime::from_last_modification_time(&fs::metadata(path).expect("meta"))
    }

    /// A repository with files `a` and `b` and a built `target/debug`; `a` and `b` are old.
    fn donor(root: &Path) -> PathBuf {
        let d = root.join("donor");
        fs::create_dir_all(&d).expect("mkdir");
        run_git(&d, &["init", "-q", "-b", "main"]);
        fs::write(d.join(".gitignore"), "/target\n").expect("write");
        fs::write(d.join("a"), "a\n").expect("write");
        fs::write(d.join("b"), "b\n").expect("write");
        run_git(&d, &["add", "."]);
        run_git(&d, &["commit", "-q", "-m", "init"]);
        fs::create_dir_all(d.join("target/debug")).expect("mkdir");
        fs::write(d.join("target/debug/artifact"), "built").expect("write");
        set_old(&d.join("a"));
        set_old(&d.join("b"));
        d
    }

    /// A clone of `donor`, with the donor's `HEAD` as `origin/main`.
    fn worktree(root: &Path, donor: &Path) -> PathBuf {
        git(root, &["clone", "-q", donor.to_str().expect("utf8"), "w"]).expect("clone");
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
        let origin = donor(tmp.path());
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
        let origin = donor(tmp.path());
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
        let origin = donor(tmp.path());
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
        let origin = donor(tmp.path());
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
        let origin = donor(tmp.path());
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
        let origin = donor(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        fs::remove_dir_all(&origin).expect("rm origin");
        let json = format!(r#"{{"name":"t3","cwd":"{}"}}"#, repo.display());
        assert!(create(&repo, &json).expect("create").join("a").is_file());
    }

    #[test]
    fn create_refuses_a_bad_name() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = donor(tmp.path());
        let repo = worktree(tmp.path(), &origin);
        for name in ["../x", "a/b", "", ".hidden", "a..b"] {
            let json = format!(r#"{{"name":"{name}","cwd":"{}"}}"#, repo.display());
            let err = create(&repo, &json).expect_err(name);
            assert!(err.to_string().contains("bad worktree name"), "{err}");
        }
    }

    #[test]
    fn clone_does_nothing_with_target_present_or_without_a_donor() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        assert_eq!(
            clone_target(&w, None, &plain).expect("clone"),
            Outcome::Skipped(format!("git config {DONOR_KEY} is unset"))
        );
        assert!(!w.join("target").exists());
        fs::create_dir(w.join("target")).expect("mkdir");
        assert_eq!(
            clone_target(&w, Some(&d), &plain).expect("clone"),
            Outcome::Skipped("target/ exists".to_owned())
        );
        assert_eq!(fs::read_dir(w.join("target")).expect("dir").count(), 0);
    }

    #[test]
    fn clone_skips_a_donor_without_a_build() {
        let tmp = tempfile::tempdir().expect("tmp");
        let w = worktree(tmp.path(), &donor(tmp.path()));
        let missing = tmp.path().join("missing");
        let out = clone_target(&w, Some(&missing), &plain).expect("clone");
        assert!(matches!(out, Outcome::Skipped(why) if why.contains("no target/debug")));
        assert!(!w.join("target").exists());
    }

    #[test]
    fn clones_do_not_block_each_other() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        // Another clone holds both locks shared.
        let _a = try_lock(&d.join("target/debug/.cargo-lock"), Lock::Shared).expect("open");
        let _b = try_lock(&d.join("target").join(REFRESH_LOCK), Lock::Shared).expect("open");
        assert!(matches!(
            clone_target(&w, Some(&d), &plain),
            Ok(Outcome::Cloned(_))
        ));
    }

    #[test]
    fn clone_skips_a_busy_donor() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        for lock in [
            d.join("target/debug/.cargo-lock"),
            d.join("target").join(REFRESH_LOCK),
        ] {
            let _held = try_lock(&lock, Lock::Exclusive)
                .expect("open")
                .expect("free");
            let out = clone_target(&w, Some(&d), &plain).expect("clone");
            assert_eq!(out, Outcome::Skipped("the donor build is busy".to_owned()));
            assert!(!w.join("target").exists());
        }
        assert!(matches!(
            clone_target(&w, Some(&d), &plain),
            Ok(Outcome::Cloned(_))
        ));
    }

    #[test]
    fn clone_that_cannot_clone_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        let out = clone_target(&w, Some(&d), &refuse).expect("clone");
        assert!(matches!(out, Outcome::Skipped(why) if why.contains("cannot be cloned")));
        let left = fs::read_dir(&w)
            .expect("dir")
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with("target"));
        assert!(!left);
    }

    #[test]
    fn clone_copies_the_build_and_the_mtimes_of_identical_files_only() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        // `b` differs from the donor commit, `a` is identical.
        fs::write(w.join("b"), "changed\n").expect("write");
        run_git(&w, &["commit", "-q", "-am", "change b"]);
        let out = clone_target(&w, Some(&d), &plain).expect("clone");
        assert!(matches!(out, Outcome::Cloned(_)));
        assert_eq!(
            fs::read_to_string(w.join("target/debug/artifact")).expect("read"),
            "built"
        );
        assert_eq!(mtime(&w.join("a")), mtime(&d.join("a")));
        assert_ne!(mtime(&w.join("b")), mtime(&d.join("b")));
    }

    #[test]
    fn clone_keeps_the_mtime_of_a_file_with_uncommitted_changes() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        let w = worktree(tmp.path(), &d);
        fs::write(w.join("a"), "edited\n").expect("write");
        clone_target(&w, Some(&d), &plain).expect("clone");
        assert_ne!(mtime(&w.join("a")), mtime(&d.join("a")));
        assert_eq!(mtime(&w.join("b")), mtime(&d.join("b")));
    }

    /// Commits `f` with the content `text` at the committer and author time `time`.
    fn commit_at(dir: &Path, text: &str, time: i64) {
        fs::write(dir.join("f"), text).expect("write");
        run_git(dir, &["add", "f"]);
        let stamp = format!("{time} +0000");
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                text,
            ])
            .env("GIT_COMMITTER_DATE", &stamp)
            .env("GIT_AUTHOR_DATE", &stamp)
            .output()
            .expect("git");
        assert!(out.status.success(), "{out:?}");
    }

    /// A repository whose `origin/main` is three days ahead of the donor's build warns with the
    /// built commit, the age of the build, the distance and the refresh error; a donor built
    /// at `origin/main` or one day behind does not warn, and a donor with no finished build
    /// names its `HEAD`. Mutations: comparing with `>=` 0 instead of the limit fails the
    /// one-day case; dropping the error text fails the first check.
    #[test]
    fn a_donor_days_behind_origin_main_is_named_with_its_age_and_error() {
        let tmp = tempfile::tempdir().expect("tmp");
        let origin = tmp.path().join("origin");
        fs::create_dir_all(&origin).expect("mkdir");
        run_git(&origin, &["init", "-q", "-b", "main"]);
        let now = 2_000_000_000;
        let day = 24 * 3600;
        commit_at(&origin, "old", now - 4 * day);
        let old = git(&origin, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_owned();
        commit_at(&origin, "near", now - 2 * day);
        let near = git(&origin, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_owned();
        commit_at(&origin, "new", now - day);
        let new = git(&origin, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_owned();
        git(tmp.path(), &["clone", "-q", "origin", "repo"]).expect("clone");
        git(tmp.path(), &["clone", "-q", "origin", "donor"]).expect("clone");
        let (repo, donor) = (tmp.path().join("repo"), tmp.path().join("donor"));
        let marker = donor.join("target").join(crate::donor::BUILT_MARKER);
        fs::create_dir_all(marker.parent().expect("parent")).expect("mkdir");
        let error = || Some("exit-code at then: env: 'nix': No such file or directory".to_owned());

        fs::write(&marker, format!("{old}\n")).expect("write");
        filetime::set_file_mtime(&marker, FileTime::from_unix_time(now - 4 * day, 0))
            .expect("mtime");
        let warning = stale_donor(&repo, &donor, now, &error).expect("stale");
        assert!(
            warning.contains(&format!("it built {} 4 days ago", &old[..10])),
            "{warning}"
        );
        assert!(
            warning.contains("2 commits and 3 days behind origin/main"),
            "{warning}"
        );
        assert!(
            warning.contains("env: 'nix': No such file or directory"),
            "{warning}"
        );
        assert!(warning.contains(&donor.display().to_string()), "{warning}");

        fs::write(&marker, format!("{near}\n")).expect("write");
        assert_eq!(stale_donor(&repo, &donor, now, &error), None);
        fs::write(&marker, format!("{new}\n")).expect("write");
        assert_eq!(stale_donor(&repo, &donor, now, &error), None);

        fs::remove_file(&marker).expect("rm");
        git(&donor, &["checkout", "-q", "--detach", &old]).expect("checkout");
        let warning = stale_donor(&repo, &donor, now, &|| None).expect("stale");
        assert!(
            warning.contains(&format!("no finished build (HEAD {})", &old[..10])),
            "{warning}"
        );
        assert!(
            warning.contains("last refresh error: none recorded"),
            "{warning}"
        );
    }

    /// Without `origin/main` in the checkout there is no warning.
    #[test]
    fn no_origin_main_gives_no_warning() {
        let tmp = tempfile::tempdir().expect("tmp");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("mkdir");
        run_git(&repo, &["init", "-q", "-b", "main"]);
        commit_at(&repo, "old", 1_000_000_000);
        git(tmp.path(), &["clone", "-q", "repo", "donor"]).expect("clone");
        let donor = tmp.path().join("donor");
        assert_eq!(
            stale_donor(&repo, &donor, 2_000_000_000, &|| Some("e".to_owned())),
            None
        );
    }

    /// The fields of `systemctl show`: a unit that is not loaded and a successful last run
    /// give nothing; a failed run gives its result and end time.
    #[test]
    fn a_failed_run_is_read_from_systemctl_show() {
        assert_eq!(
            failed_run("LoadState=not-found\nResult=success\nExecMainExitTimestamp=\n"),
            None
        );
        assert_eq!(
            failed_run("LoadState=loaded\nResult=success\nExecMainExitTimestamp=Wed\n"),
            None
        );
        assert_eq!(
            failed_run(
                "LoadState=loaded\nResult=exit-code\nExecMainExitTimestamp=Wed 2026-11-25 04:33:30 CET"
            ),
            Some((
                "exit-code".to_owned(),
                "Wed 2026-11-25 04:33:30 CET".to_owned()
            ))
        );
    }

    #[test]
    fn the_donor_comes_from_the_git_config() {
        let tmp = tempfile::tempdir().expect("tmp");
        let d = donor(tmp.path());
        assert_eq!(donor_of(&d).expect("config"), None);
        git(&d, &["config", DONOR_KEY, "/somewhere"]).expect("set");
        assert_eq!(
            donor_of(&d).expect("config"),
            Some(PathBuf::from("/somewhere"))
        );
    }
}
