//! `cargo xtask bench results push|fetch`.
//!
//! `push FILE...` puts the text of each result file in the store (an object that exists is left
//! as it is) and writes the entry `<stem>.toml` beside the file; with `--remove` the file goes
//! when the object and the entry are in place. `fetch [PATH...]` puts the objects of the entries
//! below the paths (default `bench/results`) in the cache, so a later docs build needs no
//! network.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};

use super::store::{Dest, Store, push, read_back, verify};
use super::{ENTRY_SUFFIX, Entry, FILE_SUFFIX, list};

#[derive(Subcommand)]
pub enum Cmd {
    /// Put result files in the store and write their entries beside them.
    Push(PushOptions),
    /// Put the objects of the entries in the cache of this machine.
    Fetch(FetchOptions),
}

#[derive(Args)]
pub struct PushOptions {
    /// The result files, `bench/results/<suite>/<target>/<stamp>-<name>.json`.
    #[arg(required_unless_present = "new", value_name = "FILE")]
    pub files: Vec<PathBuf>,
    /// Also push every result file under `bench/results` that git does not track (the files a
    /// sweep has just recorded); none is no error.
    #[arg(long)]
    pub new: bool,
    /// Without `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` or `R2_SECRET_ACCESS_KEY` (a fork has no
    /// secrets) print a notice and push nothing, so the files stay for the pull request, instead
    /// of failing. Only for `--bucket`.
    #[arg(long, requires = "bucket")]
    pub optional: bool,
    /// A folder as the store (it gets a `results/` folder).
    #[arg(long, value_name = "DIR", conflicts_with = "bucket")]
    pub to: Option<PathBuf>,
    /// A bucket of Cloudflare R2 as the store, reached with `rclone` (`nix develop .#nightly`);
    /// the access is `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`.
    #[arg(long, value_name = "NAME")]
    pub bucket: Option<String>,
    /// Delete each file once its object is read back from the store and its SHA-256 is checked,
    /// and its entry is in place.
    #[arg(long)]
    pub remove: bool,
}

#[derive(Args)]
pub struct FetchOptions {
    /// Entries or folders; default `bench/results`.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
}

/// Runs the command.
///
/// # Errors
/// See [`push_files`] and [`fetch`].
pub fn run(root: &Path, cmd: &Cmd) -> Result<()> {
    match cmd {
        Cmd::Push(o) => {
            let dest = match (&o.to, &o.bucket) {
                (Some(d), None) => Dest::Dir(d.clone()),
                (None, Some(b)) => Dest::Bucket { bucket: b.clone() },
                _ => bail!("name the store: `--to DIR`, or `--bucket NAME`"),
            };
            if o.optional
                && crate::object_io::R2::or_notice("bench results push", true, &|n| {
                    std::env::var(n).ok()
                })?
                .is_none()
            {
                return Ok(());
            }
            let mut files = o.files.clone();
            if o.new {
                files.extend(untracked_results(root)?);
            }
            if files.is_empty() {
                println!("no new result files");
                return Ok(());
            }
            push_files(&files, &dest, o.remove, &read_back)
        }
        Cmd::Fetch(o) => {
            let paths = if o.paths.is_empty() {
                vec![root.join(crate::benchmarks::RESULTS_ROOT)]
            } else {
                o.paths.clone()
            };
            fetch(root, &paths)
        }
    }
}

/// The result files under `bench/results` that git does not track and ignore rules do not cover.
///
/// # Errors
/// `git` fails.
pub(crate) fn untracked_results(root: &Path) -> Result<Vec<PathBuf>> {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(["ls-files", "--others", "--exclude-standard", "-z", "--"])
        .arg(crate::benchmarks::RESULTS_ROOT)
        .output()
        .context("cannot run git")?;
    if !out.status.success() {
        bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut v: Vec<PathBuf> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| root.join(String::from_utf8_lossy(p).into_owned()))
        .filter(|p| p.to_string_lossy().ends_with(FILE_SUFFIX))
        .collect();
    v.sort();
    Ok(v)
}

