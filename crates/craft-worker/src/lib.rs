//! Worker processes: pinned external binaries (solvers) that run one job per process.
//!
//! - Pins: [`Workers`] loads the worker manifest and checks each binary's blake3 digest
//!   once before its first start. [`Workers::identity`] lists the versions and digests
//!   for the identity tuple.
//! - Exchange: an [`Exchange`] builds a [`Request`] (arguments, standard input, files) and
//!   reads a [`Response`]. It places the semantic [`Budgets`], and maps a budget stop to
//!   [`Outcome::Exhausted`].
//! - Runs: [`run()`] starts the worker in a job directory with a cleared environment, polls
//!   for cancellation and the hang guard, and kills the process when either fires.
//!
//! - Processes: [`Process`] and [`watch`] supervise any child (process group, wall-clock limit,
//!   memory cap over the group, cancellation); [`run()`] is built on them.
//!
//! - Offload: [`offload`] runs a job of an engine on another host (a content-addressed store,
//!   a job directory, the local and ssh transports). Local workers do not use it.
//!
//! The hang guard is wall-clock time. It fails the step and never reaches a result.

pub mod codes;
pub mod exchange;
pub mod knobs;
pub mod offload;
pub mod pin;
pub mod proc;
pub mod run;

pub use codes::CODES;
pub use exchange::{BudgetKind, Budgets, Exchange, Outcome, Request, Response, STREAM_LIMIT};
pub use knobs::WorkerKnobs;
pub use pin::{WorkerPin, Workers, digest_file};
pub use proc::{Collector, MEMORY_POLL, Process, Watch, Watched, Watching, capture, watch};
pub use run::{Limits, WorkerEnv, run};
