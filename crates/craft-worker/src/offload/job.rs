//! The job files of contract `sc.offload.request` v1: the request, the status and the result,
//! and the job id.
//!
//! The far side writes `status.json` and `result.json`, so they are never trusted: they are
//! read with a size cap ([`JOB_FILE_CAP`]) and anything that is not the contract is
//! `WRK0214`. Unknown members are ignored, so an engine may add its own.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::codes;
use crate::pin::valid_name;

/// The `format` of a request.
pub const REQUEST_FORMAT: &str = "sc.offload.request";
/// The `version` of a request.
pub const REQUEST_VERSION: u32 = 1;
/// The largest `request.json`, `status.json` or `result.json` that is written or read, in
/// bytes.
pub const JOB_FILE_CAP: usize = 256 * 1024;

/// A blake3 hash as 64 lower-case hex digits.
pub type Hash = blake3::Hash;

/// True for 64 lower-case hex digits.
pub use craft_core::digest::is_hex as is_hex_hash;

/// A file named by content: `{ blake3, bytes }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// The blake3 hash, 64 lower-case hex digits.
    pub blake3: String,
    /// The size in bytes.
    pub bytes: u64,
}

impl FileRef {
    /// The reference of a file with hash `h` and `bytes` bytes.
    #[must_use]
    pub fn new(h: &Hash, bytes: u64) -> FileRef {
        FileRef {
            blake3: h.to_hex().to_string(),
            bytes,
        }
    }

    /// The hash.
    ///
    /// # Errors
    ///
    /// `WRK0214` when it is not 64 lower-case hex digits.
    pub fn hash(&self) -> Result<Hash, Diagnostic> {
        if !is_hex_hash(&self.blake3) {
            return Err(bad_file(format!(
                "`{}` is not a blake3 hash of 64 lower-case hex digits",
                clip(&self.blake3)
            )));
        }
        Hash::from_hex(&self.blake3).map_err(|e| bad_file(e.to_string()))
    }
}

/// The engine of a request or a result: `{ name, version }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineId {
    /// The engine name.
    pub name: String,
    /// The version the manifest pins (a git commit for our engines).
    pub version: String,
}

/// The limits of a request. Wall-clock time is a limit and never a budget; iterations is a
/// budget the engine places. `null` means none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The longest the job may run, in seconds; the far side stops it then.
    pub wall_s: Option<u64>,
    /// The most iterations the engine may run.
    pub iterations: Option<u64>,
}

/// The resources a request asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    /// GPUs; the engine takes free ones under a lock file.
    pub gpus: u32,
    /// CPU threads.
    pub threads: u32,
}

/// `request.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// [`REQUEST_FORMAT`].
    pub format: String,
    /// [`REQUEST_VERSION`].
    pub version: u32,
    /// The engine and the version its manifest pins.
    pub engine: EngineId,
    /// The input files by name.
    pub inputs: BTreeMap<String, FileRef>,
    /// The engine parameters. An engine fails with code `param` on a key it does not know.
    pub params: Map<String, Value>,
    /// The limits.
    pub limits: Limits,
    /// The resources.
    pub resources: Resources,
}

impl Request {
    /// A request of contract v1.
    #[must_use]
    pub fn new(
        engine: EngineId,
        inputs: BTreeMap<String, FileRef>,
        params: Map<String, Value>,
        limits: Limits,
        resources: Resources,
    ) -> Request {
        Request {
            format: REQUEST_FORMAT.to_owned(),
            version: REQUEST_VERSION,
            engine,
            inputs,
            params,
            limits,
            resources,
        }
    }

    /// The canonical bytes: compact JSON with sorted keys. The job id hashes them and
    /// `request.json` holds them.
    #[must_use]
    pub fn canonical(&self) -> Vec<u8> {
        // A request always serialises: every map key is a string.
        let v = serde_json::to_value(self).unwrap_or(Value::Null);
        craft_api::json::canonical_bytes(&v)
    }

    /// The job id: the blake3 hash of the canonical bytes.
    #[must_use]
    pub fn id(&self) -> JobId {
        JobId(blake3::hash(&self.canonical()).to_hex().to_string())
    }

    /// Reads a request from the bytes of `request.json`.
    ///
    /// # Errors
    ///
    /// `WRK0214` when it is too large or not a request of contract v1.
    pub fn parse(bytes: &[u8]) -> Result<Request, Diagnostic> {
        let r: Request = parse_capped("request.json", bytes)?;
        if r.format != REQUEST_FORMAT || r.version != REQUEST_VERSION {
            return Err(bad_file(format!(
                "request.json is `{}` v{}, not `{REQUEST_FORMAT}` v{REQUEST_VERSION}",
                clip(&r.format),
                r.version
            )));
        }
        for (name, f) in &r.inputs {
            check_name("input", name)?;
            f.hash()?;
        }
        Ok(r)
    }
}

/// A job id: 64 lower-case hex digits, the blake3 hash of the canonical request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(String);

