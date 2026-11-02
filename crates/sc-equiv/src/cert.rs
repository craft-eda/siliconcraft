//! The certificate check: runs the pinned certifaiger through the `Runner` and maps the
//! judged result to the codes of this crate.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;

use crate::codes::{EQV0006, EQV0009, EQV0010, EQV0013, EQV0014, EQV0015};
use crate::runner::{Capture, Invocation, Limits, Runner, StopReason, Tool};

pub use sc_equiv_cert as checker;
use sc_equiv_cert::certifaiger::{CertOutcome, CertReport, Obligation, invocation, judge};

/// Standard output of the checker is kept up to this size, after the witness lines (`v `) of
/// the SAT solver are dropped. A larger output is `EQV0014`.
const STDOUT_CAP: usize = 4 << 20;
/// A line of standard output longer than this is not output of the checker.
const LINE_CAP: usize = 64 << 10;
/// Standard error of the checker is kept up to this size. A larger output is `EQV0014`.
const STDERR_CAP: usize = 64 << 10;
/// The directory of one run: the temporary files of the checker, removed after the run.
const TMP_DIR: &str = "checker-tmp";

/// Removes the temporary directory of a run when it goes out of scope, also on an early return.
struct TmpDir(PathBuf);

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn io_diag(what: &str, p: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(EQV0013, format!("cannot {what} {}: {e}", file_name(p)))
}

/// Reads the captured standard output without its witness lines (`v ...`, printed by the SAT
/// solver for a satisfiable instance and as long as the instance). Returns the kept bytes and
/// whether the output was cut at a cap.
fn read_stdout(path: &Path) -> std::io::Result<(Vec<u8>, bool)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut kept = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut reader)
            .take(LINE_CAP as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok((kept, false));
        }
        if line.len() > LINE_CAP {
            return Ok((kept, true));
        }
        if line.starts_with(b"v ") || line == b"v\n" {
            continue;
        }
        kept.extend_from_slice(&line);
        if kept.len() > STDOUT_CAP {
            return Ok((kept, true));
        }
    }
}

/// What stopped the tool, and the code for it.
fn stop_text(why: StopReason, limits: &Limits) -> (String, sc_api::diag::Code) {
    match why {
        StopReason::Time => (format!("the time limit of {:?}", limits.time), EQV0010),
        StopReason::Memory => (
            format!("the memory limit of {} bytes", limits.memory_bytes),
            EQV0010,
        ),
        StopReason::Cancelled => ("a cancellation".to_owned(), EQV0015),
    }
}

/// Checks `witness` against `model` with the pinned certifaiger and writes the checker log to
/// `log`, replacing the file of an earlier run.
///
/// The checker runs with `TMPDIR` set to a fresh directory next to `log`, removed after the
/// run whatever the result (a stopped tool is killed and cannot clean up itself). Its standard
/// output goes to a file in that directory and is read line by line; the witness lines of the
/// SAT solver are dropped, so a large satisfiable instance cannot hide the failure line.
///
/// The log is written for every run that reaches the tool: accepted, rejected, refused, not
/// recognised, stopped or cancelled, and when the tool is unavailable. Cost: one process run;
/// the judge is linear in the output kept.
///
/// # Errors
///
/// - `EQV0006` when the checker rejects the certificate or refuses to read the witness; the
///   message names the checks or gives the message of the checker.
/// - `EQV0009` when the exit status is not one the script documents, or it was killed by a
///   signal.
/// - `EQV0014` when the output is not recognised: a normal exit without the accept pattern,
///   an error line of another kind (a missing input file), or an output stream cut at its cap.
/// - `EQV0010` when the tool was stopped at its time or memory limit.
/// - `EQV0015` when the tool was stopped because the run was cancelled.
/// - `EQV0013` when the log or the temporary directory cannot be written.
/// - `EQV0008` from the runner when the tool is unavailable.
/// - `EQV0018` from the runner when the memory limit is unsupported.
pub fn check(
    runner: &dyn Runner,
    model: &Path,
    witness: &Path,
    log: &Path,
    limits: &Limits,
) -> Result<CertReport, Diagnostic> {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_owned());
    let (args, expect) = invocation(&abs(model), &abs(witness));
    let log_abs = abs(log);
    let cert_dir = log_abs
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned);
    let tmp = cert_dir.join(TMP_DIR);
    // A directory left by a run that died is removed, so the directory is always fresh.
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| io_diag("create", &tmp, &e))?;
    let _guard = TmpDir(tmp.clone());
    let stdout_file = tmp.join("stdout");

    let inv = Invocation {
        tool: Tool::Certifaiger,
        args,
        env: vec![(OsString::from("TMPDIR"), tmp.clone().into_os_string())],
        cwd: cert_dir,
        stdout: Capture::File(stdout_file.clone()),
        stderr: Capture::Memory {
            cap_bytes: STDERR_CAP,
        },
    };
    let early = |text: String| {
        let _ = std::fs::write(&log_abs, text);
    };
    let res = match runner.run(&inv, limits) {
        Ok(r) => r,
        Err(d) => {
            early(format!("outcome: tool unavailable: {}\n", d.message));
            return Err(d);
        }
    };
    if let Some(why) = res.stopped {
        let (what, code) = stop_text(why, limits);
        early(format!("outcome: stopped at {what}\n"));
        return Err(Diagnostic::new(
            code,
            format!("the certificate checker was stopped at {what}"),
        ));
    }

    // Truncation is decided before the output is judged and before the log is written.
    let (stdout, out_cut) = read_stdout(&stdout_file).map_err(|e| {
        let why = format!("cannot read the captured standard output: {e}");
        early(format!("outcome: not recognised: {why}\n"));
        Diagnostic::new(
            EQV0014,
            format!("the certificate checker output is not recognised: {why}"),
        )
    })?;
    let cut = if out_cut {
        Some(format!(
            "standard output was cut at {STDOUT_CAP} bytes (or a line of {LINE_CAP} bytes)"
        ))
    } else if res.truncated {
        Some(format!("standard error was cut at {STDERR_CAP} bytes"))
    } else {
        None
    };
    if let Some(why) = cut {
        early(format!("outcome: not recognised: {why}\n"));
        return Err(Diagnostic::new(
            EQV0014,
            format!("the certificate checker output is not recognised: {why}"),
        ));
    }

    let report = judge(&expect, res.exit, &stdout, &res.stderr);
    std::fs::write(&log_abs, report.log())
        .map_err(|e| io_diag("write the checker log", log, &e))?;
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
        CertOutcome::Refused(why) => Err(Diagnostic::new(
            EQV0006,
            format!("the certificate checker refused the witness: {why}"),
        )),
        CertOutcome::BadExit(Some(code)) => Err(Diagnostic::new(
            EQV0009,
            format!(
                "the certificate checker exited with status {code}, which its script does not document"
            ),
        )),
        CertOutcome::BadExit(None) => Err(Diagnostic::new(
            EQV0009,
            "the certificate checker was killed by a signal".to_owned(),
        )),
        CertOutcome::Unknown(why) => Err(Diagnostic::new(
            EQV0014,
            format!("the certificate checker output is not recognised: {why}"),
        )),
    }
}
