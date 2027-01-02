//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// The requested backend is not available and the kernel falls back to `cpu`.
pub(crate) const BACKEND: Code = Code::warning("KRN0001");
/// The requested backend is not available and no fallback is allowed.
pub(crate) const NO_FALLBACK: Code = Code::error("KRN0008");
/// The work budget is exhausted.
pub const BUDGET: Code = Code::error("KRN0002");
/// The job was cancelled.
pub const CANCELLED: Code = Code::error("KRN0003");
/// A command panicked.
pub(crate) const PANICKED: Code = Code::error("KRN0004");
/// The thread pool could not be created.
pub const POOL: Code = Code::error("KRN0005");
/// A building block got invalid input.
pub(crate) const INVALID: Code = Code::error("KRN0006");
/// A size limit is exceeded.
pub(crate) const LIMIT: Code = Code::error("KRN0007");
/// A value of the analysis store is out or half synced and was asked for again.
pub(crate) const ANALYSIS_BUSY: Code = Code::error("KRN0009");
/// An analysis returned from its sync behind the epoch of the database.
pub(crate) const ANALYSIS_BEHIND: Code = Code::error("KRN0010");
/// The analysis store holds a value of another type than the one its slot names.
pub(crate) const ANALYSIS_TYPE: Code = Code::error("KRN0011");

/// The sync of a kept analysis value before a step failed, and the value was dropped.
pub(crate) const ANALYSIS_SYNC: Code = Code::note("KRN0012");

/// A command failed and gave no error diagnostic (raised by `fail`; the prefix is the one of the
/// command crates, which share it).
pub const SILENT_FAILURE: Code = Code::error("APP0801");

/// A command that stores RC networks finds no RC corner to store them for.
pub const NO_RC_CORNER: Code = Code::error("APP1428");
/// A query of the library set ran on a design with no library.
pub const NO_LIBRARY: Code = Code::error("APP0802");

/// `equiv.clock` has no value, and the constraints name no clock port.
pub const EQUIV_CLOCK_MISSING: Code = Code::error("APP1001");
/// `equiv.clock` is neither `["none"]` nor pairs of a port and an edge.
pub const EQUIV_CLOCK_BAD: Code = Code::error("APP1002");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQUIV_CLOCK_MISSING,
        summary: "equiv.clock has no value",
        explanation: "An equivalence command needs the clocks of the run: `equiv.clock` is empty, and the constraints of the design have no `create_clock` on a port. Give `[\"none\"]` for a design without a register, a port of the top module and its edge for each clock, for example `[\"clk_i\", \"posedge\"]`, or read the constraints before the check. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_CLOCK_BAD,
        summary: "equiv.clock is not none or ports with edges",
        explanation: "The knob `equiv.clock` is a list of one entry, `none`, or of pairs: a port name and `posedge` or `negedge`, one pair for each edge of each clock. The message names what is wrong. Severity: error.",
    },
    CodeInfo {
        code: NO_RC_CORNER,
        summary: "no RC corner to store networks for",
        explanation: "`route.extract` or `io.read_spef` was given no `rc_corner` and the design has no corner, whose RC corner is the default. Load the libraries with `lib.load` or name the RC corner. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "no library is loaded",
        explanation: "A command that reads the compiled libraries of the design ran when the design has none. Run `lib.load` first. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SILENT_FAILURE,
        summary: "command failed without a diagnostic",
        explanation: "A command failed, but it returned no error diagnostic. This is an internal error: a command must explain every failure. The message names the command's work. Report it with the inputs. Severity: error.",
    },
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
    CodeInfo {
        code: ANALYSIS_BUSY,
        summary: "analysis asked for while it is leased or half synced",
        explanation: "The analysis store keeps one value per analysis type. A lease takes the value out for one holder and gives it back at a serial point; until then, and after a sync that failed, the value is not there to read or to lease again. A command asked for the analysis in that state, which is a bug of the command: a lease must be given back before the next request. A debug build stops at the call instead. The message names the analysis. Severity: error.",
    },
    CodeInfo {
        code: ANALYSIS_BEHIND,
        summary: "analysis is behind the database after its sync",
        explanation: "An analysis reported that it is synced to the database, and its own epoch is not the epoch of the database. The store never serves such a value. The message names the analysis and the two epochs. This is a bug of the analysis. Severity: error.",
    },
    CodeInfo {
        code: ANALYSIS_TYPE,
        summary: "analysis store holds a value of another type",
        explanation: "The slot that the analysis store keeps for an analysis type holds a value or a key of another type. The store never falls back to another value. The message names the analysis. This is a bug of the store. Severity: error.",
    },
    CodeInfo {
        code: ANALYSIS_SYNC,
        summary: "analysis value dropped before the step: its sync failed",
        explanation: "A value of the analysis store stayed from a step before and was synced to \
                      the database before the step that reads it started, and the sync returned \
                      an error other than a cancel. The store dropped the value, and the step \
                      builds a new one when it asks for it. The message names the analysis and \
                      the code of the error. The result of the step does not change. \
                      Severity: note.",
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
            assert!(
                c.code.as_str().starts_with("KRN")
                    || ["APP0801", "APP0802", "APP1001", "APP1002", "APP1428"]
                        .contains(&c.code.as_str())
            );
            assert!(seen.insert(c.code.as_str().to_owned()), "duplicate");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
        }
        assert_eq!(CODES.len(), 17);
    }
}