impl JobId {
    /// The id in `s`.
    ///
    /// # Errors
    ///
    /// `WRK0232` when it is not 64 lower-case hex digits.
    pub fn parse(s: &str) -> Result<JobId, Diagnostic> {
        if is_hex_hash(s) {
            Ok(JobId(s.to_owned()))
        } else {
            Err(Diagnostic::new(
                codes::OFFLOAD_BAD_JOB_ID,
                format!("job id `{}` is not 64 lower-case hex digits", clip(s)),
            ))
        }
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The state of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Created, the engine has not reported yet.
    Queued,
    /// The engine runs.
    Running,
    /// Finished with a result.
    Done,
    /// Finished with a failure.
    Failed,
    /// Cancelled.
    Cancelled,
}

impl State {
    /// The name of the state in the contract.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Running => "running",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
        }
    }
}

/// The progress of a running job.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    /// The steps done.
    #[serde(default)]
    pub step: u64,
    /// The steps planned, when known.
    #[serde(default)]
    pub of: Option<u64>,
    /// The last metrics.
    #[serde(default)]
    pub metrics: BTreeMap<String, Value>,
}

/// `status.json`, written by rename by the engine (and by the runner at the start and on a
/// cancel). Times are seconds since the Unix epoch on the far side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// The state.
    pub state: State,
    /// The pid of the engine.
    #[serde(default)]
    pub pid: Option<u32>,
    /// When the engine started, in seconds since the Unix epoch by the clock of the far side.
    #[serde(default)]
    pub started: Option<f64>,
    /// When the status was written, as `started`.
    #[serde(default)]
    pub updated: Option<f64>,
    /// The progress.
    #[serde(default)]
    pub progress: Option<Progress>,
    /// A message for the user.
    #[serde(default)]
    pub message: Option<String>,
}

impl Status {
    /// Reads a status from the bytes of `status.json`.
    ///
    /// # Errors
    ///
    /// `WRK0214` when it is too large or not a status of contract v1.
    pub fn parse(bytes: &[u8]) -> Result<Status, Diagnostic> {
        parse_capped("status.json", bytes)
    }
}

/// `result.json`, written by rename by the engine when it ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobResult {
    /// `done`, `failed` or `cancelled`.
    pub state: State,
    /// The failure code of the engine: `version`, `param`, `gpu`, `wall` or its own.
    #[serde(default)]
    pub code: Option<String>,
    /// A message for the user.
    #[serde(default)]
    pub message: Option<String>,
    /// The engine that wrote it.
    pub engine: EngineId,
    /// The metrics.
    #[serde(default)]
    pub metrics: BTreeMap<String, Value>,
    /// The output files by name, put into the store by the engine.
    #[serde(default)]
    pub outputs: BTreeMap<String, FileRef>,
}

impl JobResult {
    /// Reads a result from the bytes of `result.json`.
    ///
    /// # Errors
    ///
    /// `WRK0214` when it is too large, not a result of contract v1, has a state that does not
    /// end a job, an output name outside `A-Z a-z 0-9 . _ -` or a hash that is not 64 hex digits.
    pub fn parse(bytes: &[u8]) -> Result<JobResult, Diagnostic> {
        let r: JobResult = parse_capped("result.json", bytes)?;
        if matches!(r.state, State::Queued | State::Running) {
            return Err(bad_file(format!(
                "result.json has state `{}`, which does not end a job",
                r.state.as_str()
            )));
        }
        for (name, f) in &r.outputs {
            check_name("output", name)?;
            if name == "result.json" || name.starts_with('.') {
                return Err(bad_file(format!(
                    "output name `{}` is taken: `result.json` and names that start with `.` are files of a fetch",
                    clip(name)
                )));
            }
            f.hash()?;
        }
        Ok(r)
    }
}

fn check_name(what: &str, name: &str) -> Result<(), Diagnostic> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(bad_file(format!(
            "{what} name `{}` is not valid: use A-Z a-z 0-9 . _ - and not `.` or `..`",
            clip(name)
        )))
    }
}

fn parse_capped<T: serde::de::DeserializeOwned>(what: &str, bytes: &[u8]) -> Result<T, Diagnostic> {
    if bytes.len() > JOB_FILE_CAP {
        return Err(bad_file(format!(
            "{what} has {} bytes, more than the cap of {JOB_FILE_CAP}",
            bytes.len()
        )));
    }
    serde_json::from_slice(bytes).map_err(|e| bad_file(format!("{what} is not valid: {e}")))
}

fn bad_file(msg: String) -> Diagnostic {
    Diagnostic::new(codes::OFFLOAD_BAD_JOB_FILE, msg)
}

/// At most 80 characters of untrusted text, for a message or a terminal: every control
/// character (a line break, an escape sequence) is written as its escape (`\n`, `\u{1b}`), so
/// text of the far side cannot move the cursor or start a new line.
pub(crate) fn clip(s: &str) -> String {
    let mut out = String::new();
    for (n, c) in s.chars().enumerate() {
        if n == 80 {
            out.push_str("...");
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// Untrusted text of any length with every control character written as its escape, as
/// `clip` does.
#[must_use]
pub fn printable(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let e: Vec<char> = if c.is_control() {
                c.escape_default().collect()
            } else {
                vec![c]
            };
            e
        })
        .collect()
}
