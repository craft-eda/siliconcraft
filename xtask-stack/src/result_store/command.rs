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

use super::store::{Dest, Store, push};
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
    #[arg(required = true, value_name = "FILE")]
    pub files: Vec<PathBuf>,
    /// A folder as the store (it gets a `results/` folder).
    #[arg(long, value_name = "DIR", conflicts_with = "bucket")]
    pub to: Option<PathBuf>,
    /// A bucket as the store, reached with `rclone` (`nix develop .#nightly`); the credentials
    /// are `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`.
    #[arg(long, value_name = "NAME", requires = "endpoint")]
    pub bucket: Option<String>,
    /// The S3 endpoint of the bucket.
    #[arg(long, value_name = "URL", requires = "bucket")]
    pub endpoint: Option<String>,
    /// Delete each file once its object and entry are in place.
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
            let dest = match (&o.to, &o.bucket, &o.endpoint) {
                (Some(d), None, _) => Dest::Dir(d.clone()),
                (None, Some(b), Some(e)) => Dest::Bucket {
                    bucket: b.clone(),
                    endpoint: e.clone(),
                },
                _ => bail!("name the store: `--to DIR`, or `--bucket NAME --endpoint URL`"),
            };
            push_files(&o.files, &dest, o.remove)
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

/// Pushes the files and writes the entries; prints one line for each.
///
/// # Errors
/// A file that is not a result file of a target folder, an entry that exists with other content
/// than the file gives (the `issues` of an existing entry may differ, they are edited), or a
/// failed copy.
pub(crate) fn push_files(files: &[PathBuf], dest: &Dest, remove: bool) -> Result<()> {
    for file in files {
        let entry = push_one(file, dest).with_context(|| format!("{}", file.display()))?;
        println!("{}: {} ({} bytes)", file.display(), entry.0, entry.1);
        if remove {
            std::fs::remove_file(file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
        }
    }
    Ok(())
}

fn push_one(file: &Path, dest: &Dest) -> Result<(String, u64)> {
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
