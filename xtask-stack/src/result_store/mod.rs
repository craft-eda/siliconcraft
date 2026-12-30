//! Recorded benchmark runs in two forms: the result file, or an entry that names it.
//!
//! A result file below `bench/results/<suite>/<target>/` is `<stem>.json`. The same run can be
//! kept outside the repository as an object of the store (`store.rs`, named by the SHA-256 of
//! the text), with `<stem>.toml` in its place: an [`Entry`] with what a reader needs without the
//! file (commit, dirty flag, host, counts, the issue of each failure class) and what makes the
//! object checkable (SHA-256 and size). Every reader of recorded runs lists a folder with
//! [`list`] and reads a run with [`Loader::text`], whatever the form.
//!
//! The `issues` map is edited by people, so the entry's map is the one in force: [`Loader::text`]
//! puts it in the text it returns, in place of the `issues` of the file (the text is returned
//! unchanged when both maps are equal). A reader that needs only the commit, the dirty flag or
//! the issues takes them from the entry and needs no network.
//!
//! A run in both forms is an error: [`list`] names both files.

pub(crate) mod command;
pub(crate) mod store;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use self::store::Store;

/// The file with the address of the store, relative to the workspace root.
pub(crate) const CONFIG: &str = "bench/result-store.toml";

/// The suffix of an entry file.
pub(crate) const ENTRY_SUFFIX: &str = ".toml";

/// The suffix of a result file.
pub(crate) const FILE_SUFFIX: &str = ".json";

/// The entry of one recorded run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    /// The target: the name of the folder of the run.
    pub target: String,
    /// The UTC time of the run, `YYYY-MM-DDTHH:MM:SSZ`, from the stamp of its name.
    pub date: String,
    /// The commit of `siliconcraft` the run was made on, when the file names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Whether the tree had changes, when the file says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
    /// The machine id of the host (`machine.host_id` of the file), when the file has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The SHA-256 of the text of the file, 64 lower-case hex digits; the name of the object.
    pub sha256: String,
    /// The bytes of the text of the file. A limit for reading, never a size to allocate.
    pub size: u64,
    /// The designs that ended `ok`, when the file has rows with a status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<u64>,
    /// The designs that did not, likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<u64>,
    /// The issue of each failure class, when the file has the field. The one in force.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issues: Option<BTreeMap<String, u64>>,
}

/// Whether `s` is a SHA-256 as the entries write it.
pub(crate) fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Entry {
    /// Parses the text of an entry file.
    ///
    /// # Errors
    /// Text that is not an entry, or a checksum that is not 64 lower-case hex digits.
    pub(crate) fn parse(text: &str) -> Result<Entry> {
        let e: Entry = toml::from_str(text).context("not a result entry")?;
        if !is_sha256(&e.sha256) {
            bail!("the sha256 `{}` is not 64 lower-case hex digits", e.sha256);
        }
        if e.target.is_empty() || e.target.contains('/') {
            bail!("the target `{}` is not a folder name", e.target);
        }
        Ok(e)
    }

    /// The text of the entry file.
    pub(crate) fn text(&self) -> Result<String> {
        toml::to_string(self).context("cannot write an entry")
    }

    /// The entry of the result file `<target>/<stem>.json` with this text: the fields that the
    /// file has, found by name (`siliconcraft_commit` or `commit`, `siliconcraft_dirty`,
    /// `machine.host_id`, the `status` of `rows`, `issues`).
    ///
    /// # Errors
    /// Text that is not JSON, or a name without a UTC stamp.
    pub(crate) fn of(target: &str, stem: &str, text: &str) -> Result<Entry> {
        let v: serde_json::Value = serde_json::from_str(text).context("not JSON")?;
        let date = stem
            .get(..16)
            .and_then(crate::benchmarks::stamp_date)
            .context("the file name does not start with a UTC stamp")?;
        let str_of = |p: &str| v.get(p).and_then(|x| x.as_str()).map(str::to_owned);
        let counts = v.get("rows").and_then(|r| r.as_array()).and_then(|rows| {
            let mut passed = 0;
            let mut failed = 0;
            for r in rows {
                match r.get("status").and_then(|s| s.as_str())? {
                    "ok" => passed += 1,
                    _ => failed += 1,
                }
            }
            Some((passed, failed))
        });
        let issues = match v.get("issues") {
            None => None,
            Some(m) => {
                let m = m.as_object().context("`issues` is not a map")?;
                let mut out = BTreeMap::new();
                for (k, n) in m {
                    let n = n.as_u64().context("an issue is not a number")?;
                    out.insert(k.clone(), n);
                }
                Some(out)
            }
        };
        Ok(Entry {
            target: target.to_owned(),
            date,
            commit: str_of("siliconcraft_commit").or_else(|| str_of("commit")),
            dirty: v
                .get("siliconcraft_dirty")
                .and_then(serde_json::Value::as_bool),
            host: v
                .pointer("/machine/host_id")
                .and_then(|x| x.as_str())
                .map(str::to_owned),
            sha256: crate::pulp::results::sha256_hex(text.as_bytes()),
            size: text.len() as u64,
            passed: counts.map(|c| c.0),
            failed: counts.map(|c| c.1),
            issues,
        })
    }
}

