//! The stage cache of the ORFS runner: the files one stage wrote, one folder per key of the stage
//! (`<stage>-<key>`), restored into the output folder of a later run instead of running the
//! stage again. A folder is written under a temporary name and renamed, so a reader sees all of
//! an entry or none. [`files_hash`] and [`pin`] are shared with the cache of `bench
//! synth-compare`.
//!
//! An entry holds the files of the stage that are new or changed in `results`, `logs`, `reports`
//! and `stages` (the measurement of the stage is one of them) below `files/`. The synthesis key
//! leaves the constraint file out, so the cache holds only the Yosys half of the synthesis, which
//! does not read it; the step that loads the constraint file always runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::pulp::results::sha256_hex;

/// The folders of the output folder a stage writes its files to.
const TRACKED: [&str; 4] = ["results", "logs", "reports", "stages"];

/// Hash of the file contents, in order.
///
/// # Errors
/// A file that cannot be read.
pub(crate) fn files_hash(files: &[PathBuf]) -> Result<String> {
    let mut all = String::new();
    for f in files {
        let bytes = std::fs::read(f).with_context(|| format!("cannot read {}", f.display()))?;
        all.push_str(&sha256_hex(&bytes));
        all.push('\n');
    }
    Ok(sha256_hex(all.as_bytes()))
}

/// The pin of a tool: its resolved path (the nix store path holds the version).
pub(crate) fn pin(bin: &Path) -> String {
    std::fs::canonicalize(bin)
        .unwrap_or_else(|_| bin.to_path_buf())
        .display()
        .to_string()
}

/// The folder of the entry of `stage` with `key` below the cache folder `cache`.
pub(crate) fn entry(cache: &Path, stage: &str, key: &str) -> PathBuf {
    cache.join(format!("{}-{key}", stage.replace([' ', '(', ')'], "_")))
}

/// The files below the tracked folders of `home`, by path relative to `home`, with their size
/// and modification time.
pub(crate) type Snapshot = BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>;

fn walk(base: &Path, dir: &Path, out: &mut Snapshot) -> Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for e in rd {
        let e = e?;
        let p = e.path();
        let meta = e.metadata()?;
        if meta.is_dir() {
            walk(base, &p, out)?;
        } else if let Ok(rel) = p.strip_prefix(base) {
            out.insert(rel.to_path_buf(), (meta.len(), meta.modified().ok()));
        }
    }
    Ok(())
}

/// The files of the tracked folders of `home`.
///
/// # Errors
/// A folder that cannot be listed.
pub(crate) fn snapshot(home: &Path) -> Result<Snapshot> {
    let mut s = Snapshot::new();
    for d in TRACKED {
        walk(home, &home.join(d), &mut s)?;
    }
    Ok(s)
}

/// Stores the files of `home` that are not in `before`, or differ from it, as the entry `dir`.
///
/// # Errors
/// A file that cannot be copied. An entry that already exists is kept.
pub(crate) fn store(dir: &Path, home: &Path, before: &Snapshot) -> Result<()> {
    let parent = dir.parent().context("the entry has no folder")?;
    std::fs::create_dir_all(parent)?;
    let tmp = tempfile::Builder::new()
        .prefix(".tmp-")
        .tempdir_in(parent)?;
    for (rel, meta) in snapshot(home)? {
        if before.get(&rel) == Some(&meta) {
            continue;
        }
        let to = tmp.path().join("files").join(&rel);
        std::fs::create_dir_all(to.parent().context("no folder")?)?;
        std::fs::copy(home.join(&rel), &to)
            .with_context(|| format!("cannot copy {}", rel.display()))?;
    }
    let made = tmp.keep();
    if std::fs::rename(&made, dir).is_err() {
        // Another run stored the same entry first.
        let _ = std::fs::remove_dir_all(&made);
    }
    Ok(())
}

/// Copies the files of the entry `dir` into `home`; false when there is no entry.
///
/// # Errors
/// A file that cannot be copied.
pub(crate) fn restore(dir: &Path, home: &Path) -> Result<bool> {
    let files = dir.join("files");
    if !files.is_dir() {
        return Ok(false);
    }
    let mut all = Snapshot::new();
    walk(&files, &files, &mut all)?;
    for rel in all.keys() {
        let to = home.join(rel);
        std::fs::create_dir_all(to.parent().context("no folder")?)?;
        std::fs::copy(files.join(rel), &to)
            .with_context(|| format!("cannot restore {}", rel.display()))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(home: &Path, rel: &str, text: &str) {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// A stage stores what it wrote and nothing it found; a restore into an empty folder brings
    /// it back.
    #[test]
    fn an_entry_holds_the_new_files_and_restores_them() {
        let (home, cache, other) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        put(home.path(), "results/p/t/base/old.odb", "old");
        let before = snapshot(home.path()).unwrap();
        put(home.path(), "results/p/t/base/1_2_yosys.v", "netlist");
        let dir = entry(cache.path(), "1_yosys", "k1");
        store(&dir, home.path(), &before).unwrap();
        assert!(!restore(&entry(cache.path(), "1_yosys", "k2"), other.path()).unwrap());
        assert!(restore(&dir, other.path()).unwrap());
        let read = |r: &str| std::fs::read_to_string(other.path().join(r)).unwrap();
        assert_eq!(read("results/p/t/base/1_2_yosys.v"), "netlist");
        assert!(!other.path().join("results/p/t/base/old.odb").exists());
    }
}
