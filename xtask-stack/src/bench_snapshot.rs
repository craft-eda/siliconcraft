//! `cargo xtask bench snapshot`: the snapshot of a design that is running, in the private bucket.
//!
//! The harness of `bench corpus pnr --snapshots CMD` stages a folder after a long step and calls
//! `CMD put DESIGN FOLDER`; the next attempt of the same commit calls `CMD get DESIGN FOLDER`
//! before the design starts; the end of the row calls `CMD drop DESIGN`. This module is the
//! storage side: it knows files, checksums and keys, not the flow.
//!
//! One snapshot is a set of objects below `nightly/snapshots/<sha>/<design>/<seq>/`: each file as
//! `files/<path>.zst` (zstd, one file at a time through a temporary file, so the disk holds one
//! compressed file beyond the staged folder) and `manifest.json` (path, bytes, SHA-256 and stored
//! bytes of every file) last. The manifest is the commit of the snapshot: a folder without one
//! is half written and is never used. A new snapshot gets the next `seq`; the older ones are
//! deleted only after its manifest is stored, so a machine lost in the middle of an upload leaves
//! the old snapshot whole. `get` takes the newest snapshot whose files all come back with the
//! bytes and the SHA-256 of the manifest; any other outcome leaves the folder empty and is a
//! note, never an error.
//!
//! The copy is done by `rclone` through [`R2`] (credentials in the environment only); `--store-dir`
//! keeps the objects in a folder instead (tests, a local run).

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::object_io::{R2, compress, sha256_file};

/// The private bucket, as `bench upload`.
const BUCKET: &str = "siliconcraft-ci";
/// The key prefix of the snapshots.
const PREFIX: &str = "nightly/snapshots/";
/// The name of the manifest object below the folder of a snapshot.
const MANIFEST: &str = "manifest.json";
/// The format of the manifest.
const FORMAT: u32 = 1;

/// What `bench snapshot` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Way {
    /// Store the files of the folder as the new snapshot of the design.
    Put,
    /// Fill the empty folder with the newest complete snapshot; none is no error.
    Get,
    /// Delete every snapshot of the design.
    Drop,
}

#[derive(Args)]
pub struct Options {
    #[arg(value_enum)]
    pub way: Way,
    /// The design (`ibex.minimal`).
    pub design: String,
    /// The folder to store (`put`) or to fill (`get`).
    pub dir: Option<PathBuf>,
    /// The commit the sweep runs on: the snapshots are under its name.
    #[arg(long)]
    pub sha: String,
    /// As `bench upload --optional`.
    #[arg(long)]
    pub optional: bool,
    /// Keep the objects in this folder instead of the bucket (tests, a local run); no credentials.
    #[arg(long, value_name = "DIR")]
    pub store_dir: Option<PathBuf>,
}

/// One file of a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
    stored_bytes: u64,
}

/// The manifest of a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    sha: String,
    design: String,
    seq: u64,
    files: Vec<Entry>,
}

/// The object store: whole objects by key.
trait Store {
    /// Stores the file as the object; the object is there whole or not at all.
    fn put(&self, local: &Path, key: &str) -> Result<()>;
    /// Writes the object to the file.
    fn get(&self, key: &str, local: &Path) -> Result<()>;
    /// The keys of the objects below the prefix (none: empty).
    fn list(&self, prefix: &str) -> Result<Vec<String>>;
    /// Deletes the object.
    fn delete(&self, key: &str) -> Result<()>;
}

/// A folder as the store.
struct DirStore(PathBuf);