/// Pushes the files and writes the entries; prints one line for each. Every file is tried, and
/// the object is read back with `read` and checked before the entry is written and, with
/// `remove`, before the file is deleted: a file whose object is not proved stays.
///
/// # Errors
/// One error naming each file that is not a result file of a target folder, has an entry with
/// other content than the file gives (the `issues` of an existing entry may differ, they are
/// edited), failed to copy or did not read back.
pub(crate) fn push_files(
    files: &[PathBuf],
    dest: &Dest,
    remove: bool,
    read: &dyn Fn(&Dest, &str, &Path) -> Result<()>,
) -> Result<()> {
    let mut failed = Vec::new();
    for file in files {
        match push_one(file, dest, read) {
            Ok(entry) => {
                println!("{}: {} ({} bytes)", file.display(), entry.0, entry.1);
                if remove {
                    if let Err(e) = std::fs::remove_file(file) {
                        failed.push(format!("{}: cannot remove it: {e}", file.display()));
                    }
                }
            }
            Err(e) => {
                eprintln!("{}: not pushed, the file stays: {e:#}", file.display());
                failed.push(format!("{}: {e:#}", file.display()));
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        bail!(
            "{} of {} files failed:\n{}",
            failed.len(),
            files.len(),
            failed.join("\n")
        )
    }
}

fn push_one(
    file: &Path,
    dest: &Dest,
    read: &dyn Fn(&Dest, &str, &Path) -> Result<()>,
) -> Result<(String, u64)> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(FILE_SUFFIX))
        .context("not a result file (`<stem>.json`)")?;
    let target = file
        .canonicalize()
        .ok()
        .and_then(|p| {
            p.parent()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        })
        .context("a result file lives in a folder named after its target")?;
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let entry = Entry::of(&target, name, &text)?;
    let entry_path = file.with_file_name(format!("{name}{ENTRY_SUFFIX}"));
    if entry_path.exists() {
        let old = Entry::parse(&std::fs::read_to_string(&entry_path)?)
            .with_context(|| format!("the entry {} does not read", entry_path.display()))?;
        let same = Entry {
            issues: old.issues.clone(),
            ..entry.clone()
        };
        if old != same {
            bail!(
                "the entry {} exists and names another file",
                entry_path.display()
            );
        }
    }
    let pushed = push(file, dest)?;
    verify(dest, &entry, read)?;
    if !entry_path.exists() {
        std::fs::write(&entry_path, entry.text()?)
            .with_context(|| format!("cannot write {}", entry_path.display()))?;
    }
    let state = if pushed.sent {
        "sent"
    } else {
        "was in the store"
    };
    Ok((format!("{} {state}", pushed.sha256), pushed.size))
}

fn entries_below(path: &Path, out: &mut Vec<(PathBuf, Entry)>) -> Result<()> {
    if path.is_dir() {
        for run in list(path)? {
            if let Some(e) = run.entry() {
                out.push((run.path.clone(), e.clone()));
            }
        }
        let mut subs: Vec<PathBuf> = std::fs::read_dir(path)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subs.sort();
        for s in subs {
            entries_below(&s, out)?;
        }
        Ok(())
    } else {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let e = Entry::parse(&text)
            .with_context(|| format!("the entry {} does not read", path.display()))?;
        out.push((path.to_path_buf(), e));
        Ok(())
    }
}

/// Fetches the objects of the entries below the paths into the cache.
///
/// # Errors
/// No address, or an object that cannot be had: the message names the entry.
pub(crate) fn fetch(root: &Path, paths: &[PathBuf]) -> Result<()> {
    let mut all = Vec::new();
    for p in paths {
        entries_below(p, &mut all)?;
    }
    if all.is_empty() {
        println!("no entries");
        return Ok(());
    }
    let store = Store::from_config(root)?;
    for (path, e) in &all {
        store
            .fetch(e)
            .with_context(|| format!("{}", path.display()))?;
    }
    println!("{} objects in {}", all.len(), store.cache.display());
    Ok(())
}
