//! `bench corpus identity`: the byte identity check and the cost record of the flows.
//!
//! A change that must not change a result (a refactor, the removal of dead code) is proved by
//! running the points below before and after it and comparing what each step wrote:
//!
//! - the checkpoint of every step: the digest of its manifest without the tool version and the
//!   input chain hash (the section sizes, the chunk hashes, the high-water marks, the facts);
//!   the alias file of a query step as bytes;
//! - `events.jsonl` of the step, line by line, without the fields of [`EXCLUDED_EVENT_FIELDS`];
//! - `metrics.parquet` of the step, without the metrics [`excluded_metric`] names;
//! - every file the flow wrote under `out/` (the netlist, the DEF, the guides).
//!
//! A file that a step must write and did not, or that cannot be read, fails the run: a missing
//! digest never compares equal. Not covered: the printed output of a step (`--print-output`),
//! whose counters that are no metrics (for example the rebuild counts of the stage `remap` of `synthesize`)
//! are checked by their own tests.
//!
//! The folder of a run is private to it (a fresh folder under the workspace), and the digests do
//! not depend on it: before it is digested, the text of an events file, an alias file and every
//! file under `out/` has the path of the run folder replaced by [`CANONICAL_LOGS`] and the path
//! of the workspace by [`CANONICAL_ROOT`] ([`Folders`]), so two runs of one point in two folders
//! digest alike and the stored record, taken in the canonical folder, stays valid.
//!
//! [`excluded_metric`] and [`EXCLUDED_EVENT_FIELDS`] are the one exclusion list of the pass
//! infrastructure (its prefixes are `sc_app::registry::CROSS_STEP_METRIC_PREFIXES`): values that differ between two runs by nature (wall time, memory) or between
//! a resumed and an uninterrupted run (analysis work).
//!
//! The flows call [`capture`] right before they delete the run folders of a variant; it does
//! nothing unless [`set_sink`] was called, which only this command does. The cost record is
//! the CPU time and the peak resident set of the flow at 1 and N threads, one run per side.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::host::{git, load_average, sha256_hex};
use super::pnr;

/// Where [`capture`] writes, when set: the folder and the tag of the run (`1`, `8`), and the
/// folders whose paths are left out of the digests.
static SINK: Mutex<Option<(PathBuf, String, Folders)>> = Mutex::new(None);

/// The folder every run folder is taken to be: the one the stored records were taken in.
pub(crate) const CANONICAL_LOGS: &str = "/var/tmp/sc-identity-logs";

/// What the target folder and the home folder are taken to be.
pub(crate) const CANONICAL_TARGET: &str = "/sc-target";
pub(crate) const CANONICAL_HOME: &str = "/home/user";

/// What the workspace path is taken to be.
pub(crate) const CANONICAL_ROOT: &str = "/sc-workspace";

/// The absolute paths that differ between two runs of one point and are put in the files a run
/// writes: the folder of its logs and run folders, and the workspace root (the folder of the
/// logs is below it, so it is replaced first).
#[derive(Debug, Clone, Default)]
pub(crate) struct Folders {
    pub logs: PathBuf,
    pub root: PathBuf,
    /// The home folder and the target folder of the build, left out as well, so a digest does not
    /// depend on the machine. Empty paths are skipped.
    pub home: PathBuf,
    pub target: PathBuf,
}

/// The digits and letters of a Nix store hash (no `e`, `o`, `t`, `u`).
fn is_store_hash_char(b: u8) -> bool {
    b.is_ascii_digit() || (b.is_ascii_lowercase() && !matches!(b, b'e' | b'o' | b't' | b'u'))
}

/// `data` with the hash of every `/nix/store/<32 characters>-` replaced by 32 zeros.
fn mask_store_hashes(data: &[u8]) -> Vec<u8> {
    const PREFIX: &[u8] = b"/nix/store/";
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let end = i + PREFIX.len() + 33;
        if data[i..].starts_with(PREFIX)
            && end <= data.len()
            && data[i + PREFIX.len()..end - 1]
                .iter()
                .all(|b| is_store_hash_char(*b))
            && data[end - 1] == b'-'
        {
            out.extend_from_slice(PREFIX);
            out.extend_from_slice(&[b'0'; 32]);
            i = end - 1;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

impl Folders {
    /// `data` with the paths replaced by the canonical ones.
    pub(crate) fn bytes(&self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        for (from, to) in [
            (&self.logs, CANONICAL_LOGS),
            (&self.root, CANONICAL_ROOT),
            (&self.target, CANONICAL_TARGET),
            (&self.home, CANONICAL_HOME),
        ] {
            let from = from.to_string_lossy();
            if !from.is_empty() {
                out = replace_all(&out, from.as_bytes(), to.as_bytes());
            }
        }
        mask_store_hashes(&out)
    }

    /// The folders of this process: the logs folder and the workspace root as given, the home
    /// folder (`HOME`) and the target folder (`CARGO_TARGET_DIR`, else the folder two levels
    /// above this executable).
    pub(crate) fn of(logs: &Path, root: &Path) -> Folders {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()?
                    .ancestors()
                    .nth(2)
                    .map(Path::to_path_buf)
            })
            .unwrap_or_default();
        Folders {
            logs: logs.to_owned(),
            root: root.to_owned(),
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            target,
        }
    }

    /// `text` with the paths replaced by the canonical ones.
    pub(crate) fn text(&self, text: &str) -> String {
        String::from_utf8_lossy(&self.bytes(text.as_bytes())).into_owned()
    }
}

/// `data` with every `from` replaced by `to` (not overlapping, from the left).
pub(crate) fn replace_all(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let Some(&first) = from.first() else {
        return data.to_vec();
    };
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        // Copy up to the next byte that can start `from`.
        let next = data[i..].iter().position(|b| *b == first).map(|n| i + n);
        let Some(at) = next else {
            out.extend_from_slice(&data[i..]);
            break;
        };
        out.extend_from_slice(&data[i..at]);
        if data[at..].starts_with(from) {
            out.extend_from_slice(to);
            i = at + from.len();
        } else {
            out.push(first);
            i = at + 1;
        }
    }
    out
}

/// The failures of [`capture`] since the last [`take_errors`].
static ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The version of the record text.
const VERSION: u32 = 1;

/// The fields of an event that differ between runs by nature. The meter of the payload of
/// `KRN0002` (the work of the analyses of the step that stopped) is the only one: events carry
/// no times.
pub(crate) const EXCLUDED_EVENT_FIELDS: [&str; 1] = ["meter"];

/// Suffixes of metric names that are host measurements: wall time and resident set.
pub(crate) const EXCLUDED_METRIC_SUFFIXES: [&str; 5] =
    [".wall_ns", ".wall_s", ".cpu_s", ".rss_kib", ".max_rss_mib"];

/// Whether the metric `name` is left out of the identity check.
///
/// The prefixes of the metrics that depend on a value that crosses steps are the list of
/// `sc_app::registry::CROSS_STEP_METRIC_PREFIXES`, the one list that the test of a resumed flow
/// reads too.
pub(crate) fn excluded_metric(name: &str) -> bool {
    sc_app::registry::cross_step_metric(name)
        || EXCLUDED_METRIC_SUFFIXES.iter().any(|p| name.ends_with(p))
}

