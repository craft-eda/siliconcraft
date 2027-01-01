//! `cargo xtask bench upload`: copy the run folders of the sweeps to the private bucket of the benchmarks (Cloudflare R2).
//!
//! The folders below `out/corpus/<sweep>/` (all sweeps, the named ones, or the ones of a
//! `--target`) (logs, `*.output.json`, `phases.json`,
//! netlists, DEFs, checkpoints) go to `s3://siliconcraft-ci/nightly/<stamp>/<sweep>/...`,
//! with an `index.tsv` of path, bytes, SHA-256 and original bytes next to them. A `.log` or
//! `.json` file is compressed with zstd first (streamed into a temporary folder; memory does not
//! grow with the file) and uploaded as `<name>.zst`; every other file as it is. The copy is done
//! by `rclone` (multipart, streaming; memory is bounded by transfers times concurrency times
//! chunk size, not by file size); this module picks the folders, compresses, builds the keys and
//! the index and runs the process. It uses no platform crate. The compression is the `zstd`
//! crate (MIT or Apache-2.0, release 0.13.4, maintained; `sc-tiles` uses it already, so no new
//! package enters `Cargo.lock`), not a tool of `nix develop .#nightly`: the step then needs
//! nothing the build does not already have.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::object_io::{R2, compress, sha256_file};

/// The private bucket: run folders and rows; it is not served on the public address.
const BUCKET: &str = "siliconcraft-ci";
/// The key prefix of the nightly runs.
const ROOT_PREFIX: &str = "nightly/";
/// Files copied at the same time.
const TRANSFERS: &str = "4";
/// The size of one part of a multipart upload.
const CHUNK: &str = "16Mi";
/// Parts in flight per file. Memory is at most `4 * 4 * 16 MiB` plus buffers.
const CONCURRENCY: &str = "4";
/// The suffixes of the files that are compressed before the upload.
const TEXT_SUFFIXES: [&str; 2] = [".log", ".json"];
/// The default name of the index file.
const INDEX: &str = "index.tsv";
/// The suffix of a compressed file.
const ZSTD_SUFFIX: &str = ".zst";

#[derive(Args)]
pub struct Options {
    /// A sweep id (`<UTC stamp>-<target>`, the folder name below `out/corpus/`);
    /// repeatable. Default: every sweep folder below `out/corpus/`.
    #[arg(long = "sweep", value_name = "ID")]
    pub sweep: Vec<String>,
    /// Only the sweeps of this target; repeatable. The target is the part of the sweep id after
    /// the stamp, and `sc-pnr` matches `sc-pnr-sky130` and `sc-pnr-asap7` but not `sc-pnr2`.
    /// Together with `--sweep` a sweep must meet both.
    #[arg(long = "target", value_name = "TARGET")]
    pub target: Vec<String>,
    /// Only this design of each selected sweep (the folder `<sweep>/<design>/`), with the files
    /// that lie directly in the sweep folder (the log of the sweep, `rows.jsonl`); repeatable. It
    /// is the partial copy of the nightly hook `--after-design`: no `index.tsv` is written (the
    /// final copy of the whole run writes it) and a design with no folder is a note.
    #[arg(long = "design", value_name = "ID")]
    pub design: Vec<String>,
    /// The name of the index file below the run prefix; default `index.tsv`. The nightly names it
    /// by run and attempt, so each VM's index lists the files of its own sweep folder and none
    /// overwrites the index of an earlier attempt.
    #[arg(long, value_name = "NAME", default_value = INDEX)]
    pub index: String,
    /// The name of the run below `nightly/`. Default: the oldest UTC stamp of the selected
    /// sweeps.
    #[arg(long, value_name = "STAMP")]
    pub stamp: Option<String>,
    /// Print the keys and sizes and upload nothing; no credentials are needed.
    #[arg(long)]
    pub dry_run: bool,
    /// Without `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` or `R2_SECRET_ACCESS_KEY` (a fork has no
    /// secrets) print a notice and copy nothing, instead of failing.
    #[arg(long)]
    pub optional: bool,
}

/// One sweep folder.
#[derive(Debug, PartialEq, Eq)]
pub struct Sweep {
    pub id: String,
    pub dir: PathBuf,
}

/// One file to upload: `path` is relative to the run prefix.
#[derive(Debug)]
pub struct Entry {
    pub path: String,
    pub abs: PathBuf,
    pub bytes: u64,
}

/// One file as it goes to the bucket: `path` is relative to the run prefix and ends in `.zst`
/// when `abs` is the compressed copy of the file.
#[derive(Debug)]
pub struct Upload {
    pub path: String,
    /// The file to send: the original, or its compressed copy in the temporary folder.
    pub abs: PathBuf,
    /// The bytes sent.
    pub bytes: u64,
    /// The bytes of the original file.
    pub original_bytes: u64,
    /// `abs` is a file of the temporary folder (a compressed file or the copy of a file that is
    /// still written), sent from there with the sweep's staged folder and not by name from the
    /// sweep folder.
    pub staged: bool,
}

/// `YYYYMMDDTHHMMSSZ-<target>`, as the writers name a sweep.
fn is_sweep_id(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 17
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
        && b[16] == b'-'
}

