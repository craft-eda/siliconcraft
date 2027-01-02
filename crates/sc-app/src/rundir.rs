//! The run directory: the one place a run writes its files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;

use crate::codes::RUN_DIR_IN_USE;
use crate::sink::io_error;

/// The entries of a run directory: the name and a one-line purpose.
pub const LAYOUT: &[(&str, &str)] = &[
    (
        "config.lock",
        "The semantic knobs, step hashes, input digests and identity of the run.",
    ),
    (
        "script.json",
        "For a flow script: the script file and its digest, every file it sourced with its digest, and the front end with its version.",
    ),
    (
        "config.local",
        "The knobs that do not change results, such as the thread count.",
    ),
    (
        "events.jsonl",
        "The events of the run, one JSON object per line.",
    ),
    ("metrics.parquet", "The metrics of the run."),
    (
        "stream.jsonl",
        "The stream of the run: step begins and ends, phases, units, progress, loop rows, work samples and copies of metrics, with times. Not a result; `siliconcraft watch` follows it.",
    ),
    (
        "phases.json",
        "The time of every step phase: calls, wall time, CPU time and the time with one thread busy. Written by every run unless `--no-phases` is given. Not a result.",
    ),
    (
        "trace.log",
        "The debug trace, written when a trace filter is given by `--trace` or `SC_LOG`. Not a result.",
    ),
    (
        "checkpoints",
        "One checkpoint file per step; a query step has a small alias file.",
    ),
    ("report", "Reports of the run."),
    (
        "work",
        "Scratch folders of the steps that run workers; a failed step's folder is kept.",
    ),
];

/// A run directory that this process has claimed.
#[derive(Debug, Clone)]
pub struct RunDir {
    root: PathBuf,
}

fn in_use(path: &Path, why: &str) -> Diagnostic {
    Diagnostic::new(
        RUN_DIR_IN_USE,
        format!("run directory `{}` is in use: {why}", path.display()),
    )
}

/// The `checkpoints` folder of the run directory at `root`.
pub(crate) fn checkpoints_in(root: &Path) -> PathBuf {
    root.join("checkpoints")
}

/// Claims `root` by creating `checkpoints`, which only one caller can do, then creates `report`.
fn claim(root: &Path) -> Result<(), Diagnostic> {
    let checkpoints = checkpoints_in(root);
    match std::fs::create_dir(&checkpoints) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Err(in_use(root, "another run claimed it"));
        }
        Err(e) => return Err(io_error("create", &checkpoints, &e)),
    }
    let report = root.join("report");
    std::fs::create_dir(&report).map_err(|e| io_error("create", &report, &e))
}

impl RunDir {
    /// Claims `root` as the run directory and creates its `checkpoints` and `report` folders.
    ///
    /// The parent is created if needed. An existing empty `root` is accepted, so a build
    /// system can create it first. The claim is the creation of `root/checkpoints`, which only
    /// one process can win.
    ///
    /// A failure after the claim (for example when `report` cannot be created) leaves the
    /// directory claimed. Remove it or use another one.
    ///
    /// # Errors
    ///
    /// `APP0501` if `root` is not empty or another run claimed it. `IO0002` if a folder cannot
    /// be created or read.
    pub fn create(root: &Path) -> Result<Self, Diagnostic> {
        if let Some(parent) = root.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| io_error("create", parent, &e))?;
        }
        match std::fs::create_dir(root) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let mut entries =
                    std::fs::read_dir(root).map_err(|e| io_error("read", root, &e))?;
                if entries.next().is_some() {
                    return Err(in_use(root, "it is not empty"));
                }
            }
            Err(e) => return Err(io_error("create", root, &e)),
        }
        claim(root)?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    /// The run directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `config.lock` file.
    #[must_use]
    pub fn config_lock(&self) -> PathBuf {
        self.root.join("config.lock")
    }

    /// The `script.json` file of a flow script run.
    #[must_use]
    pub fn script(&self) -> PathBuf {
        self.root.join("script.json")
    }

    /// The `config.local` file.
    #[must_use]
    pub fn config_local(&self) -> PathBuf {
        self.root.join("config.local")
    }

    /// The `events.jsonl` file.
    #[must_use]
    pub fn events(&self) -> PathBuf {
        self.root.join("events.jsonl")
    }

    /// The `metrics.parquet` file.
    #[must_use]
    pub fn metrics(&self) -> PathBuf {
        self.root.join("metrics.parquet")
    }

    /// The `stream.jsonl` file.
    #[must_use]
    pub fn stream(&self) -> PathBuf {
        self.root.join("stream.jsonl")
    }

    /// The `trace.log` file.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn trace_log(&self) -> PathBuf {
        self.root.join("trace.log")
    }

    /// The folder of the checkpoints.
    #[must_use]
    pub fn checkpoints(&self) -> PathBuf {
        checkpoints_in(&self.root)
    }

    /// The folder of the scratch folders of the steps (`work`). It holds worker job
    /// directories and no run output; a step's folder is created when the step starts, and removed when it succeeds.
    #[must_use]
    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// The folder of the reports.
    #[must_use]
    pub fn report(&self) -> PathBuf {
        self.root.join("report")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(r: Result<RunDir, Diagnostic>) -> String {
        r.unwrap_err().code().as_str().to_owned()
    }

    #[test]
    fn create_layout() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("a/run");
        let d = RunDir::create(&root).unwrap();
        assert!(d.checkpoints().is_dir());
        assert!(d.report().is_dir());
        assert_eq!(d.root(), root);
        assert_eq!(code(RunDir::create(&root)), "APP0501");
    }

    #[test]
    fn existing_empty_root_accepted() {
        let t = tempfile::tempdir().unwrap();
        let d = RunDir::create(t.path()).unwrap();
        assert!(d.checkpoints().is_dir());
    }

    #[test]
    fn non_empty_root_rejected() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("x"), b"x").unwrap();
        assert_eq!(code(RunDir::create(t.path())), "APP0501");
    }

    #[test]
    fn layout_names_match_getters() {
        let t = tempfile::tempdir().unwrap();
        let d = RunDir::create(&t.path().join("r")).unwrap();
        for p in [
            d.config_lock(),
            d.config_local(),
            d.script(),
            d.events(),
            d.metrics(),
            d.stream(),
            d.trace_log(),
            d.checkpoints(),
            d.report(),
            d.work(),
        ] {
            let name = p.file_name().unwrap().to_str().unwrap();
            assert!(LAYOUT.iter().any(|(n, _)| *n == name), "{name}");
        }
    }

    #[test]
    fn claim_twice_and_with_existing_checkpoints() {
        let t = tempfile::tempdir().unwrap();
        claim(t.path()).unwrap();
        assert_eq!(claim(t.path()).unwrap_err().code().as_str(), "APP0501");
        let u = tempfile::tempdir().unwrap();
        std::fs::create_dir(u.path().join("checkpoints")).unwrap();
        assert_eq!(claim(u.path()).unwrap_err().code().as_str(), "APP0501");
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test needs real threads to race the claim"
    )]
    fn claim_is_exclusive() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("race");
        let results: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| RunDir::create(&root))).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        for r in results.into_iter().filter(Result::is_err) {
            assert_eq!(r.unwrap_err().code().as_str(), "APP0501");
        }
    }
}