/// What one step wrote, as digests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StepHashes {
    pub step: String,
    /// The content of the checkpoint (without the tool version), or the alias file.
    pub checkpoint: String,
    pub events: String,
    pub metrics: String,
}

/// What one run of a flow wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PointHashes {
    pub steps: Vec<StepHashes>,
    /// Every file under `out/`, by path, as a digest.
    pub files: BTreeMap<String, String>,
}

/// The CPU time and the peak resident set of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CostRow {
    pub point: String,
    pub threads: u32,
    pub cpu_s: f64,
    pub wall_s: f64,
    pub max_rss_mib: u64,
    pub loadavg_start: String,
    pub loadavg_end: String,
}

/// The identity record: the digests of every point at every thread count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub version: u32,
    pub commit: String,
    /// `<point>@<threads>` to what the run wrote.
    pub points: BTreeMap<String, PointHashes>,
}

/// The cost record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cost {
    pub version: u32,
    pub commit: String,
    pub rows: Vec<CostRow>,
    /// The build-time base, set by `cargo xtask build-time --record`; a new cost record keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_time: Option<serde_json::Value>,
}

/// Makes the flows write the digests of their runs to `dir` (`None`: stop).
pub(crate) fn set_sink(sink: Option<(PathBuf, String, Folders)>) {
    if let Ok(mut g) = SINK.lock() {
        *g = sink;
    }
}

/// The failures of [`capture`] since the last call.
pub(crate) fn take_errors() -> Vec<String> {
    ERRORS.lock().map_or_else(
        |poisoned| vec![format!("the error list is poisoned: {poisoned}")],
        |mut errors| std::mem::take(&mut *errors),
    )
}

/// The digest of a string pool (`<p>.offsets` with `<p>.bytes`): the count and every string
/// after normalisation, each with its length. Returns it with the number of strings that
/// normalisation changed.
fn pool_digest(offsets: &[u8], text: &[u8], folders: &Folders) -> Result<([u8; 32], usize)> {
    let ends: Vec<usize> = offsets
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| {
            let v = u64::from_le_bytes(*c);
            usize::try_from(v).context("a string offset does not fit")
        })
        .collect::<Result<_>>()?;
    if ends.first() != Some(&0) || ends.windows(2).any(|w| w[0] > w[1]) {
        bail!("string offsets do not start at 0 or are not ascending");
    }
    if ends.last().copied().unwrap_or(0) != text.len() {
        bail!(
            "string offsets end at {:?}, the text has {} bytes",
            ends.last(),
            text.len()
        );
    }
    let mut h = Sha256::new();
    h.update(((ends.len() - 1) as u64).to_le_bytes());
    let mut changed = 0;
    for w in ends.windows(2) {
        let one = &text[w[0]..w[1]];
        let norm = folders.bytes(one);
        if norm != one {
            changed += 1;
        }
        h.update((norm.len() as u64).to_le_bytes());
        h.update(&norm);
    }
    Ok((h.finalize().into(), changed))
}

