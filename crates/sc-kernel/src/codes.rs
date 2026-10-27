//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The requested backend is not available and the kernel falls back to `cpu`.
pub(crate) const BACKEND: Code = Code::warning("KRN0001");
/// The requested backend is not available and no fallback is allowed.
pub(crate) const NO_FALLBACK: Code = Code::error("KRN0008");
/// The work budget is exhausted.
pub(crate) const BUDGET: Code = Code::error("KRN0002");
/// The job was cancelled.
pub(crate) const CANCELLED: Code = Code::error("KRN0003");
/// A command panicked.
pub(crate) const PANICKED: Code = Code::error("KRN0004");
/// The thread pool could not be created.
pub const POOL: Code = Code::error("KRN0005");
/// A building block got invalid input.
pub(crate) const INVALID: Code = Code::error("KRN0006");
/// A size limit is exceeded.
pub(crate) const LIMIT: Code = Code::error("KRN0007");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BACKEND,
        summary: "requested backend not available, using cpu",
        explanation: "Reported by backend selection when the backend named by the \
                      `kernel.backend.<kernel>` knob is not built in or has no device on this \
                      machine. The kernel falls back to `cpu`. Choose another backend, or use \
                      `cpu`. Severity: warning.",
    },
    CodeInfo {
        code: NO_FALLBACK,
        summary: "requested backend not available, no fallback allowed",
        explanation: "Reported by backend selection when the backend named by the \
                      `kernel.backend.<kernel>` knob is not built in or has no device on this \
                      machine, and `--hermetic` forbids the fallback or the kernel has no `cpu` \
                      backend. Choose another backend, or use `cpu`. Severity: error.",
    },
    CodeInfo {
        code: BUDGET,
        summary: "work budget exhausted",
        explanation: "The job used more work units than its budget allows. Budgets count work \
                      units, not time, so the same input fails at the same point on every machine. \
                      Raise the budget knob or reduce the input. Severity: error.",
    },
    CodeInfo {
        code: CANCELLED,
        summary: "job cancelled",
        explanation: "The job was cancelled, and a step that checks the job stopped with this \
                      code. Run it again if the result is still needed. Severity: error.",
    },
    CodeInfo {
        code: PANICKED,
        summary: "command panicked",
        explanation: "A command panicked, and the guard around it turned the panic into this \
                      diagnostic. The message carries the panic text. This is a bug in the \
                      command. Severity: error.",
    },
    CodeInfo {
        code: POOL,
        summary: "thread pool could not be created",
        explanation: "The operating system refused to start the worker threads. Lower the thread \
                      count knob or raise the process thread limit. Severity: error.",
    },
    CodeInfo {
        code: INVALID,
        summary: "invalid input to a building block",
        explanation: "Reported by a kernel building block that got input it cannot process, such \
                      as lengths that do not match or a value outside its range. The message names \
                      the argument. This is a bug in the caller. Severity: error.",
    },
    CodeInfo {
        code: LIMIT,
        summary: "a size limit is exceeded",
        explanation: "Reported by a kernel building block when valid input is too large for its \
                      data layout, such as more than `u32::MAX` items where offsets are `u32`. The \
                      message names the limit. Split the input or reduce its size. \
                      Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn kernel_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("KRN"));
            assert!(seen.insert(c.code.as_str().to_owned()), "duplicate");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
        }
        assert_eq!(CODES.len(), 8);
    }
}
