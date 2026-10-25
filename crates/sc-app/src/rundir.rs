//! The run directory: the one place a run writes its files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;

use crate::codes::RUN_DIR_IN_USE;

/// The entries of a run directory: the name and a one-line purpose.
pub const LAYOUT: &[(&str, &str)] = &[
    (
        "config.lock",
        "The semantic knobs, step hashes, input digests and identity of the run.",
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
    ("checkpoints", "One checkpoint file per step."),
    ("report", "Reports of the run."),
];

/// A run directory that this process has claimed.
#[derive(Debug, Clone)]
pub struct RunDir {
    root: PathBuf,
}

fn io_error(what: &str, path: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::error(
        sc_io::IO0002,
        format!("cannot {what} `{}`: {e}", path.display()),
    )
}

fn in_use(path: &Path, why: &str) -> Diagnostic {
    Diagnostic::error(
        RUN_DIR_IN_USE,
        format!("run directory `{}` is in use: {why}", path.display()),
    )
}

impl RunDir {
    /// Claims `root` as the run directory and creates its `checkpoints` and `report` folders.
    ///
    /// The parent is created if needed. An existing empty `root` is accepted, so a build
    /// system can create it first. The claim is the creation of `root/checkpoints`, which only
    /// one process can win.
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
        let dir = Self {
            root: root.to_path_buf(),
        };
        let checkpoints = dir.checkpoints();
        match std::fs::create_dir(&checkpoints) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return Err(in_use(root, "another run claimed it"));
            }
            Err(e) => return Err(io_error("create", &checkpoints, &e)),
        }
        let report = dir.report();
        std::fs::create_dir(&report).map_err(|e| io_error("create", &report, &e))?;
        Ok(dir)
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

    /// The folder of the checkpoints.
    #[must_use]
    pub fn checkpoints(&self) -> PathBuf {
        self.root.join("checkpoints")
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
        r.unwrap_err().code.as_str().to_owned()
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
            d.events(),
            d.metrics(),
            d.checkpoints(),
            d.report(),
        ] {
            let name = p.file_name().unwrap().to_str().unwrap();
            assert!(LAYOUT.iter().any(|(n, _)| *n == name), "{name}");
        }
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
            assert_eq!(r.unwrap_err().code.as_str(), "APP0501");
        }
    }
}
