//! `cargo xtask bench upload`: copy the run folders of the sweeps to S3 (Garage on the NAS).
//!
//! The folders below `out/corpus/<sweep>/` (all sweeps, the named ones, or the ones of a
//! `--target`) (logs, `*.output.json`, `phases.json`,
//! netlists, DEFs, checkpoints) go to `s3://siliconcraft/ci/nightly/<stamp>/<sweep>/...`,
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
use std::io::{BufReader, BufWriter, Read as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Args;
use sha2::{Digest, Sha256};

/// The bucket.
const BUCKET: &str = "siliconcraft";
/// The key prefix of the nightly runs; the bucket expires `ci/` after 30 days.
const ROOT_PREFIX: &str = "ci/nightly/";
/// The endpoint when `--endpoint` is not given.
const ENDPOINT: &str = "http://nas:3900";
/// Files copied at the same time.
const TRANSFERS: &str = "4";
/// The size of one part of a multipart upload.
const CHUNK: &str = "16Mi";
/// Parts in flight per file. Memory is at most `4 * 4 * 16 MiB` plus buffers.
const CONCURRENCY: &str = "4";
/// The suffixes of the files that are compressed before the upload.
const TEXT_SUFFIXES: [&str; 2] = [".log", ".json"];
/// The suffix of a compressed file.
const ZSTD_SUFFIX: &str = ".zst";
/// The zstd level: the default of the library, about 3 to 4 times smaller on a log at a speed
/// far above the disk.
const ZSTD_LEVEL: i32 = 3;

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
    /// The name of the run below `ci/nightly/`. Default: the oldest UTC stamp of the selected
    /// sweeps.
    #[arg(long, value_name = "STAMP")]
    pub stamp: Option<String>,
    /// The S3 endpoint (plain HTTP is fine, the upload goes over Tailscale). `rclone` honours
    /// `HTTP_PROXY`.
    #[arg(long, default_value = ENDPOINT)]
    pub endpoint: String,
    /// Print the keys and sizes and upload nothing; no credentials are needed.
    #[arg(long)]
    pub dry_run: bool,
    /// An HTTP proxy for rclone only (the userspace Tailscale node of the nightly), so that no
    /// other program of the step goes through it.
    #[arg(long, value_name = "URL")]
    pub proxy: Option<String>,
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
    pub compressed: bool,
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

/// Every regular file below the sweeps, in path order.
///
/// # Errors
/// A folder that cannot be read.
pub fn entries(sweeps: &[Sweep]) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for s in sweeps {
        walk(&s.dir, &s.id.clone(), &mut out)?;
    }
    Ok(out)
}

/// Whether a file is compressed before the upload: a `.log` or a `.json` file.
fn is_text(path: &str) -> bool {
    TEXT_SUFFIXES.iter().any(|s| path.ends_with(s))
}