/// Whether the target of a sweep id (the part after `<UTC stamp>-`) is `wanted` or starts with
/// `wanted` and a `-`: `sc-pnr` is the target `sc-pnr-sky130`, `sc-pnr-asap7`, and `sc-pnr`
/// itself.
fn target_matches(id: &str, wanted: &str) -> bool {
    let target = &id[17..];
    target == wanted
        || target
            .strip_prefix(wanted)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// The children of a folder, sorted by name; a missing folder has none.
fn children(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut v = Vec::new();
    for e in rd {
        let e = e.with_context(|| format!("cannot read {}", dir.display()))?;
        let name = e.file_name().into_string().map_err(|n| {
            anyhow::anyhow!("the name {} in {} is not UTF-8", n.display(), dir.display())
        })?;
        v.push((name, e.path()));
    }
    v.sort();
    Ok(v)
}

/// The sweep folders to upload: those named by `ids` (or all of them) whose target is one of
/// `targets` (or any), sorted by id.
///
/// # Errors
/// A named sweep that has no folder, or no sweep folder that is selected.
pub fn sweeps(root: &Path, ids: &[String], targets: &[String]) -> Result<Vec<Sweep>> {
    let mut all = Vec::new();
    for (id, dir) in children(&root.join("out/corpus"))? {
        if is_sweep_id(&id) && dir.is_dir() {
            all.push(Sweep { id, dir });
        }
    }
    for id in ids {
        if !all.iter().any(|s| &s.id == id) {
            bail!("no sweep folder {id} below out/corpus/");
        }
    }
    if !ids.is_empty() {
        all.retain(|s| ids.contains(&s.id));
    }
    if !targets.is_empty() {
        all.retain(|s| targets.iter().any(|t| target_matches(&s.id, t)));
    }
    if all.is_empty() {
        if targets.is_empty() {
            bail!("no sweep folder below out/corpus/");
        }
        bail!(
            "no sweep folder of the target {} below out/corpus/",
            targets.join(", ")
        );
    }
    Ok(all)
}

/// The oldest UTC stamp of the sweeps.
///
/// # Errors
/// No sweep.
pub fn default_stamp(sweeps: &[Sweep]) -> Result<String> {
    sweeps
        .iter()
        .map(|s| s.id[..16].to_owned())
        .min()
        .context("no sweep to name the run after")
}

/// # Errors
/// A stamp with a character that is not a letter, a digit, `-` or `_`.
pub fn check_stamp(stamp: &str) -> Result<()> {
    if stamp.is_empty()
        || !stamp
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("the stamp `{stamp}` may hold only letters, digits, `-` and `_`");
    }
    Ok(())
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<Entry>) -> Result<()> {
    for (name, path) in children(dir)? {
        let rel = format!("{rel}/{name}");
        let md = std::fs::symlink_metadata(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if md.is_dir() {
            walk(&path, &rel, out)?;
        } else if md.is_file() {
            out.push(Entry {
                path: rel,
                abs: path,
                bytes: md.len(),
            });
        }
        // A link or a special file is not part of a run folder: skipped.
    }
    Ok(())
}

/// Every regular file below the sweeps, in path order. With `designs` only the files that lie
/// directly in a sweep folder and those below the folders of the named designs; a named design
/// that a sweep has no folder for is a note.
///
/// # Errors
/// A folder that cannot be read.
pub fn entries(sweeps: &[Sweep], designs: &[String]) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for s in sweeps {
        if designs.is_empty() {
            walk(&s.dir, &s.id.clone(), &mut out)?;
            continue;
        }
        for (name, path) in children(&s.dir)? {
            if path.is_dir() {
                if designs.contains(&name) {
                    walk(&path, &format!("{}/{name}", s.id), &mut out)?;
                }
            } else {
                walk_file(&path, &format!("{}/{name}", s.id), &mut out)?;
            }
        }
        for d in designs {
            if !s.dir.join(d).is_dir() {
                println!("note: the sweep {} has no folder for the design {d}", s.id);
            }
        }
    }
    Ok(out)
}

fn walk_file(path: &Path, rel: &str, out: &mut Vec<Entry>) -> Result<()> {
    let md = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    if md.is_file() {
        out.push(Entry {
            path: rel.to_owned(),
            abs: path.to_owned(),
            bytes: md.len(),
        });
    }
    Ok(())
}

/// Whether a file is compressed before the upload: a `.log` or a `.json` file.
fn is_text(path: &str) -> bool {
    TEXT_SUFFIXES.iter().any(|s| path.ends_with(s))
}