/// The digest of a checkpoint: its manifest header (without the tool version and the input
/// chain hash) and, per section, its name, kind and the hash of its bytes with the paths of
/// [`Folders`] normalised (a string pool as the list of its normalised strings). Row counts,
/// offsets and chunk hashes of the original bytes are not digested, because they depend on the
/// byte length of those paths (the library of a flow holds the path of its source), so the
/// digest is the same in any folder. Returns the sections that held such a path, with the
/// count, for the detail file.
///
/// The input chain hash is not digested: it is a hash of the knob values, which include the
/// paths of the run folder and of the workspace, and a hash cannot be normalised. The content
/// of every step is digested, which a changed knob changes with it.
fn checkpoint_digests(
    path: &Path,
    scratch: &Path,
    folders: &Folders,
) -> Result<(String, Vec<(String, usize)>)> {
    let fail = |e: &dyn std::fmt::Display| anyhow::anyhow!("{}: {e}", path.display());
    let r = craft_db::checkpoint::Reader::open_copy(path, scratch).map_err(|e| fail(&e))?;
    let mut m = r.manifest().clone();
    m.tool_version.clear();
    m.hash = craft_db::checkpoint::CheckpointHash::root(b"");
    let mut changed = Vec::new();
    // The view keeps the header fields (hash, high-water marks, facts) and, per section, its
    // name, element kind and the hash of its normalised bytes. Row counts, offsets and chunk
    // hashes of the original bytes are left out: they depend on the byte length of the paths
    // that `folders` replaces, which moves every later offset and chunk boundary.
    let sections = std::mem::take(&mut m.sections);
    let mut bytes = m.encode().map_err(|e| fail(&e))?;
    let mut raw: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for s in &sections {
        let mut all = Vec::new();
        for i in 0..s.chunks.len() {
            let i = u32::try_from(i).map_err(|e| fail(&e))?;
            all.extend_from_slice(r.chunk(&s.name, i).map_err(|e| fail(&e))?);
        }
        raw.insert(s.name.clone(), all);
    }
    let put_name = |bytes: &mut Vec<u8>, tag: u8, name: &str| {
        bytes.push(tag);
        bytes.extend_from_slice(&u64::try_from(name.len()).unwrap_or(u64::MAX).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
    };
    for s in &sections {
        if let Some(prefix) = s.name.strip_suffix(".offsets") {
            // A string pool: its offsets depend on the lengths of the strings, so the pool is
            // digested as the list of its normalised strings.
            let pool = format!("{prefix}.bytes");
            let (Some(offsets), Some(text)) = (raw.get(&s.name), raw.get(&pool)) else {
                return Err(fail(&format!("`{}` has no `{pool}`", s.name)));
            };
            let (digest, n) = pool_digest(offsets, text, folders).map_err(|e| fail(&e))?;
            if n > 0 {
                changed.push((pool, n));
            }
            put_name(&mut bytes, 1, prefix);
            bytes.extend_from_slice(&digest);
        } else if s
            .name
            .strip_suffix(".bytes")
            .is_some_and(|p| raw.contains_key(&format!("{p}.offsets")))
        {
            // Digested with its `.offsets` section.
        } else {
            let all = &raw[&s.name];
            let norm = if s.name == "constraints.bytes" {
                constraints_view(all, folders).map_err(|e| fail(&e))?
            } else {
                folders.bytes(all)
            };
            if norm != *all {
                changed.push((s.name.clone(), 1));
            }
            put_name(&mut bytes, 0, &s.name);
            bytes.push(s.kind as u8);
            bytes.extend_from_slice(&Sha256::digest(&norm));
        }
    }
    Ok((sha256_hex(&bytes), changed))
}

/// The digest of the checkpoint of `step` in its run folder `dir` (`run-<step>`): the manifest
/// without the tool version with the paths of `folders` normalised, or the alias file of a query
/// step as bytes. `scratch` is a folder for the copy that the checkpoint reader opens.
///
/// # Errors
/// A checkpoint or alias that is missing or cannot be read.
pub(crate) fn checkpoint_digest_of(
    dir: &Path,
    step: &str,
    scratch: &Path,
    folders: &Folders,
) -> Result<String> {
    let ckpt = dir.join("checkpoints");
    let sckpt = ckpt.join(format!("{step}.sckpt"));
    if sckpt.is_file() {
        return Ok(checkpoint_digests(&sckpt, scratch, folders)?.0);
    }
    let alias = ckpt.join(format!("{step}.alias"));
    let bytes = std::fs::read(&alias)
        .with_context(|| format!("step `{step}` has no checkpoint: {}", alias.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Removes the fields of [`EXCLUDED_EVENT_FIELDS`] from every object that carries the code
/// `KRN0002`.
fn strip_event(v: &mut Value, in_budget_stop: bool) {
    match v {
        Value::Object(o) => {
            let is_stop = o.get("code").and_then(Value::as_str) == Some("KRN0002");
            let stop = in_budget_stop || is_stop;
            if stop {
                for f in EXCLUDED_EVENT_FIELDS {
                    o.remove(f);
                }
            }
            for x in o.values_mut() {
                strip_event(x, stop);
            }
            // A stop without a meter has no payload or a null one; one whose meter was removed
            // has an empty one. All three are the same stop.
            if is_stop
                && o.get("payload").is_some_and(|p| {
                    p.is_null() || p.as_object().is_some_and(serde_json::Map::is_empty)
                })
            {
                o.remove("payload");
            }
        }
        Value::Array(a) => {
            for x in a {
                strip_event(x, in_budget_stop);
            }
        }
        _ => {}
    }
}

/// The lines of `events.jsonl` as compared: every line parsed, stripped and written
/// canonically (keys in order).
pub(crate) fn events_lines(text: &str) -> Result<String> {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let mut v: Value =
            serde_json::from_str(line).with_context(|| format!("events.jsonl line {}", i + 1))?;
        strip_event(&mut v, false);
        out.push_str(&serde_json::to_string(&v)?);
        out.push('\n');
    }
    Ok(out)
}

/// The metric rows as compared, one per line (`name`, iteration, value bits and value), without
/// the excluded names.
pub(crate) fn metrics_lines(rows: &[(String, Option<u32>, f64)]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (name, iter, value) in rows.iter().filter(|r| !excluded_metric(&r.0)) {
        let _ = writeln!(
            out,
            "{name}\t{}\t{:016x}\t{value:e}",
            iter.map_or_else(|| "-".to_owned(), |i| i.to_string()),
            value.to_bits()
        );
    }
    out
}

/// The digests of one step folder `run_dir/run-<step>`. Every file must be there and read.
fn step_hashes(
    run_dir: &Path,
    step: &str,
    scratch: &Path,
    detail: &Path,
    folders: &Folders,
) -> Result<StepHashes> {
    use std::fmt::Write as _;
    let dir = run_dir.join(format!("run-{step}"));
    let ckpt = dir.join("checkpoints");
    let sckpt = ckpt.join(format!("{step}.sckpt"));
    let checkpoint = if sckpt.is_file() {
        let (digest, changed) = checkpoint_digests(&sckpt, scratch, folders)?;
        let mut text = String::new();
        for (name, n) in &changed {
            let _ = writeln!(text, "{name}\t{n}");
        }
        std::fs::write(detail.join(format!("{step}.paths.txt")), text)?;
        digest
    } else {
        let alias = ckpt.join(format!("{step}.alias"));
        let bytes = std::fs::read(&alias)
            .with_context(|| format!("step `{step}` has no checkpoint: {}", alias.display()))?;
        alias_digest(&bytes, folders).with_context(|| alias.display().to_string())?
    };
    // The compared text stays beside the digests, so a difference can be shown.
    let path = dir.join("events.jsonl");
    let events = events_lines(
        &folders.text(&std::fs::read_to_string(&path).with_context(|| path.display().to_string())?),
    )?;
    std::fs::write(detail.join(format!("{step}.events.txt")), &events)?;
    let rows = crate::place::ispd::metrics(&dir)?;
    let metrics = metrics_lines(&rows);
    std::fs::write(detail.join(format!("{step}.metrics.txt")), &metrics)?;
    Ok(StepHashes {
        step: step.to_owned(),
        checkpoint,
        events: sha256_hex(events.as_bytes()),
        metrics: sha256_hex(metrics.as_bytes()),
    })
}

/// The constraints section with the paths of its files normalised: the files are encoded
/// again from their normalised names, because the postcard encoding of a name starts with its
/// length, which depends on the length of the paths in it.
fn constraints_view(bytes: &[u8], folders: &Folders) -> Result<Vec<u8>> {
    let mut c = craft_db::constraints::Constraints::from_bytes(bytes)
        .map_err(|e| anyhow::anyhow!("constraints.bytes {e}"))?;
    for f in &mut c.files {
        *f = folders.text(f);
    }
    let out = c.to_bytes().context("constraints.bytes does not encode")?;
    Ok(folders.bytes(&out))
}

/// The digest of a `<step>.alias` file: the step that holds the design. The two hashes of the
/// file are not digested: they chain the knob values, which include the paths of the run
/// folder and of the workspace, and a hash cannot be normalised. The design itself is digested
/// at the step that holds it.
fn alias_digest(bytes: &[u8], folders: &Folders) -> Result<String> {
    let text = String::from_utf8_lossy(bytes);
    let Some(source) = text.lines().find_map(|l| l.strip_prefix("source ")) else {
        bail!("the alias names no source step");
    };
    Ok(sha256_hex(folders.text(source).as_bytes()))
}

/// Every file under `dir`, by path relative to it, as a digest.
fn file_digests(dir: &Path, folders: &Folders) -> Result<BTreeMap<String, String>> {
    fn walk(
        base: &Path,
        dir: &Path,
        folders: &Folders,
        out: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        for e in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
            let p = e?.path();
            if p.is_dir() {
                walk(base, &p, folders, out)?;
            } else {
                let rel = p
                    .strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                let bytes = std::fs::read(&p).with_context(|| p.display().to_string())?;
                out.insert(rel, sha256_hex(&folders.bytes(&bytes)));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, folders, &mut out)?;
    Ok(out)
}

/// The digests of the run folders of `run_dir`, with the texts kept in `detail`.
fn point_hashes(
    run_dir: &Path,
    steps: &[&str],
    detail: &Path,
    folders: &Folders,
) -> Result<PointHashes> {
    let scratch = tempfile::tempdir()?;
    std::fs::create_dir_all(detail)?;
    let steps = steps
        .iter()
        .map(|s| step_hashes(run_dir, s, scratch.path(), detail, folders))
        .collect::<Result<Vec<_>>>()?;
    Ok(PointHashes {
        steps,
        files: file_digests(&run_dir.join("out"), folders)?,
    })
}

/// Writes the digests of the run folders of `run_dir` to the sink under `label`, when a sink is
/// set. Called by the flows before they delete the folders. `steps` is the flow in order. A
/// failure is kept for [`take_errors`], and the command fails on it.
pub(crate) fn capture(label: &str, run_dir: &Path, steps: &[&str]) {
    let Some((dir, tag, folders)) = SINK.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    let name = format!("{}@{tag}", label.replace('/', "_"));
    let result = point_hashes(run_dir, steps, &dir.join(&name), &folders).and_then(|point| {
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_string_pretty(&point)?,
        )
        .map_err(Into::into)
    });
    if let Err(e) = result
        && let Ok(mut errs) = ERRORS.lock()
    {
        errs.push(format!("{label}: {e:#}"));
    }
}

/// The differences between a base and a new record, as lines; empty when equal. A point or a
/// step on one side only is a difference.
pub(crate) fn compare(base: &Record, new: &Record) -> Vec<String> {
    let mut out = Vec::new();
    for (key, b) in &base.points {
        let Some(n) = new.points.get(key) else {
            out.push(format!("{key}: not run"));
            continue;
        };
        if let Some(d) = compare_point(b, n) {
            out.push(format!("{key}: {d}"));
        }
    }
    for key in new.points.keys().filter(|k| !base.points.contains_key(*k)) {
        out.push(format!("{key}: not in the base"));
    }
    out
}

/// The first difference between two runs of one point.
fn compare_point(b: &PointHashes, n: &PointHashes) -> Option<String> {
    for (i, bs) in b.steps.iter().enumerate() {
        let Some(ns) = n.steps.get(i) else {
            return Some(format!("step `{}` missing", bs.step));
        };
        if bs.step != ns.step {
            return Some(format!(
                "step `{}` is `{}` in the new run",
                bs.step, ns.step
            ));
        }
        for (what, same) in [
            ("checkpoint", bs.checkpoint == ns.checkpoint),
            ("events", bs.events == ns.events),
            ("metrics", bs.metrics == ns.metrics),
        ] {
            if !same {
                return Some(format!("step `{}`: the {what} differs", bs.step));
            }
        }
    }
    if n.steps.len() > b.steps.len() {
        return Some(format!("step `{}` is new", n.steps[b.steps.len()].step));
    }
    for (f, d) in &b.files {
        match n.files.get(f) {
            None => return Some(format!("the file `{f}` is missing")),
            Some(e) if e != d => return Some(format!("the file `{f}` differs")),
            Some(_) => {}
        }
    }
    n.files
        .keys()
        .find(|f| !b.files.contains_key(*f))
        .map(|f| format!("the file `{f}` is new"))
}

/// The base without the points that were not asked for: of the `labels`, at 1 and `n` threads.
pub(crate) fn selected(base: &Record, labels: &[String], n: u32) -> Record {
    let keys: Vec<String> = labels
        .iter()
        .flat_map(|l| [format!("{l}@1"), format!("{l}@{n}")])
        .collect();
    Record {
        version: base.version,
        commit: base.commit.clone(),
        points: base
            .points
            .iter()
            .filter(|(k, _)| keys.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

/// The thread count must not change the checkpoints, the events, the files or the metrics. A
/// missing point is a difference.
pub(crate) fn thread_differences(rec: &Record, label: &str, a: u32, b: u32) -> Option<String> {
    let get = |t: u32| rec.points.get(&format!("{label}@{t}"));
    let (Some(x), Some(y)) = (get(a), get(b)) else {
        return Some(format!("{label}: no digests at {a} or {b} threads"));
    };
    compare_point(x, y).map(|d| format!("{label}: {a} and {b} threads: {d}"))
}

/// The first line that differs between two compared texts, with its number.
pub(crate) fn first_line_difference(left: &str, right: &str) -> String {
    let (mut lines_left, mut lines_right) = (left.lines(), right.lines());
    let mut number = 0;
    loop {
        number += 1;
        match (lines_left.next(), lines_right.next()) {
            (Some(one), Some(other)) if one == other => {}
            (None, None) => return "same lines".to_owned(),
            (one, other) => {
                return format!(
                    "line {number}: `{}` and `{}`",
                    one.unwrap_or("<end>"),
                    other.unwrap_or("<end>")
                );
            }
        }
    }
}

/// For every step whose events differ between 1 and `n` threads, the first differing line,
/// read from the texts the flows kept in `work`.
fn thread_details(work: &Path, rec: &Record, point: (&str, u64), n: u32) -> Vec<String> {
    let label = front_label(point.0, point.1);
    let (Some(a), Some(b)) = (
        rec.points.get(&format!("{label}@1")),
        rec.points.get(&format!("{label}@{n}")),
    ) else {
        return Vec::new();
    };
    let folder = |t: u32| {
        work.join(format!("{}-{}-{t}", point.0, point.1))
            .join(format!("{}@{t}", label.replace('/', "_")))
    };
    let read =
        |t: u32, file: &str| std::fs::read_to_string(folder(t).join(file)).unwrap_or_default();
    a.steps
        .iter()
        .zip(&b.steps)
        .filter(|(x, y)| x.events != y.events)
        .map(|(x, _)| {
            let file = format!("{}.events.txt", x.step);
            format!(
                "{label}: step `{}` events, 1 and {n} threads, {}",
                x.step,
                first_line_difference(&read(1, &file), &read(n, &file))
            )
        })
        .collect()
}

/// Reads the records the flows wrote to the sink folder into `point@tag` keys.
pub(crate) fn read_sink(dir: &Path) -> Result<BTreeMap<String, PointHashes>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let text = std::fs::read_to_string(&p).with_context(|| p.display().to_string())?;
        out.insert(stem.to_owned(), serde_json::from_str(&text)?);
    }
    Ok(out)
}

/// The points of the check: variant, kit and the target period of the front run in ps.
pub(crate) const POINTS: [(&str, u64); 3] = [
    ("ibex.minimal", 8000),
    ("cvfpu.fp32_fma", 20000),
    ("serial_link.default", 3500),
];

/// The points that only `--with-ibex-full` (or a `--variant` that names them) adds: the whole
/// core, which is slow, so its netlist, checkpoints, events and metrics are compared on request.
pub(crate) const BIG_POINTS: [(&str, u64); 1] = [("ibex.full", 13000)];

/// The point that runs when no variant is named and `--full` is not given.
pub(crate) const DEFAULT_POINT: &str = "ibex.minimal";

/// The points of `POINTS` that `variants` and `full` ask for.
pub(crate) fn chosen(variants: &[String], full: bool, with_big: bool) -> Vec<(&'static str, u64)> {
    POINTS
        .iter()
        .chain(&BIG_POINTS)
        .copied()
        .filter(|(v, _)| {
            let big = BIG_POINTS.iter().any(|b| b.0 == *v);
            if !variants.is_empty() {
                variants.iter().any(|a| a == v)
            } else if big {
                with_big
            } else {
                full || *v == DEFAULT_POINT
            }
        })
        .collect()
}

/// The label a flow gives a front run of `variant` at `ps`.
pub(crate) fn front_label(variant: &str, ps: u64) -> String {
    format!("{variant}/front-at-{ps}")
}

/// Loads a record.
pub(crate) fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    serde_json::from_str(&text).with_context(|| path.display().to_string())
}

/// Writes a record as JSON with a final newline.
pub(crate) fn store<T: Serialize>(path: &Path, v: &T) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(v)? + "\n")
        .with_context(|| path.display().to_string())
}

/// The commit of the tree, with `.dirty` for a tree with changes to tracked files.
pub(crate) fn commit(root: &Path) -> String {
    let head = git(root, &["rev-parse", "HEAD"]);
    let dirty = !git(root, &["status", "--porcelain", "--untracked-files=no"]).is_empty();
    format!("{head}{}", if dirty { ".dirty" } else { "" })
}

/// A cost row from the sweep row of a run.
pub(crate) fn cost_row(
    point: &str,
    run: &super::pnr::ThreadRun,
    load: (String, String),
) -> CostRow {
    CostRow {
        point: point.to_owned(),
        threads: run.threads,
        cpu_s: run.cpu_s,
        wall_s: run.wall_s,
        max_rss_mib: run.max_rss_mib,
        loadavg_start: load.0,
        loadavg_end: load.1,
    }
}

/// Fails with all differences of `lines`.
pub(crate) fn fail_on(lines: &[String], what: &str) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    bail!("{what}:\n  {}", lines.join("\n  "))
}

