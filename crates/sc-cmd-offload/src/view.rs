//! The outputs of the offload commands.

use std::collections::BTreeMap;

use craft_worker::offload::{Fetched, JobState};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// A file named by content.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FileView {
    /// The blake3 hash, 64 lower-case hex digits.
    pub blake3: String,
    /// The size in bytes.
    pub bytes: u64,
}

/// The state of a job.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JobView {
    /// The job id.
    pub job: String,
    /// The host alias.
    pub host: String,
    /// `queued`, `running`, `done`, `failed`, `cancelled`, `died` or `wall_limit`.
    pub phase: String,
    /// True when the engine process lives.
    pub alive: bool,
    /// The engine pid.
    pub pid: Option<u32>,
    /// Seconds since the engine started, by the clock of the far side.
    pub elapsed_s: Option<u64>,
    /// The engine of the request.
    pub engine: Option<String>,
    /// The engine version of the request.
    pub engine_version: Option<String>,
    /// The steps done.
    pub step: Option<u64>,
    /// The steps planned.
    pub of: Option<u64>,
    /// The message of the result, else of the status.
    pub message: Option<String>,
    /// The failure code of the result.
    pub code: Option<String>,
    /// The metrics of the result, else the last progress metrics.
    pub metrics: BTreeMap<String, Value>,
    /// The outputs of the result.
    pub outputs: BTreeMap<String, FileView>,
    /// The last bytes of `log.txt`.
    pub log_tail: String,
}

impl JobView {
    /// The view of `s` on host `host`.
    #[must_use]
    pub fn of(host: &str, s: &JobState) -> JobView {
        let progress = s.status.as_ref().and_then(|x| x.progress.as_ref());
        JobView {
            job: s.id.to_string(),
            host: host.to_owned(),
            phase: s.phase.as_str().to_owned(),
            alive: s.alive,
            pid: s.pid,
            elapsed_s: s.elapsed_s,
            engine: s.request.as_ref().map(|r| r.engine.name.clone()),
            engine_version: s.request.as_ref().map(|r| r.engine.version.clone()),
            step: progress.map(|p| p.step),
            of: progress.and_then(|p| p.of),
            message: s
                .result
                .as_ref()
                .and_then(|r| r.message.clone())
                .or_else(|| s.status.as_ref().and_then(|x| x.message.clone())),
            code: s.result.as_ref().and_then(|r| r.code.clone()),
            metrics: s.result.as_ref().map_or_else(
                || progress.map(|p| p.metrics.clone()).unwrap_or_default(),
                |r| r.metrics.clone(),
            ),
            outputs: s
                .result
                .as_ref()
                .map(|r| {
                    r.outputs
                        .iter()
                        .map(|(k, f)| {
                            (
                                k.clone(),
                                FileView {
                                    blake3: f.blake3.clone(),
                                    bytes: f.bytes,
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            log_tail: s.log_tail.clone(),
        }
    }
}

/// One fetched output.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FetchedView {
    /// The output name.
    pub name: String,
    /// The local file.
    pub path: String,
    /// The blake3 hash.
    pub blake3: String,
    /// The size in bytes.
    pub bytes: u64,
    /// False when the local file already had this content.
    pub copied: bool,
}

impl FetchedView {
    /// The view of `f`.
    #[must_use]
    pub fn of(f: &Fetched) -> FetchedView {
        FetchedView {
            name: f.name.clone(),
            path: f.path.display().to_string(),
            blake3: f.file.blake3.clone(),
            bytes: f.file.bytes,
            copied: f.copied,
        }
    }
}