/// Writes `abs` compressed with zstd to `out`, streamed: memory is the buffers of the codec,
/// whatever the size of the file.
fn compress(abs: &Path, out: &Path) -> Result<()> {
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("cannot make the folder {}", dir.display()))?;
    }
    let src = std::fs::File::open(abs).with_context(|| format!("cannot open {}", abs.display()))?;
    let dst =
        std::fs::File::create(out).with_context(|| format!("cannot write {}", out.display()))?;
    let mut w = BufWriter::new(dst);
    zstd::stream::copy_encode(BufReader::new(src), &mut w, ZSTD_LEVEL)
        .with_context(|| format!("cannot compress {}", abs.display()))?;
    w.into_inner()
        .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", out.display()))?
        .sync_all()
        .with_context(|| format!("cannot write {}", out.display()))?;
    Ok(())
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
                compressed: true,
            });
        } else {
            out.push(Upload {
                path: e.path.clone(),
                abs: e.abs.clone(),
                bytes: e.bytes,
                original_bytes: e.bytes,
                compressed: false,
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

fn sha256_file(path: &Path) -> Result<String> {
    let mut f =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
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
/// credentials come in the environment (`RCLONE_S3_*`), never in the arguments.
fn remote(endpoint: &str) -> String {
    format!(
        ":s3,provider=Other,endpoint='{endpoint}',region=garage,force_path_style=true,no_check_bucket=true:{BUCKET}"
    )
}

/// The arguments of `rclone copy <src> <bucket>/<dest>`; `dest` is a key prefix. With
/// `files_from` only the files named in that list (one path relative to `src` per line) are
/// copied.
#[must_use]
pub fn rclone_args(src: &str, dest: &str, endpoint: &str, files_from: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "copy",
        src,
        &format!("{}/{dest}", remote(endpoint)),
        "--transfers",
        TRANSFERS,
        "--s3-chunk-size",
        CHUNK,
        "--s3-upload-concurrency",
        CONCURRENCY,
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

fn rclone(args: &[String], key_id: &str, secret_key: &str, proxy: Option<&str>) -> Result<()> {
    let mut cmd = Command::new("rclone");
    cmd.args(args)
        .env("RCLONE_S3_ACCESS_KEY_ID", key_id)
        .env("RCLONE_S3_SECRET_ACCESS_KEY", secret_key);
    if let Some(p) = proxy {
        cmd.env("HTTP_PROXY", p).env("HTTPS_PROXY", p);
    }
    let status = cmd
        .status()
        .context("cannot run rclone (it comes from `nix develop .#nightly`)")?;
    if !status.success() {
        bail!("rclone failed: {status}");
    }
    Ok(())
}

fn credential(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => bail!("{name} is not set"),
    }
}

/// The plain files of a sweep, as the list `rclone --files-from` reads: paths relative to the
/// sweep folder, one per line. `None` when the sweep has none.
fn plain_list(s: &Sweep, uploads: &[Upload]) -> Option<String> {
    let head = format!("{}/", s.id);
    let list: String = uploads
        .iter()
        .filter(|u| !u.compressed)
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
    /// The S3 endpoint.
    #[arg(long, default_value = ENDPOINT)]
    pub endpoint: String,
    /// An HTTP proxy for rclone only.
    #[arg(long, value_name = "URL")]
    pub proxy: Option<String>,
}

/// The arguments of the copy of `bench rows`: the two files of the run folder, without the rest
/// of it, to or from the key prefix of the commit.
#[must_use]
pub fn rows_args(o: &RowsOptions) -> Vec<String> {
    let local = o.dir.to_string_lossy().into_owned();
    let remote = format!("{}/{}", remote(&o.endpoint), rows_prefix(&o.sha));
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
    let key_id = credential("NAS_S3_ACCESS_KEY_ID")?;
    let secret_key = credential("NAS_S3_SECRET_ACCESS_KEY")?;
    if o.way == Way::Down {
        std::fs::create_dir_all(&o.dir).context("cannot make the run folder")?;
    }
    match rclone(&rows_args(o), &key_id, &secret_key, o.proxy.as_deref()) {
        // `rclone copy` of a prefix with no object is "directory not found" (exit code 3): the
        // first attempt of a sweep has nothing to take.
        Err(e) if o.way == Way::Down && format!("{e}").contains("exit status: 3") => {
            println!("no rows in the bucket for {}", o.sha);
            Ok(())
        }
        r => r,
    }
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
    let entries = entries(&sweeps)?;
    // The compressed copies and the lists live here until the end of the run. The dry run makes
    // them too: the sizes it prints are those of the compressed files.
    let tmp = tempfile::tempdir().context("cannot make a temporary folder")?;
    let stage_dir = tmp.path().join("stage");
    let uploads = stage(&entries, &stage_dir)?;
    if o.dry_run {
        print!("{}", dry_run_text(&stamp, &uploads));
        return Ok(());
    }
    let key_id = credential("NAS_S3_ACCESS_KEY_ID")?;
    let secret_key = credential("NAS_S3_SECRET_ACCESS_KEY")?;
    let proxy = o.proxy.as_deref();
    for s in &sweeps {
        let dest = format!("{}{}", prefix(&stamp), s.id);
        if let Some(list) = plain_list(s, &uploads) {
            let list_file = tmp.path().join(format!("{}.files", s.id));
            std::fs::write(&list_file, list).context("cannot write a file list")?;
            let src = s.dir.to_str().context("a sweep path that is not UTF-8")?;
            let list_path = list_file
                .to_str()
                .context("a temporary path that is not UTF-8")?;
            rclone(
                &rclone_args(src, &dest, &o.endpoint, Some(list_path)),
                &key_id,
                &secret_key,
                proxy,
            )?;
        }
        let staged = stage_dir.join(&s.id);
        if staged.is_dir() {
            let src = staged
                .to_str()
                .context("a temporary path that is not UTF-8")?;
            rclone(
                &rclone_args(src, &dest, &o.endpoint, None),
                &key_id,
                &secret_key,
                proxy,
            )?;
        }
    }
    // The index goes last: a run with an index.tsv was uploaded completely.
    let index_dir = tmp.path().join("index");
    std::fs::create_dir_all(&index_dir).context("cannot make a temporary folder")?;
    std::fs::write(index_dir.join("index.tsv"), index_text(&uploads)?)
        .context("cannot write index.tsv")?;
    let src = index_dir
        .to_str()
        .context("a temporary path that is not UTF-8")?;
    let dest = prefix(&stamp);
    rclone(
        &rclone_args(src, dest.trim_end_matches('/'), &o.endpoint, None),
        &key_id,
        &secret_key,
        proxy,
    )?;
    print!("{}", totals(&stamp, &uploads));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_options(way: Way) -> RowsOptions {
        RowsOptions {
            way,
            sha: "abc123".to_owned(),
            dir: PathBuf::from("/run/x"),
            endpoint: "http://nas:3900".to_owned(),
            proxy: None,
        }
    }

    #[test]
    fn the_rows_go_to_the_prefix_of_the_commit_and_only_the_two_files_move() {
        let up = rows_args(&rows_options(Way::Up));
        assert_eq!(up[0], "copy");
        assert_eq!(up[1], "/run/x");
        assert!(
            up[2].ends_with(":siliconcraft/ci/nightly/rows/abc123"),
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
        stage(&entries(&s).unwrap(), stage_dir).unwrap()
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
            .map(|u| (key("20261114T070000Z", u), u.original_bytes, u.compressed))
            .collect();
        let p = "ci/nightly/20261114T070000Z/20261114T070000Z-sky130";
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
        let base = "ci/nightly/20261114T070000Z/20261114T070000Z-sky130";
        let total = 4 + phases + 11 + step;
        assert_eq!(
            dry_run_text("20261114T070000Z", &u),
            format!(
                "{base}/rows.jsonl\t4\t4\n{base}/spi_host.default/out/phases.json.zst\t{phases}\t2\n\
                 {base}/spi_host.default/placed.def\t11\t11\n{base}/spi_host.default/step1.log.zst\t{step}\t3\n\
                 prefix: s3://siliconcraft/ci/nightly/20261114T070000Z/\nfiles: 4\nbytes: {total}\noriginal bytes: 20\n"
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
            "rows.jsonl\nspi_host.default/placed.def\n"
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
    fn rclone_gets_the_endpoint_and_the_bounds() {
        let a = rclone_args("/x/out", "ci/nightly/S/sw", "http://nas:3900", None);
        assert_eq!(
            a,
            [
                "copy",
                "/x/out",
                ":s3,provider=Other,endpoint='http://nas:3900',region=garage,force_path_style=true,no_check_bucket=true:siliconcraft/ci/nightly/S/sw",
                "--transfers",
                "4",
                "--s3-chunk-size",
                "16Mi",
                "--s3-upload-concurrency",
                "4",
                "--stats-one-line",
                "--stats",
                "60s"
            ]
        );
        let b = rclone_args("/x/out", "p", "http://nas:3900", Some("/t/list"));
        assert_eq!(b[b.len() - 2..], ["--files-from", "/t/list"]);
    }
}