/// The thread count of the stored base (`bench/corpus/identity-base.json` holds the points at 1
/// and at this count), the default of `--threads`, so a run on any box compares against it.
pub(crate) const BASE_THREADS: u32 = 8;

/// The arguments of the command.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one field for each flag of the command line"
)]
pub(crate) struct Args {
    pub threads: u32,
    pub variants: Vec<String>,
    /// All of [`POINTS`] when no variant is named (default: [`DEFAULT_POINT`] only).
    pub full: bool,
    pub out: Option<PathBuf>,
    pub against: Option<PathBuf>,
    pub cost_out: Option<PathBuf>,
    pub help_examples: bool,
    /// The check of the equivalence check (`identity_equiv`) instead of the flow points.
    pub equiv: bool,
    /// With `equiv`: the record of another build whose netlist this build checks.
    pub cross: Option<PathBuf>,
    /// Keep the compared texts and digests of every run here (default: a temporary folder).
    pub details: Option<PathBuf>,
    /// Also run the point `ibex.full` (slow).
    pub with_ibex_full: bool,
    /// With `equiv`: the build of `--against` or `--cross` may be the same (dirty tree, same
    /// commit or same binary).
    pub same_build: SameBuild,
    /// With `equiv`: a file of old-to-new strings applied to the record before it is compared.
    pub replace: Option<PathBuf>,
}