impl Store for DirStore {
    fn put(&self, local: &Path, key: &str) -> Result<()> {
        let to = self.0.join(key);
        let dir = to.parent().context("a key without a folder")?;
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".part-{}", std::process::id()));
        std::fs::copy(local, &tmp)?;
        std::fs::rename(&tmp, &to)?;
        Ok(())
    }

    fn get(&self, key: &str, local: &Path) -> Result<()> {
        std::fs::copy(self.0.join(key), local).with_context(|| format!("no object {key}"))?;
        Ok(())
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut todo = vec![self.0.join(prefix)];
        while let Some(d) = todo.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                } else if let Ok(rel) = p.strip_prefix(&self.0) {
                    let name = rel.to_string_lossy().into_owned();
                    if !name.contains(".part-") {
                        out.push(name);
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn delete(&self, key: &str) -> Result<()> {
        match std::fs::remove_file(self.0.join(key)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// The bucket through `rclone`.
struct BucketStore(R2);

impl BucketStore {
    fn remote(key: &str) -> String {
        format!(":s3:{BUCKET}/{key}")
    }
}

impl Store for BucketStore {
    fn put(&self, local: &Path, key: &str) -> Result<()> {
        self.0.rclone(&[
            "copyto".to_owned(),
            local.to_string_lossy().into_owned(),
            Self::remote(key),
            "--s3-chunk-size".to_owned(),
            "16Mi".to_owned(),
            "--s3-upload-concurrency".to_owned(),
            "4".to_owned(),
        ])
    }

    fn get(&self, key: &str, local: &Path) -> Result<()> {
        self.0.rclone(&[
            "copyto".to_owned(),
            Self::remote(key),
            local.to_string_lossy().into_owned(),
        ])
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let args = [
            "lsf".to_owned(),
            "--recursive".to_owned(),
            "--files-only".to_owned(),
            Self::remote(prefix),
        ];
        match self.0.rclone_output(&args) {
            Ok(t) => Ok(t
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| format!("{prefix}{l}"))
                .collect()),
            // No object below the prefix: "directory not found".
            Err(e) if format!("{e}").contains("exit status: 3") => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.0.rclone(&["deletefile".to_owned(), Self::remote(key)])
    }
}

/// Which design of which commit.
struct Id<'a> {
    sha: &'a str,
    design: &'a str,
}

impl Id<'_> {
    fn check(&self) -> Result<()> {
        let plain = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        };
        if !plain(self.sha) || !plain(self.design) || self.design.starts_with('.') {
            bail!("the commit and the design must be plain names");
        }
        Ok(())
    }

    fn prefix(&self) -> String {
        format!("{PREFIX}{}/{}/", self.sha, self.design)
    }

    fn snapshot(&self, seq: u64) -> String {
        format!("{}{seq:010}/", self.prefix())
    }
}

/// The snapshots below the design: `(seq, keys)`, oldest first.
fn snapshots(store: &dyn Store, id: &Id) -> Result<Vec<(u64, Vec<String>)>> {
    let prefix = id.prefix();
    let mut by: std::collections::BTreeMap<u64, Vec<String>> = std::collections::BTreeMap::new();
    for k in store.list(&prefix)? {
        let seq = k
            .strip_prefix(&prefix)
            .and_then(|r| r.split('/').next())
            .and_then(|s| s.parse::<u64>().ok());
        if let Some(seq) = seq {
            by.entry(seq).or_default().push(k);
        }
    }
    Ok(by.into_iter().collect())
}

/// The files below `dir`, relative, sorted. A link or another kind of entry is an error: the
/// harness stages plain files only.
fn files_of(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for e in std::fs::read_dir(dir.join(&rel))
            .with_context(|| format!("cannot read {}", dir.join(&rel).display()))?
        {
            let e = e?;
            let r = rel.join(e.file_name());
            let t = e.file_type()?;
            if t.is_dir() {
                todo.push(r);
            } else if t.is_file() {
                out.push(r.to_string_lossy().into_owned());
            } else {
                bail!("{} is neither a file nor a folder", r.display());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// What a `put` stored.
#[derive(Debug, PartialEq)]
struct Put {
    pub seq: u64,
    pub files: usize,
    pub bytes: u64,
    pub packed_bytes: u64,
}

/// Stores the files of `dir` as the new snapshot of the design and deletes the older ones after
/// the manifest is there.
///
/// # Errors
/// A file that cannot be read or stored; the old snapshot is untouched then.
fn put(store: &dyn Store, id: &Id, dir: &Path) -> Result<Put> {
    id.check()?;
    let old = snapshots(store, id)?;
    let seq = old.last().map_or(1, |(s, _)| s + 1);
    let base = id.snapshot(seq);
    let tmp = tempfile::tempdir().context("cannot make a temporary folder")?;
    let zst = tmp.path().join("one.zst");
    let mut entries = Vec::new();
    for rel in files_of(dir)? {
        let abs = dir.join(&rel);
        let sha256 = sha256_file(&abs)?;
        let bytes = std::fs::metadata(&abs)?.len();
        compress(&abs, &zst)?;
        let stored_bytes = std::fs::metadata(&zst)?.len();
        store
            .put(&zst, &format!("{base}files/{rel}.zst"))
            .with_context(|| format!("storing {rel}"))?;
        std::fs::remove_file(&zst)?;
        entries.push(Entry {
            path: rel,
            bytes,
            sha256,
            stored_bytes,
        });
    }
    let m = Manifest {
        format: FORMAT,
        sha: id.sha.to_owned(),
        design: id.design.to_owned(),
        seq,
        files: entries,
    };
    let mf = tmp.path().join(MANIFEST);
    std::fs::write(&mf, serde_json::to_string_pretty(&m)? + "\n")?;
    store
        .put(&mf, &format!("{base}{MANIFEST}"))
        .context("storing the manifest")?;
    // Only now the older snapshots go, the manifest first so none is half there to be taken.
    for (_, keys) in old {
        let (first, rest): (Vec<_>, Vec<_>) = keys.iter().partition(|k| k.ends_with(MANIFEST));
        for k in first.into_iter().chain(rest) {
            store.delete(k)?;
        }
    }
    Ok(Put {
        seq,
        files: m.files.len(),
        bytes: m.files.iter().map(|e| e.bytes).sum(),
        packed_bytes: m.files.iter().map(|e| e.stored_bytes).sum(),
    })
}

/// Whether a path of a manifest stays below the folder it is written to.
fn safe(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// Fetches one snapshot into `dir`, verifying every file.
fn fetch(store: &dyn Store, id: &Id, seq: u64, dir: &Path) -> Result<Manifest> {
    let base = id.snapshot(seq);
    let tmp = tempfile::tempdir().context("cannot make a temporary folder")?;
    let mf = tmp.path().join(MANIFEST);
    store.get(&format!("{base}{MANIFEST}"), &mf)?;
    let m: Manifest = serde_json::from_str(&std::fs::read_to_string(&mf)?)
        .context("the manifest does not parse")?;
    if m.format != FORMAT || m.sha != id.sha || m.design != id.design || m.seq != seq {
        bail!("the manifest is of another snapshot");
    }
    let zst = tmp.path().join("one.zst");
    for e in &m.files {
        if !safe(&e.path) {
            bail!("the manifest has the path `{}`", e.path);
        }
        store.get(&format!("{base}files/{}.zst", e.path), &zst)?;
        let to = dir.join(&e.path);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        let src = std::io::BufReader::new(std::fs::File::open(&zst)?);
        let dst = std::fs::File::create(&to)?;
        let mut w = std::io::BufWriter::new(dst);
        zstd::stream::copy_decode(src, &mut w).with_context(|| format!("{} is corrupt", e.path))?;
        std::io::Write::flush(&mut w)?;
        drop(w);
        std::fs::remove_file(&zst)?;
        if std::fs::metadata(&to)?.len() != e.bytes || sha256_file(&to)? != e.sha256 {
            bail!("{} does not match its checksum", e.path);
        }
    }
    Ok(m)
}

/// Empties a folder (not the folder).
fn clear(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let _ = if p.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
    }
}

/// Fills the empty folder `dir` with the newest snapshot that comes back whole: the sequence
/// number, or `None` with the folder empty. A snapshot that fails is a note and the one before it
/// is tried.
///
/// # Errors
/// The store cannot be listed.
fn get(store: &dyn Store, id: &Id, dir: &Path) -> Result<Option<u64>> {
    id.check()?;
    std::fs::create_dir_all(dir)?;
    for (seq, keys) in snapshots(store, id)?.into_iter().rev() {
        if !keys.iter().any(|k| k.ends_with(MANIFEST)) {
            println!(
                "note: snapshot {seq} of {} has no manifest: half written, not used",
                id.design
            );
            continue;
        }
        match fetch(store, id, seq, dir) {
            Ok(_) => return Ok(Some(seq)),
            Err(e) => {
                println!("note: snapshot {seq} of {} is not used: {e:#}", id.design);
                clear(dir);
            }
        }
    }
    Ok(None)
}

/// Deletes every snapshot of the design; the count of objects deleted.
///
/// # Errors
/// The store cannot be listed or an object not deleted.
fn drop_all(store: &dyn Store, id: &Id) -> Result<usize> {
    id.check()?;
    let mut n = 0;
    for (_, keys) in snapshots(store, id)? {
        let (first, rest): (Vec<_>, Vec<_>) = keys.iter().partition(|k| k.ends_with(MANIFEST));
        for k in first.into_iter().chain(rest) {
            store.delete(k)?;
            n += 1;
        }
    }
    Ok(n)
}

/// Runs the command.
///
/// # Errors
/// A missing credential and no `--optional`, a missing folder, or a failed copy. `get` with no
/// usable snapshot is no error.
pub fn run(o: &Options) -> Result<()> {
    let store: Box<dyn Store> = match &o.store_dir {
        Some(d) => Box::new(DirStore(d.clone())),
        None => match R2::or_notice("bench snapshot", o.optional, &|n| std::env::var(n).ok())? {
            Some(r2) => Box::new(BucketStore(r2)),
            None => return Ok(()),
        },
    };
    let id = Id {
        sha: &o.sha,
        design: &o.design,
    };
    let dir = || o.dir.as_deref().context("this needs the folder");
    match o.way {
        Way::Put => {
            let s = put(&*store, &id, dir()?)?;
            println!(
                "snapshot {} of {}: {} files, {} bytes, {} bytes stored",
                s.seq, o.design, s.files, s.bytes, s.packed_bytes
            );
        }
        Way::Get => match get(&*store, &id, dir()?)? {
            Some(seq) => println!("snapshot {seq} of {} taken", o.design),
            None => println!("no snapshot of {}", o.design),
        },
        Way::Drop => {
            let n = drop_all(&*store, &id)?;
            println!("{n} objects of the snapshots of {} deleted", o.design);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn id() -> Id<'static> {
        Id {
            sha: "abc123",
            design: "ibex.minimal",
        }
    }

    fn staged(root: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let d = root.join(name);
        for (p, b) in files {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b).unwrap();
        }
        d
    }

    fn same(a: &Path, b: &Path) -> bool {
        files_of(a).unwrap() == files_of(b).unwrap()
            && files_of(a)
                .unwrap()
                .iter()
                .all(|f| std::fs::read(a.join(f)).unwrap() == std::fs::read(b.join(f)).unwrap())
    }

    /// A store that fails its `n`th put.
    struct Failing {
        inner: DirStore,
        left: Cell<usize>,
    }

    impl Store for Failing {
        fn put(&self, l: &Path, k: &str) -> Result<()> {
            if self.left.get() == 0 {
                bail!("the machine was lost");
            }
            self.left.set(self.left.get() - 1);
            self.inner.put(l, k)
        }
        fn get(&self, k: &str, l: &Path) -> Result<()> {
            self.inner.get(k, l)
        }
        fn list(&self, p: &str) -> Result<Vec<String>> {
            self.inner.list(p)
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.inner.delete(k)
        }
    }

    #[test]
    fn a_snapshot_comes_back_byte_for_byte_and_the_new_one_replaces_the_old() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(
            t.path(),
            "a",
            &[
                ("out/netlist.v", b"module a;"),
                ("run-x/c.sckpt", &[7u8; 5000]),
            ],
        );
        let b = staged(
            t.path(),
            "b",
            &[
                ("out/netlist.v", b"module b;"),
                ("run-y/c.sckpt", &[9u8; 100]),
            ],
        );
        assert_eq!(put(&store, &id(), &a).unwrap().seq, 1);
        assert_eq!(put(&store, &id(), &b).unwrap().seq, 2);
        // One snapshot is left: the old objects are gone.
        let all = store.list(PREFIX).unwrap();
        assert!(all.iter().all(|k| k.contains("/0000000002/")), "{all:?}");
        let into = t.path().join("into");
        assert_eq!(get(&store, &id(), &into).unwrap(), Some(2));
        assert!(same(&b, &into));
        // Another design or commit finds nothing.
        let other = Id {
            sha: "abc123",
            design: "cv32e40p.default",
        };
        assert_eq!(get(&store, &other, &t.path().join("o")).unwrap(), None);
    }

    #[test]
    fn a_machine_lost_in_the_middle_of_an_upload_leaves_the_old_snapshot_usable() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f1", b"one"), ("f2", b"two")]);
        put(&store, &id(), &a).unwrap();
        let b = staged(
            t.path(),
            "b",
            &[("f1", b"ONE"), ("f2", b"TWO"), ("f3", b"3")],
        );
        // The second file of the new snapshot is the last one stored.
        let f = Failing {
            inner: DirStore(t.path().join("store")),
            left: Cell::new(2),
        };
        assert!(put(&f, &id(), &b).is_err());
        let into = t.path().join("into");
        assert_eq!(get(&store, &id(), &into).unwrap(), Some(1));
        assert!(same(&a, &into));
    }

    #[test]
    fn a_half_snapshot_with_no_manifest_is_never_taken() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f1", b"one")]);
        let f = Failing {
            inner: DirStore(t.path().join("store")),
            left: Cell::new(1),
        };
        // All files are stored, the manifest is not.
        assert!(put(&f, &id(), &a).is_err());
        let into = t.path().join("into");
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
        assert_eq!(files_of(&into).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_corrupt_object_a_missing_object_and_a_wrong_manifest_leave_the_folder_empty() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f1", b"one one one"), ("f2", b"two")]);
        put(&store, &id(), &a).unwrap();
        let key = |n: &str| {
            t.path()
                .join("store")
                .join(format!("{}{n}", id().snapshot(1)))
        };
        // Bytes of the right size and shape but other content: the checksum catches it.
        let good = std::fs::read(key("files/f2.zst")).unwrap();
        let other = {
            let src = t.path().join("x");
            std::fs::write(&src, b"2ow").unwrap();
            let out = t.path().join("x.zst");
            compress(&src, &out).unwrap();
            std::fs::read(out).unwrap()
        };
        std::fs::write(key("files/f2.zst"), &other).unwrap();
        let into = t.path().join("into");
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
        assert_eq!(files_of(&into).unwrap(), Vec::<String>::new());
        // Not zstd at all.
        std::fs::write(key("files/f2.zst"), b"garbage").unwrap();
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
        // Cut off.
        std::fs::write(key("files/f2.zst"), &good[..good.len() - 2]).unwrap();
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
        // Missing.
        std::fs::remove_file(key("files/f2.zst")).unwrap();
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
        assert_eq!(files_of(&into).unwrap(), Vec::<String>::new());
        // A manifest that names a path outside the folder.
        std::fs::write(key("files/f2.zst"), &good).unwrap();
        let text = std::fs::read_to_string(key(MANIFEST))
            .unwrap()
            .replace("\"f2\"", "\"../f2\"");
        std::fs::write(key(MANIFEST), text).unwrap();
        assert_eq!(get(&store, &id(), &into).unwrap(), None);
    }

    #[test]
    fn a_corrupt_newest_snapshot_falls_back_to_the_one_before() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f", b"old")]);
        put(&store, &id(), &a).unwrap();
        // Put a second one by hand so the first stays (a crash between manifest and delete).
        let b = staged(t.path(), "b", &[("f", b"new")]);
        let copy = t.path().join("store-copy");
        copy_dir(&t.path().join("store"), &copy);
        put(&store, &id(), &b).unwrap();
        // Restore the first snapshot beside the second and break the second.
        copy_dir(&copy, &t.path().join("store"));
        let s2 = t.path().join("store").join(id().snapshot(2));
        std::fs::write(s2.join("files/f.zst"), b"garbage").unwrap();
        let into = t.path().join("into");
        assert_eq!(get(&store, &id(), &into).unwrap(), Some(1));
        assert!(same(&a, &into));
    }

    fn copy_dir(from: &Path, to: &Path) {
        for f in files_of(from).unwrap() {
            let d = to.join(&f);
            std::fs::create_dir_all(d.parent().unwrap()).unwrap();
            std::fs::copy(from.join(&f), d).unwrap();
        }
    }

    #[test]
    fn drop_deletes_every_object_of_the_design_and_no_other() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f", b"x")]);
        put(&store, &id(), &a).unwrap();
        let other = Id {
            sha: "abc123",
            design: "other",
        };
        put(&store, &other, &a).unwrap();
        assert!(drop_all(&store, &id()).unwrap() >= 2);
        assert_eq!(store.list(&id().prefix()).unwrap(), Vec::<String>::new());
        assert_ne!(store.list(&other.prefix()).unwrap(), Vec::<String>::new());
        // Nothing to drop is no error.
        assert_eq!(drop_all(&store, &id()).unwrap(), 0);
    }

    #[test]
    fn names_that_are_not_plain_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        for (sha, design) in [("a/b", "x"), ("a", "../x"), ("a", ""), ("", "x")] {
            let bad = Id { sha, design };
            assert!(get(&store, &bad, &t.path().join("i")).is_err());
        }
    }

    #[test]
    fn a_link_in_the_staged_folder_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let store = DirStore(t.path().join("store"));
        let a = staged(t.path(), "a", &[("f", b"x")]);
        std::os::unix::fs::symlink("/etc/passwd", a.join("l")).unwrap();
        let e = format!("{:#}", put(&store, &id(), &a).unwrap_err());
        assert!(e.contains("neither a file nor a folder"), "{e}");
        assert_eq!(store.list(PREFIX).unwrap(), Vec::<String>::new());
    }
}
