//! The `Runner` trait for external processes.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use sc_api::diag::Diagnostic;

/// An external tool of this slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// The pinned slang driver.
    SlangDriver,
    /// The pinned certifaiger.
    Certifaiger,
    /// The pinned rIC3 model checker, an untrusted search engine.
    Ric3,
}

/// Where a stream of the process goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Capture {
    /// Keep at most `cap_bytes` in memory; the rest sets `ProcessResult::truncated`.
    Memory {
        /// The cap in bytes.
        cap_bytes: usize,
    },
    /// Write to a file.
    File(PathBuf),
}

/// One call of a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The tool.
    pub tool: Tool,
    /// The arguments.
    pub args: Vec<OsString>,
    /// Variables set in addition to `LC_ALL=C` and `TZ=UTC`; the environment is otherwise empty.
    pub env: Vec<(OsString, OsString)>,
    /// The working directory.
    pub cwd: PathBuf,
    /// Standard output.
    pub stdout: Capture,
    /// Standard error.
    pub stderr: Capture,
}

/// The limits of one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Wall time.
    pub time: Duration,
    /// Memory in bytes.
    pub memory_bytes: u64,
}

/// Why a process was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The time limit.
    Time,
    /// The memory limit.
    Memory,
    /// The caller cancelled.
    Cancelled,
}

/// The outcome of one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessResult {
    /// The exit code, `None` after a signal.
    pub exit: Option<i32>,
    /// Captured standard output (empty for a file capture).
    pub stdout: Vec<u8>,
    /// Captured standard error (empty for a file capture).
    pub stderr: Vec<u8>,
    /// A memory capture hit its cap.
    pub truncated: bool,
    /// Wall time.
    pub wall: Duration,
    /// Peak resident memory, if known.
    pub peak_rss_bytes: Option<u64>,
    /// Set when the runner stopped the process.
    pub stopped: Option<StopReason>,
}

/// Who and what a tool is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolIdentity {
    /// The resolved path.
    pub path: PathBuf,
    /// The version string the tool reports.
    pub version: String,
    /// BLAKE3 of the binary, in hex.
    pub blake3: String,
}

/// Runs external tools.
pub trait Runner: Sync {
    /// Find a tool and identify it.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the tool cannot be found or identified.
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic>;

    /// Run a tool within the limits.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the tool cannot be started, or `EQV0018` when the requested tree
    /// memory limit is unsupported on the platform.
    fn run(&self, inv: &Invocation, limits: &Limits) -> Result<ProcessResult, Diagnostic>;

    /// A solver in this process for the checker of the engine `cones`, in place of the pinned tools:
    /// for tests that have none. Without a proof checker behind it, it certifies nothing.
    #[cfg(any(test, feature = "testing"))]
    fn solver(&self) -> Option<&dyn sc_equiv_cert::solver::Solver> {
        None
    }
}