/// The exceptions to the rule that two builds are compared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SameBuild {
    /// A tree with changes to tracked files may be a side.
    pub dirty: bool,
    /// The two sides may have the same commit or the same binary.
    pub same: bool,
}

/// The options of one front run of `variant` at `ps` ps and `threads` threads, as
/// `bench corpus pnr --front-at` takes them.
fn options(variant: &str, ps: u64, threads: u32, logs: &Path) -> pnr::Options {
    pnr::Options {
        variants: vec![variant.to_owned()],
        max_cells: u64::MAX,
        max_size: "no limit".to_owned(),
        // The stage budgets are measured on a quiet host; the check must not depend on the load.
        cpu_limit_s: Some(super::identity_equiv::CPU_LIMIT_S),
        mem_cap_mib: None,
        jobs: 1,
        dry: false,
        record: false,
        kit: super::kit::Kit::SKY130,
        threads,
        compare: false,
        extra_sets: Vec::new(),
        stop_after: None,
        from: None,
        orfs_no_repair: false,
        from_dir: None,
        to: std::collections::BTreeMap::new(),
        after_row: None,
        after_design: None,
        snapshots: None,
        resume: false,
        front: pnr::FrontMode::FrontAt,
        front_at: vec![ps],
        arm: crate::pulp::pnr::Arm::default(),
        margin: pnr::Margin::Meet,
        flow: pnr::Flow::Ours,
        keep_steps: Vec::new(),
        equiv: None,
        logs: Some(logs.to_owned()),
        period_ps: None,
        macro_def: None,
        macro_placer: None,
        timing_steps: pnr::TIMING_STEPS.map(str::to_owned).to_vec(),
        buffer_order: pnr::BufferOrder::Synthesis,
        buffer_order_given: false,
        summary: None,
    }
}

/// A fresh folder for the logs and run folders of the runs of one command, under the ignored
/// `out/` of the workspace. Every command has its own, so runs of several commands go at once;
/// the path of the folder is in the checkpoints and the events, and [`Folders`] takes it out of
/// the digests.
fn run_folder(base: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(base).with_context(|| base.display().to_string())?;
    tempfile::Builder::new()
        .prefix("identity-")
        .tempdir_in(base)
        .with_context(|| format!("the run folder in {}", base.display()))
}

/// Runs the same command line in a release build and ends this process with its exit code: the
/// digests of a debug build are the same, but its hashing is slow.
fn rerun_release(root: &Path) -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    eprintln!("bench corpus identity: building and running the release build");
    let status = std::process::Command::new(cargo)
        .current_dir(root)
        .args([
            "run",
            "--quiet",
            "--release",
            "--package",
            "xtask-stack",
            "--",
        ])
        .args(&args)
        .status()
        .context("cannot run cargo")?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Runs the points at 1 and `args.threads` threads and checks and stores what the arguments say.