/// Where the text of a run is.
#[derive(Debug, Clone)]
pub(crate) enum Body {
    /// A result file.
    File,
    /// An entry; the text is an object of the store.
    Entry(Entry),
}

/// One recorded run in a folder.
#[derive(Debug, Clone)]
pub(crate) struct Run {
    /// The name of the run without the suffix: `<stamp>-<target>` for a sweep.
    pub stem: String,
    /// The file or the entry.
    pub path: PathBuf,
    pub body: Body,
}

impl Run {
    /// The name of the result file of the run, in either form: `<stem>.json`.
    pub(crate) fn name(&self) -> String {
        format!("{}{FILE_SUFFIX}", self.stem)
    }

    /// The entry, when the run is one.
    pub(crate) fn entry(&self) -> Option<&Entry> {
        match &self.body {
            Body::Entry(e) => Some(e),
            Body::File => None,
        }
    }
}

/// The runs directly in `dir`, by name: each `*.json` file and each `*.toml` entry. Other files
/// are no runs. A folder that does not exist has none.
///
/// # Errors
/// A folder that cannot be read, an entry that does not parse, or a run that is in both forms.
pub(crate) fn list(dir: &Path) -> Result<Vec<Run>> {
    let (runs, problems) = scan(dir)?;
    match problems.into_iter().next() {
        Some(p) => Err(p),
        None => Ok(runs),
    }
}

/// [`list`] that keeps going: the runs that are fine, and one error for each entry that does not
/// read and for each run that is in both forms (both of its files are left out).
///
/// # Errors
/// A folder that cannot be read.
pub(crate) fn scan(dir: &Path) -> Result<(Vec<Run>, Vec<anyhow::Error>)> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), Vec::new()));
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", dir.display())),
    };
    let mut runs: Vec<Run> = Vec::new();
    let mut problems: Vec<anyhow::Error> = Vec::new();
    for e in rd {
        let e = e.with_context(|| format!("cannot read {}", dir.display()))?;
        if !e.file_type()?.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let run = if let Some(stem) = name.strip_suffix(FILE_SUFFIX) {
            Run {
                stem: stem.to_owned(),
                path,
                body: Body::File,
            }
        } else if let Some(stem) = name.strip_suffix(ENTRY_SUFFIX) {
            let read = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))
                .and_then(|text| {
                    Entry::parse(&text)
                        .with_context(|| format!("the entry {} does not read", path.display()))
                });
            match read {
                Ok(entry) => Run {
                    stem: stem.to_owned(),
                    path,
                    body: Body::Entry(entry),
                },
                Err(err) => {
                    problems.push(err);
                    continue;
                }
            }
        } else {
            continue;
        };
        runs.push(run);
    }
    runs.sort_by(|a, b| (&a.stem, &a.path).cmp(&(&b.stem, &b.path)));
    let mut kept: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs {
        if let Some(prev) = kept.last().filter(|p| p.stem == run.stem) {
            problems.push(anyhow::anyhow!(
                "the run {} is in both forms: {} and {}; keep one",
                run.stem,
                prev.path.display(),
                run.path.display()
            ));
            kept.pop();
        } else {
            kept.push(run);
        }
    }
    Ok((kept, problems))
}

