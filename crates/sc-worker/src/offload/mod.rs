//! Offload: run a job of an engine on another host that has none of our files.
//!
//! - [`config`]: the host configuration and the engine manifest (TOML, outside the
//!   repository).
//! - [`transport`]: the far side, [`Local`] (this machine) or [`Ssh`] (the system `ssh` and
//!   `rsync`).
//! - [`store`]: the content-addressed store `<root>/cas/<blake3>` of the far side.
//! - [`input`]: the inputs of a request: local files, objects of the store, outputs of a
//!   done job.
//! - [`job`]: the files of contract `sc.offload.request` v1 and the job id.
//! - [`run`]: submit, probe, wait, cancel, fetch and clean.
//!
//! The local workers of this crate (`run()`) do not use any of it.

pub mod config;
pub mod input;
pub mod job;
pub mod run;
pub mod store;
pub mod transport;

pub use config::{ConfigFile, Engine, Host, HostConfig, config_path};
pub use input::{InputInfo, InputSpec, Prepared, Source, prepare};
pub use job::{
    EngineId, FileRef, Hash, JobId, JobResult, Limits, Request, Resources, State, Status,
};
pub use run::{
    Fetched, JobState, Phase, Submission, Submitted, cancel, clean, fetch, outcome, probe, status,
    submit, wait,
};
pub use store::{Staged, Store, hash_file};
pub use transport::{Limits as TransportLimits, Local, Output, Ssh, SshConfig, Transport};
