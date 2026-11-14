//! `cargo xtask bench upload`: copy the run folders of the sweeps to S3 (Garage on the NAS).
//!
//! The folders below `out/corpus/<corpus>/<sweep>/` (logs, `*.output.json`, `phases.json`,
//! netlists, DEFs, checkpoints) go to `s3://siliconcraft/ci/nightly/<stamp>/<corpus>/<sweep>/...`,
//! with an `index.tsv` of path, bytes and SHA-256 next to them. The copy is done by `rclone`
//! (multipart, streaming; memory is bounded by transfers times concurrency times chunk size, not
//! by file size); this module picks the folders, builds the keys and the index and runs the
//! process. It uses no platform crate.

use std::fmt::Write as _;
use std::io::Read as _;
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

#[derive(Args)]
pub struct Options {
    /// A sweep id (`<UTC stamp>-<target>`, the folder name below `out/corpus/<corpus>/`);
    /// repeatable. Default: every sweep folder below `out/corpus/*/`.
    #[arg(long = "sweep", value_name = "ID")]
    pub sweep: Vec<String>,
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
    pub corpus: String,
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

/// The sweep folders to upload: those named by `ids`, or all of them, sorted by corpus and id.
///
/// # Errors
/// A named sweep that has no folder, or no sweep folder at all.
pub fn sweeps(root: &Path, ids: &[String]) -> Result<Vec<Sweep>> {
    let mut all = Vec::new();
    for (corpus, cdir) in children(&root.join("out/corpus"))? {
        for (id, dir) in children(&cdir)? {
            if is_sweep_id(&id) && dir.is_dir() {
                all.push(Sweep {
                    corpus: corpus.clone(),
                    id,
                    dir,
                });
            }
        }
    }
    for id in ids {
        if !all.iter().any(|s| &s.id == id) {
            bail!("no sweep folder {id} below out/corpus/*/");
        }
    }
    if !ids.is_empty() {
        all.retain(|s| ids.contains(&s.id));
    }
    if all.is_empty() {
        bail!("no sweep folder below out/corpus/*/");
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
        walk(&s.dir, &format!("{}/{}", s.corpus, s.id), &mut out)?;
    }
    Ok(out)
}

/// The key prefix of a run, with the trailing slash.
fn prefix(stamp: &str) -> String {
    format!("{ROOT_PREFIX}{stamp}/")
}

/// The object key of a file.
#[must_use]
pub fn key(stamp: &str, e: &Entry) -> String {
    format!("{}{}", prefix(stamp), e.path)
}

/// One line of `index.tsv`.
#[must_use]
pub fn index_line(path: &str, bytes: u64, sha256: &str) -> String {
    format!("{path}\t{bytes}\t{sha256}\n")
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

/// The text of `index.tsv`: path, bytes and SHA-256 of every file, streamed from disk.
///
/// # Errors
/// A file that cannot be read.
pub fn index_text(entries: &[Entry]) -> Result<String> {
    let mut text = String::new();
    for e in entries {
        text.push_str(&index_line(&e.path, e.bytes, &sha256_file(&e.abs)?));
    }
    Ok(text)
}

fn totals(stamp: &str, entries: &[Entry]) -> String {
    let bytes: u64 = entries.iter().map(|e| e.bytes).sum();
    format!(
        "prefix: s3://{BUCKET}/{}\nfiles: {}\nbytes: {bytes}\n",
        prefix(stamp),
        entries.len()
    )
}

/// The `--dry-run` output: key and size per file, then the totals.
#[must_use]
pub fn dry_run_text(stamp: &str, entries: &[Entry]) -> String {
    let mut text = String::new();
    for e in entries {
        let _ = writeln!(text, "{}\t{}", key(stamp, e), e.bytes);
    }
    text + &totals(stamp, entries)
}

/// The `rclone` remote of the bucket: a connection string, so no config file is needed. The
/// credentials come in the environment (`RCLONE_S3_*`), never in the arguments.
fn remote(endpoint: &str) -> String {
    format!(
        ":s3,provider=Other,endpoint='{endpoint}',region=garage,force_path_style=true,no_check_bucket=true:{BUCKET}"
    )
}

/// The arguments of `rclone copy <src> <bucket>/<dest>`; `dest` is a key prefix.
#[must_use]
pub fn rclone_args(src: &str, dest: &str, endpoint: &str) -> Vec<String> {
    [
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
    .to_vec()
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

/// Runs the command.
///
/// # Errors
/// No sweep folder, a missing credential, or a failed copy.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let sweeps = sweeps(root, &o.sweep)?;
    let stamp = match &o.stamp {
        Some(s) => s.clone(),
        None => default_stamp(&sweeps)?,
    };
    check_stamp(&stamp)?;
    let entries = entries(&sweeps)?;
    if o.dry_run {
        print!("{}", dry_run_text(&stamp, &entries));
        return Ok(());
    }
    let key_id = credential("NAS_S3_ACCESS_KEY_ID")?;
    let secret_key = credential("NAS_S3_SECRET_ACCESS_KEY")?;
    for s in &sweeps {
        let dest = format!("{}{}/{}", prefix(&stamp), s.corpus, s.id);
        let src = s.dir.to_str().context("a sweep path that is not UTF-8")?;
        rclone(
            &rclone_args(src, &dest, &o.endpoint),
            &key_id,
            &secret_key,
            o.proxy.as_deref(),
        )?;
    }
    // The index goes last: a run with an index.tsv was uploaded completely.
    let dir = tempfile::tempdir().context("cannot make a temporary folder")?;
    std::fs::write(dir.path().join("index.tsv"), index_text(&entries)?)
        .context("cannot write index.tsv")?;
    let src = dir
        .path()
        .to_str()
        .context("a temporary path that is not UTF-8")?;
    let dest = prefix(&stamp);
    rclone(
        &rclone_args(src, dest.trim_end_matches('/'), &o.endpoint),
        &key_id,
        &secret_key,
        o.proxy.as_deref(),
    )?;
    print!("{}", totals(&stamp, &entries));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path) {
        let files = [
            (
                "out/corpus/pulp/20261114T070000Z-sky130/spi_host.default/step1.log",
                "aaa",
            ),
            (
                "out/corpus/pulp/20261114T070000Z-sky130/spi_host.default/out/phases.json",
                "{}",
            ),
            (
                "out/corpus/pulp/20261114T070000Z-sky130/rows.jsonl",
                "row\n",
            ),
            ("out/corpus/pulp/20261113T070000Z-sky130/old.log", "o"),
            ("out/corpus/pulp/notes.txt", "not a sweep"),
            (
                "out/corpus/rtl-bench/20261114T070500Z-elaborate/a.json",
                "12345",
            ),
        ];
        for (p, text) in files {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
    }

    fn names(s: &[Sweep]) -> Vec<String> {
        s.iter().map(|s| format!("{}/{}", s.corpus, s.id)).collect()
    }

    #[test]
    fn all_sweep_folders_are_selected_in_order() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &[]).unwrap();
        assert_eq!(
            names(&s),
            [
                "pulp/20261113T070000Z-sky130",
                "pulp/20261114T070000Z-sky130",
                "rtl-bench/20261114T070500Z-elaborate"
            ]
        );
        assert_eq!(default_stamp(&s).unwrap(), "20261113T070000Z");
    }

    #[test]
    fn named_sweeps_are_selected_and_unknown_ones_fail() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &["20261114T070500Z-elaborate".to_owned()]).unwrap();
        assert_eq!(names(&s), ["rtl-bench/20261114T070500Z-elaborate"]);
        let e = sweeps(d.path(), &["20261114T999999Z-x".to_owned()]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "no sweep folder 20261114T999999Z-x below out/corpus/*/"
        );
        let none = sweeps(&d.path().join("nothing"), &[]).unwrap_err();
        assert_eq!(none.to_string(), "no sweep folder below out/corpus/*/");
    }

    #[test]
    fn keys_mirror_the_corpus_folder() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &["20261114T070000Z-sky130".to_owned()]).unwrap();
        let e = entries(&s).unwrap();
        let got: Vec<(String, u64)> = e
            .iter()
            .map(|e| (key("20261114T070000Z", e), e.bytes))
            .collect();
        let p = "ci/nightly/20261114T070000Z/pulp/20261114T070000Z-sky130";
        assert_eq!(
            got,
            [
                (format!("{p}/rows.jsonl"), 4),
                (format!("{p}/spi_host.default/out/phases.json"), 2),
                (format!("{p}/spi_host.default/step1.log"), 3),
            ]
        );
    }

    #[test]
    fn index_lines_are_tab_separated() {
        assert_eq!(
            index_line("pulp/s/a.log", 3, "ab12"),
            "pulp/s/a.log\t3\tab12\n"
        );
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &["20261114T070500Z-elaborate".to_owned()]).unwrap();
        let e = entries(&s).unwrap();
        assert_eq!(
            index_text(&e).unwrap(),
            "rtl-bench/20261114T070500Z-elaborate/a.json\t5\t5994471abb01112afcc18159f6cc74b4f511b99806da59b3caf5a9c173cacfc5\n"
        );
    }

    #[test]
    fn dry_run_prints_keys_sizes_and_totals() {
        let d = tempfile::tempdir().unwrap();
        tree(d.path());
        let s = sweeps(d.path(), &["20261114T070000Z-sky130".to_owned()]).unwrap();
        let e = entries(&s).unwrap();
        let p = "ci/nightly/20261114T070000Z/pulp/20261114T070000Z-sky130";
        assert_eq!(
            dry_run_text("20261114T070000Z", &e),
            format!(
                "{p}/rows.jsonl\t4\n{p}/spi_host.default/out/phases.json\t2\n{p}/spi_host.default/step1.log\t3\n\
                 prefix: s3://siliconcraft/ci/nightly/20261114T070000Z/\nfiles: 3\nbytes: 9\n"
            )
        );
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
        let a = rclone_args("/x/out", "ci/nightly/S/pulp/sw", "http://nas:3900");
        assert_eq!(
            a,
            [
                "copy",
                "/x/out",
                ":s3,provider=Other,endpoint='http://nas:3900',region=garage,force_path_style=true,no_check_bucket=true:siliconcraft/ci/nightly/S/pulp/sw",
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
    }
}
