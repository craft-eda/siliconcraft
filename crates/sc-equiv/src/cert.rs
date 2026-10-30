//! The certificate check: runs the pinned certifaiger through the `Runner` and maps the
//! judged result to the codes of this crate.

use std::path::Path;

use sc_api::diag::Diagnostic;

use crate::codes::{EQV0006, EQV0009, EQV0010, EQV0013};
use crate::runner::{Capture, Invocation, Limits, Runner, StopReason, Tool};

pub use sc_equiv_cert as checker;
use sc_equiv_cert::certifaiger::{CertOutcome, CertReport, Obligation, invocation, judge};

/// Standard output of the checker is kept up to this size. A larger output is `EQV0009`.
const STDOUT_CAP: usize = 4 << 20;
/// Standard error of the checker is kept up to this size.
const STDERR_CAP: usize = 64 << 10;

/// Checks `witness` against `model` with the pinned certifaiger and writes the checker log to
/// `log`.
///
/// The log is written for every judged run: accepted, rejected or unknown. Cost: one process
/// run; the judge is linear in the output.
///
/// # Errors
///
/// - `EQV0006` when the checker rejects the certificate; the message names the obligations.
/// - `EQV0009` when the output is not one the judge knows, or was cut at the output cap.
/// - `EQV0010` when the tool was stopped at its time or memory limit, or cancelled.
/// - `EQV0013` when the log cannot be written.
/// - `EQV0008` from the runner when the tool is unavailable.
pub fn check(
    runner: &dyn Runner,
    model: &Path,
    witness: &Path,
    log: &Path,
    limits: &Limits,
) -> Result<CertReport, Diagnostic> {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_owned());
    let (args, _expect) = invocation(&abs(model), &abs(witness));
    let cwd = log
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| Path::new(".").to_owned(), Path::to_owned);
    let inv = Invocation {
        tool: Tool::Certifaiger,
        args,
        cwd,
        stdout: Capture::Memory {
            cap_bytes: STDOUT_CAP,
        },
        stderr: Capture::Memory {
            cap_bytes: STDERR_CAP,
        },
    };
    let res = runner.run(&inv, limits)?;
    if let Some(why) = res.stopped {
        let what = match why {
            StopReason::Time => format!("the time limit of {:?}", limits.time),
            StopReason::Memory => format!("the memory limit of {} bytes", limits.memory_bytes),
            StopReason::Cancelled => "a cancellation".to_owned(),
        };
        return Err(Diagnostic::new(
            EQV0010,
            format!("the certificate checker was stopped at {what}"),
        ));
    }
    let report = judge(res.exit, &res.stdout, &res.stderr);
    std::fs::write(log, report.log()).map_err(|e| {
        Diagnostic::new(
            EQV0013,
            format!(
                "cannot write the checker log {}: {e}",
                log.file_name()
                    .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
            ),
        )
    })?;
    if res.truncated {
        return Err(Diagnostic::new(
            EQV0009,
            format!(
                "the certificate checker printed more than {STDOUT_CAP} bytes; its output was cut"
            ),
        ));
    }
    match &report.outcome {
        CertOutcome::Accepted => Ok(report),
        CertOutcome::Rejected { failed } => {
            let names: Vec<&str> = failed.iter().map(Obligation::name).collect();
            Err(Diagnostic::new(
                EQV0006,
                format!(
                    "the certificate checker rejected the certificate: {} failed",
                    names.join(", ")
                ),
            ))
        }
        CertOutcome::Unknown(why) => Err(Diagnostic::new(
            EQV0009,
            format!("the certificate checker gave an unknown result: {why}"),
        )),
    }
}
