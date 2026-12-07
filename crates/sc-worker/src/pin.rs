//! Worker pins: which binaries may run, found through the worker manifest.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use serde::Deserialize;

use crate::codes;

/// A pinned worker: its path, version and blake3 digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerPin {
    /// The worker name.
    pub name: String,
    /// The path of the binary: absolute, or the manifest's path joined to the directory of the
    /// manifest.
    pub path: PathBuf,
    /// The version text.
    pub version: String,
    /// The blake3 digest of the binary, as 64 lower-case hex digits.
    pub blake3: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u64,
    workers: BTreeMap<String, ManifestEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    path: PathBuf,
    version: String,
    blake3: String,
}

/// Where a release archive keeps its manifest, below the directory of the executable and below
/// its parent (`libexec/siliconcraft/workers.json`).
const BUNDLED_MANIFEST: [&str; 2] = [
    "libexec/siliconcraft/workers.json",
    "../libexec/siliconcraft/workers.json",
];

/// The file name of `p`: diagnostics name files this way, never by absolute path, so run
/// outputs do not depend on the machine.
pub(crate) fn base(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// True for a non-empty name of `A-Z a-z 0-9 . _ -` that is not `.` or `..`.
pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The blake3 digest of the file at `path`, as 64 lower-case hex digits. Pin checks outside
/// this crate (the equivalence tools) compare against it.
///
/// # Errors
///
/// The error of the operating system when the file cannot be read.
pub fn digest_file(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// The set of pinned workers.
///
/// The digest of a binary is checked once per set, before its first start. Clones share
/// the record of checked binaries.
#[derive(Clone, Debug, Default)]
pub struct Workers {
    pins: BTreeMap<String, WorkerPin>,
    manifest: Option<PathBuf>,
    verified: Arc<Mutex<BTreeSet<String>>>,
}

impl Workers {
    /// Loads the worker manifest `workers.json`.
    ///
    /// # Errors
    ///
    /// `WRK0002` when the file cannot be read or is not valid: bad JSON, an unknown field,
    /// an empty path, a digest that is not 64 lower-case hex digits, a worker name outside
    /// `A-Z a-z 0-9 . _ -` or a format other than 1. A relative `path` is relative to the
    /// directory of the manifest.
    pub fn from_manifest(path: &Path) -> Result<Workers, Diagnostic> {
        let bad = |why: String| {
            Diagnostic::new(
                codes::MANIFEST_INVALID,
                format!("worker manifest {}: {why}", base(path)),
            )
        };
        let text = std::fs::read_to_string(path).map_err(|e| bad(format!("cannot read: {e}")))?;
        let m: Manifest = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
        if m.format != 1 {
            return Err(bad(format!(
                "format {} is not supported, expected 1",
                m.format
            )));
        }
        let base_dir = path.parent().unwrap_or_else(|| Path::new(""));
        let mut pins = BTreeMap::new();
        for (name, e) in m.workers {
            if !valid_name(&name) {
                return Err(bad(format!("worker name `{name}` is not valid")));
            }
            if e.path.as_os_str().is_empty() {
                return Err(bad(format!("path of `{name}` is empty")));
            }
            let path = base_dir.join(e.path);
            if !is_digest(&e.blake3) {
                return Err(bad(format!(
                    "blake3 of `{name}` is not 64 lower-case hex digits"
                )));
            }
            pins.insert(
                name.clone(),
                WorkerPin {
                    name,
                    path,
                    version: e.version,
                    blake3: e.blake3,
                },
            );
        }
        Ok(Workers {
            pins,
            manifest: Some(path.to_owned()),
            verified: Arc::default(),
        })
    }

    /// Loads the worker manifest of the process: the file named by the `SC_WORKERS`
    /// environment variable, else the manifest of a release archive next to the executable
    /// (see [`Workers::locate`]). With neither, the set is empty.
    ///
    /// # Errors
    ///
    /// `WRK0002` as for [`Workers::from_manifest`].
    pub fn from_env() -> Result<Workers, Diagnostic> {
        let exe = std::env::current_exe().ok();
        Workers::locate(std::env::var_os("SC_WORKERS").as_deref(), exe.as_deref())
    }

    /// Finds the manifest. A set `SC_WORKERS` (`var`) always wins, also when it is empty or the
    /// file is missing. Otherwise, with symlinks of `exe` resolved, the first of `<dir of exe>/libexec/siliconcraft/workers.json`
    /// and `<dir of exe>/../libexec/siliconcraft/workers.json` that exists is loaded. With none
    /// the set is empty.
    ///
    /// # Errors
    ///
    /// `WRK0002` as for [`Workers::from_manifest`].
    pub fn locate(var: Option<&OsStr>, exe: Option<&Path>) -> Result<Workers, Diagnostic> {
        if let Some(p) = var {
            return Workers::from_manifest(Path::new(p));
        }
        // `current_exe` is not resolved on every platform (macOS keeps a symlink the process was
        // started through), so the manifest is looked for beside the real file.
        let real = exe.and_then(|e| e.canonicalize().ok());
        let dir = real.as_deref().or(exe).and_then(Path::parent);
        for rel in BUNDLED_MANIFEST {
            if let Some(m) = dir.map(|d| d.join(rel)).filter(|m| m.is_file()) {
                return Workers::from_manifest(&m);
            }
        }
        Ok(Workers::default())
    }

    /// The pin of `name`.
    ///
    /// # Errors
    ///
    /// `WRK0001` when the worker is not listed. The message names `SC_WORKERS` when no
    /// manifest is loaded.
    pub fn pin(&self, name: &str) -> Result<&WorkerPin, Diagnostic> {
        self.pins.get(name).ok_or_else(|| {
            let why = match &self.manifest {
                Some(p) => format!("it is not listed in {}", base(p)),
                None => "no worker manifest is loaded; set SC_WORKERS to a workers.json".to_owned(),
            };
            Diagnostic::new(
                codes::NOT_PINNED,
                format!("worker `{name}` is not pinned: {why}"),
            )
        })
    }

    /// The identity of the pins: worker name to `<version> blake3:<hex>`.
    #[must_use]
    pub fn identity(&self) -> BTreeMap<String, String> {
        self.pins
            .iter()
            .map(|(n, p)| (n.clone(), format!("{} blake3:{}", p.version, p.blake3)))
            .collect()
    }

    /// The pin of `name`, after the digest of its binary was checked (once per set).
    pub(crate) fn verified_pin(&self, name: &str) -> Result<&WorkerPin, Diagnostic> {
        let pin = self.pin(name)?;
        if self.is_verified(name) {
            return Ok(pin);
        }
        let digest = digest_file(&pin.path).map_err(|e| {
            Diagnostic::new(
                codes::CANNOT_START,
                format!(
                    "worker `{name}` cannot be read (binary {}): {e}",
                    base(&pin.path)
                ),
            )
        })?;
        if digest != pin.blake3 {
            return Err(Diagnostic::new(
                codes::DIGEST_MISMATCH,
                format!(
                    "worker `{name}` (binary {}) does not match its pinned blake3 digest",
                    base(&pin.path)
                ),
            ));
        }
        self.verified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned());
        Ok(pin)
    }

    fn is_verified(&self, name: &str) -> bool {
        self.verified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(name)
    }
}