/// Reads the text of runs. The store is opened when the first entry needs it, so a reader of
/// files only, or of the fields of entries, needs no address and no network.
pub(crate) struct Loader {
    root: PathBuf,
    store: OnceLock<std::result::Result<Store, String>>,
}

impl Loader {
    /// A loader whose store comes from the address of the workspace at `root`
    /// ([`Store::from_config`]).
    pub(crate) fn new(root: &Path) -> Loader {
        Loader {
            root: root.to_path_buf(),
            store: OnceLock::new(),
        }
    }

    /// A loader with this store.
    #[cfg(test)]
    pub(crate) fn with_store(store: Store) -> Loader {
        let l = Loader::new(Path::new("."));
        let _ = l.store.set(Ok(store));
        l
    }

    fn store(&self) -> Result<&Store> {
        self.store
            .get_or_init(|| Store::from_config(&self.root).map_err(|e| format!("{e:#}")))
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))
    }

    /// The text of the result file of a run: the file, or the object of its entry with the
    /// `issues` of the entry.
    ///
    /// # Errors
    /// A file that cannot be read, or an object that cannot be had; the message names the run
    /// and the command to use.
    pub(crate) fn text(&self, run: &Run) -> Result<String> {
        match &run.body {
            Body::File => std::fs::read_to_string(&run.path)
                .with_context(|| format!("cannot read {}", run.path.display())),
            Body::Entry(e) => {
                let ctx = || format!("{}", run.path.display());
                let text = self.store().and_then(|s| s.object(e)).with_context(ctx)?;
                match &e.issues {
                    Some(m) => with_issues(&text, m).with_context(ctx),
                    None => Ok(text),
                }
            }
        }
    }
}

/// The text with `issues` as the map of the entry. Unchanged when the file has that map.
fn with_issues(text: &str, issues: &BTreeMap<String, u64>) -> Result<String> {
    let mut v: serde_json::Value = serde_json::from_str(text).context("not JSON")?;
    let new = serde_json::to_value(issues)?;
    let obj = v.as_object_mut().context("the file is not a JSON object")?;
    if obj.get("issues") == Some(&new) {
        return Ok(text.to_owned());
    }
    obj.insert("issues".to_owned(), new);
    let mut s = serde_json::to_string_pretty(&v)?;
    s.push('\n');
    Ok(s)
}

/// [`scan`] for a reader that cannot fail: each problem is printed as a note and left out, and
/// the other runs of the folder stay.
pub(crate) fn runs_in(dir: &Path) -> Vec<Run> {
    runs_in_noting(dir, |m| println!("{m}"))
}

/// [`runs_in`] with the notes given to `note`.
pub(crate) fn runs_in_noting(dir: &Path, mut note: impl FnMut(&str)) -> Vec<Run> {
    match scan(dir) {
        Ok((runs, problems)) => {
            for p in problems {
                note(&format!(
                    "note: {} has a run that is skipped: {p:#}",
                    dir.display()
                ));
            }
            runs
        }
        Err(e) => {
            note(&format!("note: {} is skipped: {e:#}", dir.display()));
            Vec::new()
        }
    }
}

/// The text of the result file at `path`, in either form: a `*.json` file as it is, or the
/// object of a `*.toml` entry (from the store of the workspace).
///
/// # Errors
/// A file or an entry that cannot be read, or an object that cannot be had.
pub(crate) fn read_any(path: &Path) -> Result<String> {
    if path.extension().is_some_and(|x| x == "toml") {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let entry = Entry::parse(&text)
            .with_context(|| format!("the entry {} does not read", path.display()))?;
        let run = Run {
            stem: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: path.to_path_buf(),
            body: Body::Entry(entry),
        };
        return Loader::new(&xtask::workspace_root()).text(&run);
    }
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}