/// The files to upload: a `.log` or `.json` file is compressed into `<dir>/<path>.zst` and goes
/// as `<path>.zst`, every other file goes as it is. In path order of the uploaded names.
///
/// # Errors
/// A file that cannot be read or written, or a name with a line break (the list of plain files
/// of a sweep has one name per line).
pub fn stage(entries: &[Entry], dir: &Path) -> Result<Vec<Upload>> {
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        if e.path.contains('\n') {
            bail!("the file name {:?} has a line break", e.path);
        }
        if is_text(&e.path) {
            let path = format!("{}{ZSTD_SUFFIX}", e.path);
            let abs = dir.join(&path);
            compress(&e.abs, &abs)?;
            let bytes = std::fs::metadata(&abs)
                .with_context(|| format!("cannot read {}", abs.display()))?
                .len();
            out.push(Upload {
                path,
                abs,
                bytes,
                original_bytes: e.bytes,
                staged: true,
            });
        } else if e.path.matches('/').count() == 1 {
            // A plain file that lies directly in the sweep folder (`rows.jsonl`, `sweep-head.json`)
            // is written while the sweep runs: send a copy, so the bytes sent are the bytes
            // indexed.
            let abs = dir.join(&e.path);
            if let Some(parent) = abs.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot make {}", parent.display()))?;
            }
            let bytes = std::fs::copy(&e.abs, &abs)
                .with_context(|| format!("cannot copy {}", e.abs.display()))?;
            out.push(Upload {
                path: e.path.clone(),
                abs,
                bytes,
                original_bytes: bytes,
                staged: true,
            });
        } else {
            out.push(Upload {
                path: e.path.clone(),
                abs: e.abs.clone(),
                bytes: e.bytes,
                original_bytes: e.bytes,
                staged: false,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The key prefix of a run, with the trailing slash.
fn prefix(stamp: &str) -> String {
    format!("{ROOT_PREFIX}{stamp}/")
}

/// The object key of a file.
#[must_use]
pub fn key(stamp: &str, u: &Upload) -> String {
    format!("{}{}", prefix(stamp), u.path)
}

/// One line of `index.tsv`: the uploaded path, its bytes and SHA-256, and the bytes of the file
/// before compression (the same as the bytes of a file that was not compressed).
#[must_use]
pub fn index_line(path: &str, bytes: u64, sha256: &str, original_bytes: u64) -> String {
    format!("{path}\t{bytes}\t{sha256}\t{original_bytes}\n")
}

/// The text of `index.tsv`: path, bytes, SHA-256 and original bytes of every uploaded file,
/// streamed from disk.
///
/// # Errors
/// A file that cannot be read.
pub fn index_text(uploads: &[Upload]) -> Result<String> {
    let mut text = String::new();
    for u in uploads {
        text.push_str(&index_line(
            &u.path,
            u.bytes,
            &sha256_file(&u.abs)?,
            u.original_bytes,
        ));
    }
    Ok(text)
}

fn totals(stamp: &str, uploads: &[Upload]) -> String {
    let bytes: u64 = uploads.iter().map(|u| u.bytes).sum();
    let original: u64 = uploads.iter().map(|u| u.original_bytes).sum();
    format!(
        "prefix: s3://{BUCKET}/{}\nfiles: {}\nbytes: {bytes}\noriginal bytes: {original}\n",
        prefix(stamp),
        uploads.len()
    )
}

/// The `--dry-run` output: key, uploaded bytes and original bytes per file, then the totals.
#[must_use]
pub fn dry_run_text(stamp: &str, uploads: &[Upload]) -> String {
    let mut text = String::new();
    for u in uploads {
        let _ = writeln!(text, "{}\t{}\t{}", key(stamp, u), u.bytes, u.original_bytes);
    }
    text + &totals(stamp, uploads)
}

/// The `rclone` remote of the bucket: a connection string, so no config file is needed. The
/// provider, endpoint and credentials come in the environment (`RCLONE_S3_*`, see
/// [`R2::rclone`]), never in the arguments.
fn remote() -> String {
    format!(":s3:{BUCKET}")
}

/// The arguments of `rclone copy <src> <bucket>/<dest>`; `dest` is a key prefix. With
/// `files_from` only the files named in that list (one path relative to `src` per line) are
/// copied.
#[must_use]
pub fn rclone_args(src: &str, dest: &str, files_from: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "copy",
        src,
        &format!("{}/{dest}", remote()),
        "--transfers",
        TRANSFERS,
        "--s3-chunk-size",
        CHUNK,
        "--s3-upload-concurrency",
        CONCURRENCY,
        // An object that the bucket has with the same hash is left as it is: the final copy of
        // the run does not send again what the hooks of the designs sent.
        "--checksum",
        "--stats-one-line",
        "--stats",
        "60s",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(list) = files_from {
        args.push("--files-from".to_owned());
        args.push(list.to_owned());
    }
    args
}

/// The plain files of a sweep, as the list `rclone --files-from` reads: paths relative to the
/// sweep folder, one per line. `None` when the sweep has none.
fn plain_list(s: &Sweep, uploads: &[Upload]) -> Option<String> {
    let head = format!("{}/", s.id);
    let list: String = uploads
        .iter()
        .filter(|u| !u.staged)
        .filter_map(|u| u.path.strip_prefix(&head))
        .fold(String::new(), |mut t, p| {
            t.push_str(p);
            t.push('\n');
            t
        });
    (!list.is_empty()).then_some(list)
}

/// The key prefix of the rows of the nightly sweep of commit `sha`.
fn rows_prefix(sha: &str) -> String {
    format!("{ROOT_PREFIX}rows/{sha}")
}

/// The files of a running sweep that the bucket keeps: its head and its rows
/// (`pulp::pnr::rows`).
const ROW_FILES: [&str; 2] = ["sweep-head.json", "rows.jsonl"];

/// The direction of `bench rows`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Way {
    /// Copy the head and the rows of the run folder to the bucket.
    Up,
    /// Copy them from the bucket to the run folder; nothing in the bucket is no error.
    Down,
}

#[derive(Args)]
pub struct RowsOptions {
    #[arg(value_enum)]
    pub way: Way,
    /// The commit the sweep runs on: the rows of the sweep are under its name.
    #[arg(long)]
    pub sha: String,
    /// The run folder of the sweep.
    #[arg(long, value_name = "DIR")]
    pub dir: PathBuf,
    /// As `bench upload --optional`.
    #[arg(long)]
    pub optional: bool,
}

/// The arguments of the copy of `bench rows`: the two files of the run folder, without the rest
/// of it, to or from the key prefix of the commit.
#[must_use]
pub fn rows_args(o: &RowsOptions) -> Vec<String> {
    let local = o.dir.to_string_lossy().into_owned();
    let remote = format!("{}/{}", remote(), rows_prefix(&o.sha));
    let (src, dst) = match o.way {
        Way::Up => (local, remote),
        Way::Down => (remote, local),
    };
    let mut args = vec!["copy".to_owned(), src, dst];
    for f in ROW_FILES {
        args.push("--include".to_owned());
        args.push(f.to_owned());
    }
    args
}

/// Copies the head and the rows of a sweep to or from the bucket (`bench rows`). The nightly
/// runs it after each design, so a lost machine has handed over what it finished, and before the
/// sweep, so a new machine takes the rows of the lost one.
///
/// # Errors
/// A missing credential or a failed copy.
pub fn rows(o: &RowsOptions) -> Result<()> {
    let Some(r2) = R2::or_notice("bench rows", o.optional, &|n| std::env::var(n).ok())? else {
        return Ok(());
    };
    if o.way == Way::Down {
        std::fs::create_dir_all(&o.dir).context("cannot make the run folder")?;
    }
    match r2.rclone(&rows_args(o)) {
        // `rclone copy` of a prefix with no object is "directory not found" (exit code 3): the
        // first attempt of a sweep has nothing to take.
        Err(e) if o.way == Way::Down && format!("{e}").contains("exit status: 3") => {
            println!("no rows in the bucket for {}", o.sha);
            Ok(())
        }
        r => r,
    }
}

/// The options of `bench probe`.
#[derive(Args)]
pub struct ProbeOptions {
    /// A bucket to probe; repeatable. The private bucket when none is given.
    #[arg(long = "bucket", value_name = "NAME")]
    pub buckets: Vec<String>,
    /// As `bench upload --optional`: without the secrets print a notice and succeed. With them
    /// a failed probe is still an error.
    #[arg(long)]
    pub optional: bool,
}

/// The remote of the probe object of `bucket`.
fn probe_remote(bucket: &str, name: &str) -> String {
    format!(":s3:{bucket}/{ROOT_PREFIX}probe/{name}")
}

/// What one probe of a bucket does, in the arguments of `rclone`: write the object, read it
/// back to another file, delete it.
fn probe_steps(bucket: &str, name: &str, src: &Path, back: &Path) -> [Vec<String>; 3] {
    let remote = probe_remote(bucket, name);
    let to = |a: &Path| a.to_string_lossy().into_owned();
    [
        vec!["copyto".to_owned(), to(src), remote.clone()],
        vec!["copyto".to_owned(), remote.clone(), to(back)],
        vec!["deletefile".to_owned(), remote],
    ]
}

/// Writes a small object to `bucket`, reads it back, compares and deletes it. `rclone` runs the
/// arguments; a failure names the step and the bucket, never a credential.
fn probe_bucket(bucket: &str, rclone: &dyn Fn(&[String]) -> Result<()>) -> Result<()> {
    let tmp = tempfile::tempdir().context("cannot make a temporary folder")?;
    // The name of the temporary folder is unique and random.
    let unique = tmp
        .path()
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let name = format!("{}-{unique}", std::process::id());
    let text = format!("siliconcraft storage probe {name}\n");
    let src = tmp.path().join("probe-out");
    let back = tmp.path().join("probe-back");
    std::fs::write(&src, &text).context("cannot write the probe file")?;
    let [put, get, del] = probe_steps(bucket, &name, &src, &back);
    rclone(&put).with_context(|| format!("probe of {bucket}: the write failed"))?;
    // The delete runs even when the read failed, so a probe leaves no object behind.
    let got = rclone(&get).with_context(|| format!("probe of {bucket}: the read failed"));
    let gone = rclone(&del).with_context(|| format!("probe of {bucket}: the delete failed"));
    got?;
    let read = std::fs::read_to_string(&back).context("cannot read the probe file back")?;
    if read != text {
        bail!("probe of {bucket}: the object read back is not the object written");
    }
    gone
}

/// `bench probe`: checks that the buckets take, give back and delete an object, with the
/// credentials of the environment. The nightly runs it with the commands of the commit it
/// measures, before the sweep, so a store that cannot work fails the job in minutes.
///
/// # Errors
/// A missing credential and no `optional`, or a failed probe.
pub fn probe(o: &ProbeOptions) -> Result<()> {
    let Some(r2) = R2::or_notice("bench probe", o.optional, &|n| std::env::var(n).ok())? else {
        return Ok(());
    };
    let buckets: Vec<String> = if o.buckets.is_empty() {
        vec![BUCKET.to_owned()]
    } else {
        o.buckets.clone()
    };
    for b in &buckets {
        probe_bucket(b, &|a| r2.rclone(a))?;
        println!("probe: {b} takes, gives back and deletes an object");
    }
    Ok(())
}

/// The name of the index file to write: none for a copy of chosen designs, else the checked
/// `--index`.
///
/// # Errors
/// A name with a character other than a letter, a digit, `.`, `-` or `_`, or a path.
pub fn index_name(o: &Options) -> Result<Option<String>> {
    if !o.design.is_empty() {
        return Ok(None);
    }
    let ok = !o.index.is_empty()
        && !o.index.starts_with('.')
        && o.index
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !ok {
        bail!(
            "the index name `{}` may hold only letters, digits, `.`, `-` and `_`",
            o.index
        );
    }
    Ok(Some(o.index.clone()))
}

/// Runs the command.
///
/// # Errors
/// No sweep folder, a missing credential, or a failed copy.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let sweeps = sweeps(root, &o.sweep, &o.target)?;
    let stamp = match &o.stamp {
        Some(s) => s.clone(),
        None => default_stamp(&sweeps)?,
    };
    check_stamp(&stamp)?;
    // The name of the index is checked before any file is compressed or copied.
    let index = index_name(o)?;
    let entries = entries(&sweeps, &o.design)?;
    // The compressed copies and the lists live here until the end of the run. The dry run makes
    // them too: the sizes it prints are those of the compressed files.
    let tmp = tempfile::tempdir().context("cannot make a temporary folder")?;
    let stage_dir = tmp.path().join("stage");
    let uploads = stage(&entries, &stage_dir)?;
    if o.dry_run {
        print!("{}", dry_run_text(&stamp, &uploads));
        return Ok(());
    }
    let Some(r2) = R2::or_notice("bench upload", o.optional, &|n| std::env::var(n).ok())? else {
        return Ok(());
    };
    for s in &sweeps {
        let dest = format!("{}{}", prefix(&stamp), s.id);
        if let Some(list) = plain_list(s, &uploads) {
            let list_file = tmp.path().join(format!("{}.files", s.id));
            std::fs::write(&list_file, list).context("cannot write a file list")?;
            let src = s.dir.to_str().context("a sweep path that is not UTF-8")?;
            let list_path = list_file
                .to_str()
                .context("a temporary path that is not UTF-8")?;
            r2.rclone(&rclone_args(src, &dest, Some(list_path)))?;
        }
        let staged = stage_dir.join(&s.id);
        if staged.is_dir() {
            let src = staged
                .to_str()
                .context("a temporary path that is not UTF-8")?;
            r2.rclone(&rclone_args(src, &dest, None))?;
        }
    }
    let Some(index) = index else {
        // A partial copy: only the copy of a whole sweep folder has an index.
        print!("{}", totals(&stamp, &uploads));
        return Ok(());
    };
    // The index goes last: an index lists files that were all uploaded before it.
    let index_dir = tmp.path().join("index");
    std::fs::create_dir_all(&index_dir).context("cannot make a temporary folder")?;
    std::fs::write(index_dir.join(&index), index_text(&uploads)?)
        .with_context(|| format!("cannot write {index}"))?;
    let src = index_dir
        .to_str()
        .context("a temporary path that is not UTF-8")?;
    let dest = prefix(&stamp);
    r2.rclone(&rclone_args(src, dest.trim_end_matches('/'), None))?;
    print!("{}", totals(&stamp, &uploads));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn rows_options(way: Way) -> RowsOptions {
        RowsOptions {
            way,
            sha: "abc123".to_owned(),
            dir: PathBuf::from("/run/x"),
            optional: false,
        }
    }

    #[test]
    fn the_rows_go_to_the_prefix_of_the_commit_and_only_the_two_files_move() {
        let up = rows_args(&rows_options(Way::Up));
        assert_eq!(up[0], "copy");
        assert_eq!(up[1], "/run/x");
        assert!(
            up[2].ends_with(":s3:siliconcraft-ci/nightly/rows/abc123"),
            "{}",
            up[2]
        );
        assert_eq!(
            up[3..],
            ["--include", "sweep-head.json", "--include", "rows.jsonl"]
        );
        let down = rows_args(&rows_options(Way::Down));
        assert_eq!(
            (down[1].as_str(), down[2].as_str()),
            (up[2].as_str(), "/run/x")
        );
    }

    fn tree(root: &Path) {
        let files = [
            (
                "out/corpus/20261114T070000Z-sky130/spi_host.default/step1.log",
                "aaa",
            ),
            (
                "out/corpus/20261114T070000Z-sky130/spi_host.default/out/phases.json",
                "{}",
            ),
            (
                "out/corpus/20261114T070000Z-sky130/spi_host.default/placed.def",
                "DESIGN x ;\n",
            ),
            ("out/corpus/20261114T070000Z-sky130/rows.jsonl", "row\n"),
            ("out/corpus/20261113T070000Z-sky130/old.log", "o"),
            ("out/corpus/notes.txt", "not a sweep"),
            ("out/corpus/20261114T070500Z-elaborate/a.json", "12345"),
        ];
        for (p, text) in files {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
    }

    fn names(s: &[Sweep]) -> Vec<String> {
        s.iter().map(|s| s.id.clone()).collect()
    }

    /// The uploads of the sweep `id` of `tree`, staged in `stage_dir`.
    fn staged(root: &Path, stage_dir: &Path, id: &str) -> Vec<Upload> {
        let s = sweeps(root, &[id.to_owned()], &[]).unwrap();
        stage(&entries(&s, &[]).unwrap(), stage_dir).unwrap()
    }

    #[test]
    fn all_sweep_folders_are_selected_in_order() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &[], &[]).unwrap();
        assert_eq!(
            names(&s),
            [
                "20261113T070000Z-sky130",
                "20261114T070000Z-sky130",
                "20261114T070500Z-elaborate"
            ]
        );
        assert_eq!(default_stamp(&s).unwrap(), "20261113T070000Z");
    }

    #[test]
    fn named_sweeps_are_selected_and_unknown_ones_fail() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &["20261114T070500Z-elaborate".to_owned()], &[]).unwrap();
        assert_eq!(names(&s), ["20261114T070500Z-elaborate"]);
        let e = sweeps(d.path(), &["20261114T999999Z-x".to_owned()], &[]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "no sweep folder 20261114T999999Z-x below out/corpus/"
        );
        let none = sweeps(&d.path().join("nothing"), &[], &[]).unwrap_err();
        assert_eq!(none.to_string(), "no sweep folder below out/corpus/");
    }

    /// The sweep folders `ids` below `out/corpus/`, empty.
    fn sweep_folders(root: &Path, ids: &[&str]) {
        for id in ids {
            std::fs::create_dir_all(root.join("out/corpus").join(id)).unwrap();
        }
    }

    #[test]
    fn the_target_filter_selects_by_the_part_after_the_stamp() {
        let d = tempfile::tempdir().unwrap();
        sweep_folders(
            d.path(),
            &[
                "20261114T070000Z-sc-pnr-sky130",
                "20261114T071000Z-sc-pnr-asap7",
                "20261114T072000Z-sc-pnr2-sky130",
                "20261114T073000Z-sc-synth-sky130",
                "20261114T074000Z-sc-pnr",
                "20261114T075000Z-xsc-pnr-sky130",
            ],
        );
        let sel = |ids: &[&str], targets: &[&str]| -> Result<Vec<String>> {
            let ids: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
            let targets: Vec<String> = targets.iter().map(|s| (*s).to_owned()).collect();
            Ok(names(&sweeps(d.path(), &ids, &targets)?))
        };
        // The target `sc-pnr` is `sc-pnr` and `sc-pnr-<kit>`, no other name that starts with it.
        assert_eq!(
            sel(&[], &["sc-pnr"]).unwrap(),
            [
                "20261114T070000Z-sc-pnr-sky130",
                "20261114T071000Z-sc-pnr-asap7",
                "20261114T074000Z-sc-pnr",
            ]
            .map(str::to_owned)
        );
        // A whole target with its kit, and two targets.
        assert_eq!(
            sel(&[], &["sc-synth-sky130"]).unwrap(),
            ["20261114T073000Z-sc-synth-sky130"]
        );
        assert_eq!(sel(&[], &["sc-pnr2", "sc-synth"]).unwrap().len(), 2);
        // Without a filter every sweep, with `--sweep` both must hold.
        assert_eq!(sel(&[], &[]).unwrap().len(), 6);
        assert_eq!(
            sel(&["20261114T073000Z-sc-synth-sky130"], &["sc-pnr"])
                .unwrap_err()
                .to_string(),
            "no sweep folder of the target sc-pnr below out/corpus/"
        );
        assert_eq!(
            sel(&["20261114T071000Z-sc-pnr-asap7"], &["sc-pnr"]).unwrap(),
            ["20261114T071000Z-sc-pnr-asap7"]
        );
        // A target that no sweep has is an error that names it.
        assert_eq!(
            sel(&[], &["sc-cts"]).unwrap_err().to_string(),
            "no sweep folder of the target sc-cts below out/corpus/"
        );
    }

    #[test]
    fn keys_mirror_the_corpus_folder_and_text_files_get_the_zst_suffix() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let t = tempfile::tempdir().unwrap();
        let u = staged(d.path(), t.path(), "20261114T070000Z-sky130");
        let got: Vec<(String, u64, bool)> = u
            .iter()
            .map(|u| {
                (
                    key("20261114T070000Z", u),
                    u.original_bytes,
                    u.path.ends_with(ZSTD_SUFFIX),
                )
            })
            .collect();
        let p = "nightly/20261114T070000Z/20261114T070000Z-sky130";
        assert_eq!(
            got,
            [
                (format!("{p}/rows.jsonl"), 4, false),
                (format!("{p}/spi_host.default/out/phases.json.zst"), 2, true),
                (format!("{p}/spi_host.default/placed.def"), 11, false),
                (format!("{p}/spi_host.default/step1.log.zst"), 3, true),
            ]
        );
    }

    #[test]
    fn a_compressed_file_decompresses_to_the_original_bytes() {
        let d = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..300_000u32)
            .flat_map(|i| format!("line {i} of a log\n").into_bytes())
            .collect();
        let f = d
            .path()
            .join("out/corpus/20261114T070000Z-sky130/v/big.log");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, &big).unwrap();
        let t = tempfile::tempdir().unwrap();
        let u = staged(d.path(), t.path(), "20261114T070000Z-sky130");
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].path, "20261114T070000Z-sky130/v/big.log.zst");
        assert_eq!(u[0].original_bytes, big.len() as u64);
        let packed = std::fs::read(&u[0].abs).unwrap();
        assert_eq!(u[0].bytes, packed.len() as u64);
        assert!(packed.len() < big.len() / 4, "{}", packed.len());
        assert_eq!(zstd::stream::decode_all(&packed[..]).unwrap(), big);
    }

    #[test]
    fn index_lines_have_the_uploaded_and_the_original_bytes() {
        assert_eq!(
            index_line("s/a.log.zst", 9, "ab12", 30),
            "s/a.log.zst\t9\tab12\t30\n"
        );
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let t = tempfile::tempdir().unwrap();
        let u = staged(d.path(), t.path(), "20261114T070000Z-sky130");
        let packed = std::fs::read(&u[3].abs).unwrap();
        let sha: String = Sha256::digest(&packed)
            .iter()
            .fold(String::new(), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            });
        let p = "20261114T070000Z-sky130";
        let text = index_text(&u).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        // A file that is not compressed: its own bytes and hash, twice the same size.
        assert_eq!(
            lines[2],
            format!(
                "{p}/spi_host.default/placed.def\t11\t{}\t11",
                "727aa11878a5dd07eaf3d52917f88f97b3c81678b8ccb0d48eb6d92300560816"
            )
        );
        // A compressed one: the bytes and hash of the `.zst`, the size of the log.
        assert_eq!(
            lines[3],
            format!(
                "{p}/spi_host.default/step1.log.zst\t{}\t{sha}\t3",
                packed.len()
            )
        );
    }

    #[test]
    fn dry_run_prints_keys_both_sizes_and_totals() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let t = tempfile::tempdir().unwrap();
        let u = staged(d.path(), t.path(), "20261114T070000Z-sky130");
        let (phases, step) = (u[1].bytes, u[3].bytes);
        let base = "nightly/20261114T070000Z/20261114T070000Z-sky130";
        let total = 4 + phases + 11 + step;
        assert_eq!(
            dry_run_text("20261114T070000Z", &u),
            format!(
                "{base}/rows.jsonl\t4\t4\n{base}/spi_host.default/out/phases.json.zst\t{phases}\t2\n\
                 {base}/spi_host.default/placed.def\t11\t11\n{base}/spi_host.default/step1.log.zst\t{step}\t3\n\
                 prefix: s3://siliconcraft-ci/nightly/20261114T070000Z/\nfiles: 4\nbytes: {total}\noriginal bytes: 20\n"
            )
        );
    }

    #[test]
    fn the_plain_files_of_a_sweep_are_listed_relative_to_its_folder() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let t = tempfile::tempdir().unwrap();
        let id = "20261114T070000Z-sky130";
        let u = staged(d.path(), t.path(), id);
        let s = sweeps(d.path(), &[id.to_owned()], &[]).unwrap();
        assert_eq!(
            plain_list(&s[0], &u).unwrap(),
            "spi_host.default/placed.def\n"
        );
        // A sweep with text files only has no plain files.
        let id = "20261114T070500Z-elaborate";
        let u = staged(d.path(), t.path(), id);
        let s = sweeps(d.path(), &[id.to_owned()], &[]).unwrap();
        assert_eq!(plain_list(&s[0], &u), None);
    }

    #[test]
    fn a_stamp_must_be_a_plain_name() {
        assert!(check_stamp("20261114T070000Z").is_ok());
        assert_eq!(
            check_stamp("a/b").unwrap_err().to_string(),
            "the stamp `a/b` may hold only letters, digits, `-` and `_`"
        );
    }

    #[test]
    fn rclone_gets_the_private_bucket_and_the_bounds() {
        let a = rclone_args("/x/out", "nightly/S/sw", None);
        assert_eq!(
            a,
            [
                "copy",
                "/x/out",
                ":s3:siliconcraft-ci/nightly/S/sw",
                "--transfers",
                "4",
                "--s3-chunk-size",
                "16Mi",
                "--s3-upload-concurrency",
                "4",
                "--checksum",
                "--stats-one-line",
                "--stats",
                "60s"
            ]
        );
        let b = rclone_args("/x/out", "p", Some("/t/list"));
        assert_eq!(b[b.len() - 2..], ["--files-from", "/t/list"]);
    }

    fn options(design: &[&str], index: &str) -> Options {
        Options {
            sweep: Vec::new(),
            target: Vec::new(),
            design: design.iter().map(|s| (*s).to_owned()).collect(),
            index: index.to_owned(),
            stamp: None,
            dry_run: true,
            optional: false,
        }
    }

    #[test]
    fn only_a_copy_of_whole_sweeps_writes_an_index_and_its_name_is_checked() {
        assert_eq!(
            index_name(&options(&[], "index.tsv")).unwrap().as_deref(),
            Some("index.tsv")
        );
        assert_eq!(
            index_name(&options(&[], "index-12-1-2.tsv"))
                .unwrap()
                .as_deref(),
            Some("index-12-1-2.tsv")
        );
        assert_eq!(
            index_name(&options(&["a.default"], "index.tsv")).unwrap(),
            None
        );
        for bad in ["", "../x", "a/b", ".hidden", "a b"] {
            assert!(index_name(&options(&[], bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_of_the_sweep_folder_is_sent_from_a_copy_and_not_from_the_live_file() {
        let d = tempfile::tempdir().unwrap();
        let sw = "20261114T070000Z-sc-pnr-sky130";
        let f = d.path().join("out/corpus").join(sw);
        std::fs::create_dir_all(f.join("a.default")).unwrap();
        std::fs::write(f.join("rows.jsonl"), "row\n").unwrap();
        std::fs::write(f.join("a.default/placed.def"), "DESIGN x ;\n").unwrap();
        let s = sweeps(d.path(), &[], &["sc-pnr".to_owned()]).unwrap();
        let stage_dir = d.path().join("stage");
        let up = stage(&entries(&s, &[]).unwrap(), &stage_dir).unwrap();
        let rows = up.iter().find(|u| u.path.ends_with("/rows.jsonl")).unwrap();
        assert!(rows.abs.starts_with(&stage_dir), "{:?}", rows.abs);
        // The file grows after the copy: the copy and its index line stay as they were.
        std::fs::write(f.join("rows.jsonl"), "row\nrow2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&rows.abs).unwrap(), "row\n");
        assert_eq!(rows.bytes, 4);
        // A file inside a design folder is not copied; the list of plain files names it, and
        // not the staged rows file.
        let def = up.iter().find(|u| u.path.ends_with("placed.def")).unwrap();
        assert!(!def.abs.starts_with(&stage_dir));
        let list = plain_list(&s[0], &up).unwrap();
        assert_eq!(list, "a.default/placed.def\n");
    }

    #[test]
    fn a_design_selection_takes_its_folder_and_the_files_of_the_sweep_only() {
        let d = tempfile::tempdir().unwrap();
        let sw = "20261114T070000Z-sc-pnr-sky130";
        for f in [
            "pnr.log",
            "rows.jsonl",
            "a.default/run-x/x.log",
            "a.default/run-y/checkpoints/y.sckpt",
            "b.default/run-x/x.log",
            "ab.default/run-x/x.log",
        ] {
            let p = d.path().join("out/corpus").join(sw).join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "t").unwrap();
        }
        let s = sweeps(d.path(), &[], &["sc-pnr".to_owned()]).unwrap();
        let paths = |designs: &[&str]| -> Vec<String> {
            let designs: Vec<String> = designs.iter().map(|s| (*s).to_owned()).collect();
            entries(&s, &designs)
                .unwrap()
                .into_iter()
                .map(|e| e.path.replace(sw, "S"))
                .collect()
        };
        assert_eq!(
            paths(&["a.default"]),
            [
                "S/a.default/run-x/x.log",
                "S/a.default/run-y/checkpoints/y.sckpt",
                "S/pnr.log",
                "S/rows.jsonl"
            ]
        );
        // A name that only starts like another design does not match it; a missing design is
        // a note and the sweep files still go.
        assert_eq!(paths(&["nope"]), ["S/pnr.log", "S/rows.jsonl"]);
        assert_eq!(paths(&[]).len(), 6);
    }

    #[test]
    fn the_keys_of_a_partial_copy_are_those_of_the_whole_run() {
        let d = tempfile::tempdir().unwrap();
        let sw = "20261114T070000Z-sc-pnr-sky130";
        let p = d.path().join("out/corpus").join(sw);
        std::fs::create_dir_all(p.join("a.default")).unwrap();
        std::fs::write(p.join("a.default/s.log"), "t").unwrap();
        std::fs::write(p.join("pnr.log"), "t").unwrap();
        let s = sweeps(d.path(), &[], &["sc-pnr".to_owned()]).unwrap();
        let stage_dir = d.path().join("stage");
        let keys = |designs: &[String]| -> Vec<String> {
            let up = stage(&entries(&s, designs).unwrap(), &stage_dir).unwrap();
            let stamp = default_stamp(&s).unwrap();
            up.iter().map(|u| key(&stamp, u)).collect()
        };
        let all = keys(&[]);
        let part = keys(&["a.default".to_owned()]);
        assert_eq!(all, part);
        assert_eq!(
            part[0],
            format!("nightly/20261114T070000Z/{sw}/a.default/s.log.zst")
        );
    }

    /// A store in memory behind the arguments of `rclone` (`copyto` and `deletefile`). `fail_on`
    /// is the step that fails: `put`, `get` or `delete`.
    struct Fake {
        objects: std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>,
        fail_on: Option<&'static str>,
        corrupt: bool,
    }

    impl Fake {
        fn new(fail_on: Option<&'static str>, corrupt: bool) -> Fake {
            Fake {
                objects: std::cell::RefCell::default(),
                fail_on,
                corrupt,
            }
        }
        fn run(&self, a: &[String]) -> Result<()> {
            let step = match a[0].as_str() {
                "copyto" if a[2].starts_with(":s3:") => "put",
                "copyto" => "get",
                _ => "delete",
            };
            if self.fail_on == Some(step) {
                bail!("rclone failed: exit status: 1");
            }
            let mut o = self.objects.borrow_mut();
            match step {
                "put" => {
                    o.insert(a[2].clone(), std::fs::read(&a[1])?);
                }
                "get" => {
                    let mut b = o.get(&a[1]).cloned().context("no such object")?;
                    if self.corrupt {
                        b.push(b'x');
                    }
                    std::fs::write(&a[2], b)?;
                }
                _ => {
                    o.remove(&a[1]).context("no such object")?;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn a_working_store_passes_the_probe_and_keeps_no_object() {
        let f = Fake::new(None, false);
        probe_bucket("bk", &|a| f.run(a)).unwrap();
        assert!(f.objects.borrow().is_empty());
    }

    #[test]
    fn a_store_that_cannot_write_read_or_delete_fails_the_probe_with_the_step() {
        for (step, what) in [
            ("put", "the write failed"),
            ("get", "the read failed"),
            ("delete", "the delete failed"),
        ] {
            let f = Fake::new(Some(step), false);
            let e = format!("{:#}", probe_bucket("bk", &|a| f.run(a)).unwrap_err());
            assert!(e.contains("probe of bk") && e.contains(what), "{e}");
        }
    }

    #[test]
    fn an_object_that_comes_back_different_fails_the_probe_and_is_still_deleted() {
        let f = Fake::new(None, true);
        let e = format!("{:#}", probe_bucket("bk", &|a| f.run(a)).unwrap_err());
        assert!(e.contains("is not the object written"), "{e}");
        assert!(f.objects.borrow().is_empty());
    }

    #[test]
    fn the_probe_without_the_secrets_is_a_notice_only_with_optional() {
        // The test environment has no R2 variables.
        if std::env::var_os("R2_ACCESS_KEY_ID").is_some() {
            return;
        }
        let opt = |optional| ProbeOptions {
            buckets: vec![],
            optional,
        };
        assert!(probe(&opt(true)).is_ok());
        assert!(probe(&opt(false)).is_err());
    }
}
