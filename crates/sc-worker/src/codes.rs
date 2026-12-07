//! The diagnostic codes of this crate.
//!
//! `WRK00xx` are worker pins and `WRK01xx` are worker runs. Cancellation is `KRN0003` of
//! `sc-kernel`.

use sc_api::diag::{Code, CodeInfo};

/// A worker is not pinned.
pub const NOT_PINNED: Code = Code::error("WRK0001");
/// The worker manifest is not valid.
pub const MANIFEST_INVALID: Code = Code::error("WRK0002");
/// A worker binary does not match its pin.
pub const DIGEST_MISMATCH: Code = Code::error("WRK0003");
/// A worker cannot start.
pub const CANNOT_START: Code = Code::error("WRK0101");
/// A worker crashed.
pub const CRASHED: Code = Code::error("WRK0102");
/// The hang guard was reached.
pub const HANG_GUARD: Code = Code::error("WRK0103");
/// A declared output file is missing.
pub const OUTPUT_MISSING: Code = Code::error("WRK0104");
/// The job directory cannot be created, read or removed.
pub const JOB_DIR: Code = Code::error("WRK0105");
/// A request file or task name is not valid.
pub const BAD_NAME: Code = Code::error("WRK0106");
/// A command ran without a scratch folder for worker jobs.
pub const NO_SCRATCH: Code = Code::error("WRK0107");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NOT_PINNED,
        summary: "worker not pinned",
        explanation: "A step needs a worker (an external binary) that the worker manifest does \
                      not list, or no manifest is loaded. The manifest is the file named by the \
                      `SC_WORKERS` environment variable, else the `workers.json` of a release \
                      archive next to the executable. Point `SC_WORKERS` at a `workers.json` \
                      that lists the worker. Severity: error.",
    },
    CodeInfo {
        code: MANIFEST_INVALID,
        summary: "worker manifest not valid",
        explanation: "The worker manifest cannot be read or is not valid. It must be a JSON \
                      object with `format` 1 and a `workers` table. Each worker has a \
                      `path` (absolute, or relative to the directory of the manifest), a `version` and a 64 digit lower-case hex `blake3`. Worker names use only `A-Z a-z 0-9 . _ -` and \
                      are not `.` or `..`. Unknown fields are not allowed. Fix the manifest. Severity: error.",
    },
    CodeInfo {
        code: DIGEST_MISMATCH,
        summary: "worker binary does not match its pin",
        explanation: "The blake3 digest of the worker binary differs from the digest in the \
                      manifest. The worker was not started. Install the pinned binary, or \
                      update the manifest. Severity: error.",
    },
    CodeInfo {
        code: CANNOT_START,
        summary: "worker cannot start",
        explanation: "The pinned worker binary cannot be read or started. The message names \
                      the path. Check that the file exists and is executable. Severity: error.",
    },
    CodeInfo {
        code: CRASHED,
        summary: "worker crashed",
        explanation: "The worker process ended on a signal. The payload holds the signal, the \
                      last 4096 bytes of its standard error and the job directory, which is \
                      kept. This is a bug in the worker or its input. Severity: error.",
    },
    CodeInfo {
        code: HANG_GUARD,
        summary: "hang guard reached",
        explanation: "The worker ran longer than the `worker.hang_guard` knob allows, so it \
                      was killed and the step failed. The guard measures wall-clock time and \
                      never changes a result. Raise the knob if the job is slow. The job \
                      directory is kept. Severity: error.",
    },
    CodeInfo {
        code: OUTPUT_MISSING,
        summary: "declared output file missing",
        explanation: "The worker ended without writing an output file that the request \
                      declared. The message names the file and the payload holds the last 4096 \
                      bytes of standard error. The job directory is kept. Severity: error.",
    },
    CodeInfo {
        code: JOB_DIR,
        summary: "job directory error",
        explanation: "The job directory `<worker>-<task>` in the scratch directory cannot be \
                      created, read or removed, or it already exists. Each task name must be \
                      used once per scratch directory. Severity: error.",
    },
    CodeInfo {
        code: BAD_NAME,
        summary: "request file or task name not valid",
        explanation: "A task, input file or output name is empty, is `.` or `..`, has a \
                      character outside `A-Z a-z 0-9 . _ -`, or is `stdin`, `stdout` or \
                      `stderr` used as a file; or a file or output name is used twice, or an output has \
                      the name of an input file. Nothing was started. Rename it. Severity: error.",
    },
    CodeInfo {
        code: NO_SCRATCH,
        summary: "no scratch folder for worker jobs",
        explanation: "A command that runs a worker found no scratch folder in its environment. \
                      The flow runner gives every step one, so the command ran outside a \
                      session that does. Run it through a session, or set `Env::scratch` to an \
                      existing folder. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_registered_once_and_end_with_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("WRK"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            assert!(c.explanation.ends_with("Severity: error."), "{s}");
        }
        assert_eq!(CODES.len(), 10);
    }
}