pub(crate) fn run(root: &Path, args: &Args) -> Result<()> {
    if args.equiv {
        super::identity_equiv::refuse_other_options(args)?;
    }
    if cfg!(debug_assertions) {
        return rerun_release(root);
    }
    if args.equiv {
        return super::identity_equiv::run(
            root,
            &super::identity_equiv::Args {
                threads: args.threads,
                variants: &args.variants,
                out: args.out.as_deref(),
                against: args.against.as_deref(),
                cross: args.cross.as_deref(),
                same_build: args.same_build,
                replace: args.replace.as_deref(),
            },
        );
    }
    if args.threads < 2 {
        bail!("--threads must be 2 or more: the check compares 1 thread with N");
    }
    let points = chosen(&args.variants, args.full, args.with_ibex_full);
    if points.is_empty() {
        bail!(
            "no point: the variants are {}",
            POINTS
                .iter()
                .chain(&BIG_POINTS)
                .map(|p| p.0)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let temp = tempfile::tempdir().context("the folder of the digests")?;
    let work: &Path = args.details.as_deref().unwrap_or_else(|| temp.path());
    let run = run_folder(&root.join("out"))?;
    let folders = Folders::of(run.path(), root);
    let mut record = Record {
        version: VERSION,
        commit: commit(root),
        points: BTreeMap::new(),
    };
    let mut cost = Cost {
        version: VERSION,
        commit: record.commit.clone(),
        rows: Vec::new(),
        build_time: args
            .cost_out
            .as_deref()
            .and_then(|p| load::<Cost>(p).ok())
            .and_then(|c| c.build_time),
    };
    let mut diffs = Vec::new();
    for threads in [1, args.threads] {
        for (variant, ps) in &points {
            let (row, errors, hashes) = one_run(root, work, (variant, *ps), threads, &folders)?;
            let label = front_label(variant, *ps);
            cost.rows.push(row);
            diffs.extend(
                errors
                    .into_iter()
                    .map(|e| format!("{label}@{threads}: {e}")),
            );
            record.points.insert(format!("{label}@{threads}"), hashes);
        }
    }
    for (variant, ps) in &points {
        let label = front_label(variant, *ps);
        diffs.extend(thread_differences(&record, &label, 1, args.threads));
        diffs.extend(thread_details(work, &record, (variant, *ps), args.threads));
    }
    if let Some(p) = &args.out {
        store(p, &record)?;
        println!("wrote {}", p.display());
    }
    if let Some(p) = &args.cost_out {
        store(p, &cost)?;
        println!("wrote {}", p.display());
    }
    print!("{}", cost_table(&cost));
    if let Some(p) = &args.against {
        let labels: Vec<String> = points.iter().map(|(v, ps)| front_label(v, *ps)).collect();
        let base = selected(&load(p)?, &labels, args.threads);
        diffs.extend(compare(&base, &record));
    }
    if args.help_examples {
        crate::help_examples::run(root, false, false)
            .context("help-examples differs from the recorded output")?;
    }
    fail_on(&diffs, "the identity check found differences")?;
    println!("identity: {} points, digests equal", record.points.len());
    Ok(())
}

/// Runs one point at one thread count with the sink set. Gives the cost row, the failures of
/// the capture and the digests of the run (one folder per run, so one file).
fn one_run(
    root: &Path,
    work: &Path,
    point: (&str, u64),
    threads: u32,
    folders: &Folders,
) -> Result<(CostRow, Vec<String>, PointHashes)> {
    let logs = folders.logs.as_path();
    let (variant, ps) = point;
    let tag = format!("{threads}");
    let dir = work.join(format!("{variant}-{ps}-{tag}"));
    let _ = std::fs::remove_dir_all(logs);
    let _ = std::fs::remove_dir_all(&dir);
    set_sink(Some((dir.clone(), tag, folders.clone())));
    let load_start = load_average();
    let sweep = pnr::run(root, &options(variant, ps, threads, logs));
    set_sink(None);
    let errors = take_errors();
    sweep.with_context(|| format!("{variant} at {ps} ps, {threads} threads"))?;
    // The result file of this run is in its own folder (an explicit `logs` is private to the
    // run), and is the only one there.
    let file = sweep_files(logs)?
        .into_iter()
        .next()
        .context("the run wrote no result file")?;
    let sweep = pnr::Sweep::parse(&std::fs::read_to_string(&file)?)?;
    std::fs::remove_file(&file)?;
    let row = sweep
        .rows
        .first()
        .with_context(|| format!("{variant}: the sweep has no row"))?;
    if row.status.as_str() != "ok" {
        bail!(
            "{variant} at {ps} ps, {threads} threads: {} at step `{}`: {}",
            row.status.as_str(),
            row.failed_step.as_deref().unwrap_or("-"),
            row.first_error.as_deref().unwrap_or("-")
        );
    }
    let run = row
        .runs
        .first()
        .with_context(|| format!("{variant}: the row has no run"))?;
    let cost = cost_row(&front_label(variant, ps), run, (load_start, load_average()));
    let hashes = read_sink(&dir)?
        .into_values()
        .next()
        .with_context(|| format!("{variant} at {ps} ps, {threads} threads: no digests written"))?;
    Ok((cost, errors, hashes))
}

/// The result files of the front runs of ours (`<stamp>-sc-frontat-sky130.json`) below `logs`.
fn sweep_files(logs: &Path) -> Result<Vec<PathBuf>> {
    let dir = logs.join(pnr::target_for(
        pnr::Flow::Ours,
        super::kit::Kit::SKY130,
        pnr::FrontMode::FrontAt,
    ));
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    Ok(std::fs::read_dir(&dir)
        .with_context(|| dir.display().to_string())?
        .flatten()
        .map(|e| e.path())
        .collect())
}

/// The cost rows as a table.
fn cost_table(c: &Cost) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("point  threads  cpu_s  wall_s  max_rss_mib  load\n");
    for r in &c.rows {
        let _ = writeln!(
            s,
            "{} {} {:.1} {:.1} {} {}..{}",
            r.point, r.threads, r.cpu_s, r.wall_s, r.max_rss_mib, r.loadavg_start, r.loadavg_end
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, c: &str) -> StepHashes {
        StepHashes {
            step: name.to_owned(),
            checkpoint: c.to_owned(),
            events: "e".to_owned(),
            metrics: "m".to_owned(),
        }
    }

    fn point(steps: Vec<StepHashes>, file: &str) -> PointHashes {
        PointHashes {
            steps,
            files: BTreeMap::from([("netlist.v".to_owned(), file.to_owned())]),
        }
    }

    fn rec(points: &[(&str, PointHashes)]) -> Record {
        Record {
            version: VERSION,
            commit: String::new(),
            points: points
                .iter()
                .map(|(k, p)| ((*k).to_owned(), p.clone()))
                .collect(),
        }
    }

    #[test]
    fn exclusion_list_names_host_measurements_and_analysis_work_only() {
        for n in [
            "analysis.timer.work",
            "opt.repair_timing.timer.nets_rebuilt",
            "opt.repair_timing.sync.rebuilds",
            "route.detailed.repair.wall_ns",
            "route.detailed.mem.global.rss_kib",
        ] {
            assert!(excluded_metric(n), "{n}");
        }
        for n in [
            "synth.map.area_um2",
            "synth.wallace.cells",
            // The hierarchy index is built by the command, never kept across a step.
            "opt.buffer.repair.hier.builds",
            "opt.repair_timing.hier.patches",
            "route.detailed.ctr.phase.count",
            "opt.remap_timing.table_rebuilds",
            "wall_clock_cells",
        ] {
            assert!(!excluded_metric(n), "{n}");
        }
    }

    #[test]
    fn metrics_lines_drop_excluded_names_and_see_value_bits() {
        let rows = |wall: f64, area: f64| {
            vec![
                ("x.area".to_owned(), None, area),
                ("x.wall_s".to_owned(), None, wall),
            ]
        };
        assert_eq!(
            metrics_lines(&rows(9.0, 1.5)),
            metrics_lines(&rows(10.0, 1.5))
        );
        assert_ne!(
            metrics_lines(&rows(9.0, 1.5)),
            metrics_lines(&rows(9.0, 1.500_000_000_000_000_2))
        );
        assert_ne!(
            metrics_lines(&rows(9.0, 0.0)),
            metrics_lines(&rows(9.0, -0.0))
        );
    }

    #[test]
    fn events_lines_drop_only_the_meter_of_a_budget_stop() {
        let stop = |meter: u64, work: u64| {
            format!(
                r#"{{"step":"s","diagnostic":{{"code":"KRN0002","meter":{meter},"work":{work}}}}}"#
            )
        };
        assert_eq!(
            events_lines(&stop(1, 5)).unwrap(),
            events_lines(&stop(2, 5)).unwrap()
        );
        assert_ne!(
            events_lines(&stop(1, 5)).unwrap(),
            events_lines(&stop(1, 6)).unwrap()
        );
        let other = |code: &str, meter: u64| {
            format!(r#"{{"step":"s","diagnostic":{{"code":"{code}","meter":{meter}}}}}"#)
        };
        assert_ne!(
            events_lines(&other("SYN0001", 1)).unwrap(),
            events_lines(&other("SYN0001", 2)).unwrap()
        );
        assert_ne!(
            events_lines(&other("SYN0001", 1)).unwrap(),
            events_lines(&other("SYN0002", 1)).unwrap()
        );
        assert!(events_lines("{not json").is_err());
    }

    #[test]
    fn a_stop_with_no_meter_equals_one_whose_meter_was_removed() {
        let with = |payload: &str| {
            format!(r#"{{"step":"s","diagnostic":{{"code":"KRN0002","payload":{payload}}}}}"#)
        };
        let bare = r#"{"step":"s","diagnostic":{"code":"KRN0002"}}"#;
        let a = events_lines(&with(r#"{"meter":{"units":3}}"#)).unwrap();
        assert_eq!(a, events_lines(&with("null")).unwrap());
        assert_eq!(a, events_lines(bare).unwrap());
        // Another payload of a stop is still compared, and another code keeps its payload.
        assert_ne!(a, events_lines(&with(r#"{"x":1}"#)).unwrap());
        let other = r#"{"step":"s","diagnostic":{"code":"SYN0001","payload":null}}"#;
        assert_ne!(
            events_lines(other).unwrap(),
            events_lines(r#"{"step":"s","diagnostic":{"code":"SYN0001"}}"#).unwrap()
        );
    }

    #[test]
    fn compare_names_the_first_differing_step_and_file() {
        let base = rec(&[("p@1", point(vec![step("a", "1"), step("b", "2")], "v"))]);
        assert_eq!(compare(&base, &base.clone()), Vec::<String>::new());
        let edit = |f: &dyn Fn(&mut PointHashes)| {
            let mut r = base.clone();
            f(r.points.get_mut("p@1").unwrap());
            compare(&base, &r)
        };
        assert_eq!(
            edit(&|p| p.steps[1].metrics = "x".into()),
            ["p@1: step `b`: the metrics differs"]
        );
        assert_eq!(
            edit(&|p| p.steps[0].events = "x".into()),
            ["p@1: step `a`: the events differs"]
        );
        assert_eq!(
            edit(&|p| p.steps[0].checkpoint = "x".into()),
            ["p@1: step `a`: the checkpoint differs"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.insert("netlist.v".into(), "w".into()))),
            ["p@1: the file `netlist.v` differs"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.remove("netlist.v"))),
            ["p@1: the file `netlist.v` is missing"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.insert("front.def".into(), "d".into()))),
            ["p@1: the file `front.def` is new"]
        );
        assert_eq!(edit(&|p| drop(p.steps.pop())), ["p@1: step `b` missing"]);
        assert_eq!(
            edit(&|p| p.steps.push(step("c", "3"))),
            ["p@1: step `c` is new"]
        );
        assert_eq!(compare(&base, &Record::default()), ["p@1: not run"]);
        assert_eq!(compare(&Record::default(), &base), ["p@1: not in the base"]);
    }

    #[test]
    fn a_point_missing_at_the_new_thread_count_is_a_difference() {
        let p = point(vec![step("a", "1")], "v");
        let base = rec(&[("x@1", p.clone()), ("x@8", p.clone()), ("y@1", p.clone())]);
        // Only the asked-for label, at the two thread counts.
        let want = selected(&base, &["x".to_owned()], 8);
        assert_eq!(want.points.keys().collect::<Vec<_>>(), ["x@1", "x@8"]);
        // A run that lost its 8-thread digests is reported, not skipped.
        let new = rec(&[("x@1", p)]);
        assert_eq!(compare(&want, &new), ["x@8: not run"]);
        assert!(
            thread_differences(&new, "x", 1, 8)
                .unwrap()
                .contains("no digests")
        );
    }

    #[test]
    fn a_metric_that_depends_on_the_thread_count_is_a_difference() {
        let a = point(vec![step("a", "1")], "v");
        let mut b = a.clone();
        let same = rec(&[("x@1", a.clone()), ("x@8", a.clone())]);
        assert_eq!(thread_differences(&same, "x", 1, 8), None);
        b.steps[0].metrics = "other".into();
        assert_eq!(
            thread_differences(&rec(&[("x@1", a), ("x@8", b)]), "x", 1, 8).unwrap(),
            "x: 1 and 8 threads: step `a`: the metrics differs"
        );
    }

    #[test]
    fn a_step_folder_without_its_files_is_an_error_and_not_an_empty_digest() {
        let t = tempfile::tempdir().unwrap();
        let detail = t.path().join("detail");
        std::fs::create_dir_all(&detail).unwrap();
        // No folder at all.
        assert!(step_hashes(t.path(), "a", t.path(), &detail, &Folders::default()).is_err());
        // An alias and the events, but no metrics.
        let dir = t.path().join("run-a");
        std::fs::create_dir_all(dir.join("checkpoints")).unwrap();
        std::fs::write(dir.join("checkpoints/a.alias"), "x\ny\nz\n").unwrap();
        std::fs::write(dir.join("events.jsonl"), "{\"step\":\"a\"}\n").unwrap();
        assert!(step_hashes(t.path(), "a", t.path(), &detail, &Folders::default()).is_err());
        // An events file that does not parse.
        std::fs::write(dir.join("events.jsonl"), "{oops\n").unwrap();
        assert!(step_hashes(t.path(), "a", t.path(), &detail, &Folders::default()).is_err());
    }

    #[test]
    fn constraints_digest_the_names_of_their_files_and_not_the_length_of_the_workspace_path() {
        let view = |root: &str| {
            let c = craft_db::constraints::Constraints {
                files: vec![format!("{root}/bench/default.sdc")],
                file_modes: vec![craft_db::constraints::DEFAULT_MODE.to_owned()],
                cmds: Vec::new(),
            };
            let f = folders(Path::new("/var/tmp/logs-x"), Path::new(root));
            constraints_view(&c.to_bytes().unwrap(), &f).unwrap()
        };
        assert_eq!(
            view("/w/a"),
            view("/work/siliconcraft/worktrees/agent-0123456789abcdef")
        );
        assert!(constraints_view(b"\x02\xff", &Folders::default()).is_err());
    }

    #[test]
    fn an_alias_digests_its_source_step_and_not_the_chain_hashes() {
        let f = Folders::default();
        let alias = |h: &str, source: &str| {
            format!("hash {h}\nsource {source}\nsource_hash {h}\n").into_bytes()
        };
        let a = alias_digest(&alias("aa", "opt"), &f).unwrap();
        // Another chain hash (another folder length) gives the same digest.
        assert_eq!(a, alias_digest(&alias("bbbb", "opt"), &f).unwrap());
        // Another source step is a difference.
        assert_ne!(a, alias_digest(&alias("aa", "map"), &f).unwrap());
        assert!(alias_digest(b"hash aa\n", &f).is_err());
    }

    #[test]
    fn file_digests_cover_every_file_below_out() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("sub")).unwrap();
        std::fs::write(t.path().join("netlist.v"), "a").unwrap();
        std::fs::write(t.path().join("sub/front.def"), "b").unwrap();
        let d = file_digests(t.path(), &Folders::default()).unwrap();
        assert_eq!(d.keys().collect::<Vec<_>>(), ["netlist.v", "sub/front.def"]);
        assert_ne!(d["netlist.v"], d["sub/front.def"]);
        assert!(file_digests(&t.path().join("none"), &Folders::default()).is_err());
    }

    #[test]
    fn read_sink_reads_the_json_files_only() {
        let t = tempfile::tempdir().unwrap();
        let p = point(vec![step("a", "1")], "v");
        std::fs::write(
            t.path().join("x@1.json"),
            serde_json::to_string(&p).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(t.path().join("x@1")).unwrap();
        std::fs::write(t.path().join("x@1/a.events.txt"), "t").unwrap();
        let got = read_sink(t.path()).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["x@1"], p);
    }

    #[test]
    fn first_line_difference_names_the_line() {
        assert_eq!(first_line_difference("a\nb\n", "a\nb\n"), "same lines");
        assert_eq!(
            first_line_difference("a\nb\n", "a\nc\n"),
            "line 2: `b` and `c`"
        );
        assert_eq!(
            first_line_difference("a\n", "a\nb\n"),
            "line 2: `<end>` and `b`"
        );
    }

    fn folders(logs: &Path, root: &Path) -> Folders {
        Folders {
            logs: logs.to_owned(),
            root: root.to_owned(),
            ..Folders::default()
        }
    }

    /// A checkpoint whose names hold `root` (a path of the workspace), written at `path`.
    fn checkpoint_with_path(root: &Path, path: &Path) {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        txn.add_module("top");
        txn.add_module(&format!("{}/lib/cells.lib", root.display()));
        let _ = txn.commit("names");
        craft_db::checkpoint::write(
            &db,
            craft_db::checkpoint::CheckpointHash::root(b"x"),
            "t",
            craft_api::fact::FactSet::new(),
            path,
        )
        .unwrap();
    }

    #[test]
    fn checkpoint_digests_do_not_depend_on_the_length_of_the_workspace_path() {
        let digest = |root: &str| {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("a.sckpt");
            checkpoint_with_path(Path::new(root), &file);
            let scratch = dir.path().join("scratch");
            std::fs::create_dir(&scratch).unwrap();
            let f = folders(Path::new("/var/tmp/logs-x"), Path::new(root));
            checkpoint_digests(&file, &scratch, &f).unwrap().0
        };
        let short = digest("/w/a");
        let long = digest("/work/siliconcraft/worktrees/agent-0123456789abcdef");
        assert_eq!(short, long);
        // A real difference in a name is still found.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("b.sckpt");
        checkpoint_with_path(Path::new("/w/a"), &file);
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        txn.add_module("other");
        let _ = txn.commit("names");
        let other = dir.path().join("c.sckpt");
        craft_db::checkpoint::write(
            &db,
            craft_db::checkpoint::CheckpointHash::root(b"x"),
            "t",
            craft_api::fact::FactSet::new(),
            &other,
        )
        .unwrap();
        let scratch = dir.path().join("s");
        std::fs::create_dir(&scratch).unwrap();
        let f = folders(Path::new("/var/tmp/logs-x"), Path::new("/w/a"));
        assert_ne!(
            checkpoint_digests(&file, &scratch, &f).unwrap().0,
            checkpoint_digests(&other, &scratch, &f).unwrap().0
        );
    }

    #[test]
    fn events_of_two_run_folders_digest_equal_and_a_real_difference_is_found() {
        let line = |logs: &str, v: u32| {
            format!(
                r#"{{"step":"s","message":"read {logs}/ibex/flow.sdc","count":{v},"root":"/work/a/siliconcraft"}}"#
            )
        };
        let a = folders(
            Path::new("/x/out/identity-aaa"),
            Path::new("/work/a/siliconcraft"),
        );
        let b = folders(
            Path::new("/much/longer/other/place/identity-b"),
            Path::new("/work/a/siliconcraft"),
        );
        let ea = events_lines(&a.text(&line("/x/out/identity-aaa", 1))).unwrap();
        let eb = events_lines(&b.text(&line("/much/longer/other/place/identity-b", 1))).unwrap();
        assert_eq!(ea, eb);
        assert!(
            ea.contains("/var/tmp/sc-identity-logs/ibex/flow.sdc"),
            "{ea}"
        );
        let ec = events_lines(&b.text(&line("/much/longer/other/place/identity-b", 2))).unwrap();
        assert_ne!(ea, ec);
    }

    #[test]
    fn files_of_two_run_folders_digest_equal_and_a_real_difference_is_found() {
        let write = |dir: &Path, body: &str| {
            std::fs::create_dir_all(dir.join("out/sub")).unwrap();
            std::fs::write(dir.join("out/netlist.v"), body).unwrap();
            std::fs::write(dir.join("out/sub/front.def"), "same").unwrap();
        };
        let t = tempfile::tempdir().unwrap();
        let (da, db) = (t.path().join("aaa"), t.path().join("longer-name-b"));
        write(&da, &format!("// {}/x.sdc\nwire a;", da.display()));
        write(&db, &format!("// {}/x.sdc\nwire a;", db.display()));
        let fa = file_digests(&da.join("out"), &folders(&da, t.path())).unwrap();
        let fb = file_digests(&db.join("out"), &folders(&db, t.path())).unwrap();
        assert_eq!(fa, fb);
        write(&db, &format!("// {}/x.sdc\nwire b;", db.display()));
        let fb = file_digests(&db.join("out"), &folders(&db, t.path())).unwrap();
        assert_ne!(fa["netlist.v"], fb["netlist.v"]);
        assert_eq!(fa["sub/front.def"], fb["sub/front.def"]);
    }

    #[test]
    fn the_worktree_root_is_replaced_after_the_run_folder() {
        let f = folders(Path::new("/w/root/out/id-1"), Path::new("/w/root"));
        assert_eq!(
            f.text("/w/root/out/id-1/a and /w/root/bench/b"),
            format!("{CANONICAL_LOGS}/a and {CANONICAL_ROOT}/bench/b")
        );
        assert_eq!(f.text("nothing"), "nothing");
    }

    #[test]
    fn the_run_folder_is_unique_and_not_the_canonical_one() {
        let t = tempfile::tempdir().unwrap();
        let a = run_folder(t.path()).unwrap();
        let b = run_folder(t.path()).unwrap();
        assert_ne!(a.path(), b.path());
        assert_ne!(a.path(), Path::new(CANONICAL_LOGS));
        assert!(a.path().starts_with(t.path()));
    }

    #[test]
    fn digests_do_not_depend_on_the_machine() {
        let on = |root: &str, home: &str, target: &str, hash: &str| {
            Folders {
                logs: PathBuf::from(format!("{root}/out/identity-x")),
                root: PathBuf::from(root),
                home: PathBuf::from(home),
                target: PathBuf::from(target),
            }
            .text(&format!(
                "{root}/out/identity-x/a {home}/.cache/b {target}/release/sc /nix/store/{hash}-lib/x"
            ))
        };
        let h1 = "0123456789abcdfghijklmnpqrsvwxyz";
        let h2 = "zyxwvsrqpnmlkjihgfdcba9876543210";
        let a = on("/home/ann/w/sc", "/home/ann", "/build/t1", h1);
        let b = on("/srv/ci/other/root", "/home/bob", "/mnt/tt", h2);
        assert_eq!(a, b);
        for p in ["/home/ann", "/srv/ci", "/build/t1", h1] {
            assert!(!a.contains(p), "{a}");
        }
        assert!(a.contains("/nix/store/00000000000000000000000000000000-lib/x"));
        // A real difference stays.
        let c = on("/srv/ci/other/root", "/home/bob", "/mnt/tt", h2).replace("lib", "lob");
        assert_ne!(a, c);
    }

    #[test]
    fn the_default_point_is_ibex_and_full_or_a_name_asks_for_more() {
        let names = |v: &[&str], full, big| -> Vec<&str> {
            chosen(
                &v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                full,
                big,
            )
            .iter()
            .map(|p| p.0)
            .collect()
        };
        assert_eq!(names(&[], false, false), ["ibex.minimal"]);
        assert_eq!(names(&[], true, false).len(), POINTS.len());
        assert_eq!(names(&["cvfpu.fp32_fma"], false, false), ["cvfpu.fp32_fma"]);
        // The whole core only on request, by the flag or by name.
        assert_eq!(names(&[], false, true), ["ibex.minimal", "ibex.full"]);
        assert_eq!(names(&["ibex.full"], false, false), ["ibex.full"]);
        assert_eq!(names(&[], true, true).len(), POINTS.len() + 1);
    }
}
