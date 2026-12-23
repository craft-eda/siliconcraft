//! The certificate check: runs the pinned certifaiger through the `Runner` and maps the
//! judged result to the codes of this crate.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;

use crate::codes::{EQV0006, EQV0009, EQV0010, EQV0013, EQV0014, EQV0015, EQV0019};
use crate::runner::{Capture, Invocation, Limits, Runner, StopReason, Tool};

pub use sc_equiv_cert as checker;
use sc_equiv_cert::certifaiger::{CertOutcome, CertReport, Obligation, invocation, judge};
use sc_equiv_cert::cones::Stats;
use sc_equiv_cert::solver::ProcessSolver;
#[cfg(not(any(test, feature = "testing")))]
use sc_equiv_cert::solver::Solver;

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
        StopReason::Time => (
            format!(
                "the time limit of {:?}, the hang guard `equiv.time_s` (no budget)",
                limits.time
            ),
            EQV0010,
        ),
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

/// A fresh directory for the work files of one check: one per run under `checker-tmp`, so two runs on
/// the same output directory never share a CNF file or a proof pipe. It is removed with the second
/// value.
fn work_dir(log: &Path) -> Result<(PathBuf, TmpDir), Diagnostic> {
    let cert_dir = log
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned);
    let base = cert_dir.join(TMP_DIR);
    std::fs::create_dir_all(&base).map_err(|e| io_diag("create", &base, &e))?;
    let mut n = 0u32;
    loop {
        let t = base.join(format!("own-{}-{n}", std::process::id()));
        match std::fs::create_dir(&t) {
            Ok(()) => return Ok((t.clone(), TmpDir(t))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(io_diag("create", &t, &e)),
        }
    }
}

/// The solver and the proof checker next to the pinned certifaiger script, until the time limit.
fn process_solver(check_script: &Path, tmp: PathBuf, limits: &Limits) -> ProcessSolver {
    let mut solver = ProcessSolver::beside(check_script, tmp);
    #[allow(
        clippy::disallowed_methods,
        reason = "the deadline only stops the check, it never reaches a verdict"
    )]
    let now = std::time::Instant::now();
    solver.deadline = now.checked_add(limits.time);
    solver
}

/// Checks `witness` against `model` with the own split checker of `sc-equiv-cert`
/// (`equiv.checker = own`), on `threads` workers, with the `CaDiCaL` and lrat-trim next to the
/// pinned certifaiger script `check_script`, and writes the checker log to `log`.
///
/// `points` are candidate cut points as AIGER literals of the witness (`Options::points`; a hint,
/// a wrong pair only costs its claim). The run passes none today.
///
/// The log has the line `checker: own`, the outcome, and one line per obligation with its
/// claims and failed claims. The work files (a CNF and a proof pipe per worker) are in a fresh
/// directory `checker-tmp` next to the log, removed after the run. Cost: the check of
/// `sc_equiv_cert::check`.
///
/// # Errors
///
/// - `EQV0006` when the checker rejects the certificate or refuses the witness.
/// - `EQV0019` when it cannot read the model.
/// - `EQV0009` when a solver or proof checker process fails.
/// - `EQV0010` when the time limit passes.
/// - `EQV0013` when the log or the temporary directory cannot be written.
pub fn check_own(
    check_script: &Path,
    model: &Path,
    witness: &Path,
    log: &Path,
    limits: &Limits,
    threads: usize,
    points: &[(u32, u32)],
) -> Result<(), Diagnostic> {
    use std::fmt::Write as _;

    use sc_equiv_cert::check::{Kind, Options, check_files};

    let (tmp, _guard) = work_dir(log)?;
    let solver = process_solver(check_script, tmp, limits);
    let opts = Options {
        threads,
        points,
        ..Options::default()
    };
    let res = check_files(model, witness, &solver, &opts);
    let (line, out) = own_outcome(&res, limits);
    let mut text = format!("checker: own\n{line}");
    if let Ok(r) = &res {
        for (i, k) in [
            Kind::Reset,
            Kind::Transition,
            Kind::Safety,
            Kind::Base,
            Kind::Inductive,
        ]
        .into_iter()
        .enumerate()
        {
            let failed = r.failed.iter().filter(|c| c.kind == k).count();
            let _ = writeln!(
                text,
                "{}: claims {}, failed {failed}",
                k.name(),
                r.stats.claims[i]
            );
        }
        let _ = writeln!(text, "failed claims: {}", failed_claims(r, usize::MAX));
    }
    std::fs::write(log, text).map_err(|e| io_diag("write the checker log", log, &e))?;
    out
}

/// Checks the files of the engine `cones` (`step.aig`, `step.claims` and `cones.cert`) for the compared
/// bits in `want`, on `threads` workers, with the `CaDiCaL` and lrat-trim next to the pinned
/// certifaiger script `check_script`, and writes the checker log to `log`.
///
/// # Errors
///
/// - `EQV0006` when the checker does not accept the certificate.
/// - `EQV0009` when a solver or proof checker process fails.
/// - `EQV0010` when the time limit passes, `EQV0013` when a file cannot be written.
/// - `EQV0019` when it cannot read the design.
pub fn check_cones(
    (check_script, runner): (&Path, &dyn Runner),
    files: [&Path; 3],
    log: &Path,
    limits: &Limits,
    threads: usize,
    want: &[bool],
) -> Result<Stats, Diagnostic> {
    use sc_equiv_cert::cones::file::FileError;
    use sc_equiv_cert::cones::{Options, Refusal, check_files};
    use sc_equiv_cert::solver::SolveError;

    let (tmp, _guard) = work_dir(log)?;
    let solver = process_solver(check_script, tmp, limits);
    let opts = Options {
        threads,
        cancel: None,
        want: Some(want),
    };
    #[cfg(any(test, feature = "testing"))]
    let solver = runner.solver().unwrap_or(&solver);
    #[cfg(not(any(test, feature = "testing")))]
    let (solver, _): (&dyn Solver, _) = (&solver, runner);
    let res = check_files(files, solver, &opts);
    let line = match &res {
        Ok(_) => "accepted".to_owned(),
        Err(why) => format!("not accepted: {why}"),
    };
    let text = format!("checker: cones\noutcome: {line}\ncounts: {res:?}\n");
    std::fs::write(log, text).map_err(|e| io_diag("write the checker log", log, &e))?;
    res.map_err(|why| {
        let code = match &why {
            Refusal::File(FileError::Graph(_) | FileError::Claims(_) | FileError::Io(_)) => EQV0019,
            Refusal::Solve(SolveError::Stopped) => EQV0010,
            Refusal::Solve(SolveError::Tool(_)) => EQV0009,
            Refusal::Cancelled => EQV0015,
            _ => EQV0006,
        };
        Diagnostic::new(
            code,
            format!("the checker of the engine `cones` did not accept the proof: {why}"),
        )
    })
}

/// The failed claims of a report as text: per obligation the number of claims and the
/// indices of the first `max` (the shared latch for `Reset` and `Transition`, the model
/// property for `Safety`, the witness property for `Base` and `Inductive`).
fn failed_claims(r: &sc_equiv_cert::check::Report, max: usize) -> String {
    let mut parts = Vec::new();
    for k in r.failed_kinds() {
        let idx: Vec<u32> = r
            .failed
            .iter()
            .filter(|c| c.kind == k)
            .map(|c| c.index)
            .collect();
        let shown: Vec<String> = idx.iter().take(max).map(u32::to_string).collect();
        let more = if idx.len() > max { ", ..." } else { "" };
        parts.push(format!(
            "{} {} claims: {}{more}",
            k.name(),
            idx.len(),
            shown.join(", ")
        ));
    }
    parts.join("; ")
}

/// The outcome line of the own checker's log and the result for the run.
fn own_outcome(
    res: &Result<sc_equiv_cert::check::Report, sc_equiv_cert::check::CheckError>,
    limits: &Limits,
) -> (String, Result<(), Diagnostic>) {
    use sc_equiv_cert::check::CheckError;
    use sc_equiv_cert::solver::SolveError;
    let line;
    let out = match res {
        Ok(r) if r.accepted() => {
            line = "outcome: accepted\n".to_owned();
            Ok(())
        }
        Ok(r) => {
            let names: Vec<&str> = r.failed_kinds().iter().map(|k| k.name()).collect();
            line = format!("outcome: rejected, failed: {}\n", names.join(", "));
            Err(Diagnostic::new(
                EQV0006,
                format!(
                    "the own certificate checker rejected the certificate: {} failed ({})",
                    names.join(", "),
                    failed_claims(r, 8)
                ),
            ))
        }
        Err(CheckError::Model(e)) => {
            line = format!("outcome: model not read: {e}\n");
            Err(Diagnostic::new(
                EQV0019,
                format!("the own certificate checker cannot read the model: {e}"),
            ))
        }
        Err(e @ (CheckError::Witness(_) | CheckError::Mapping)) => {
            line = format!("outcome: refused: {e}\n");
            Err(Diagnostic::new(
                EQV0006,
                format!("the own certificate checker refused the witness: {e}"),
            ))
        }
        Err(CheckError::Solve(SolveError::Stopped)) => {
            line = "outcome: stopped at the time limit\n".to_owned();
            Err(Diagnostic::new(
                EQV0010,
                format!(
                    "the own certificate checker was stopped at the time limit of {:?}, the hang \
                     guard `equiv.time_s` (no budget)",
                    limits.time
                ),
            ))
        }
        Err(CheckError::Solve(SolveError::Tool(w))) => {
            line = format!("outcome: tool failure: {w}\n");
            Err(Diagnostic::new(
                EQV0009,
                format!("a tool of the own certificate checker failed: {w}"),
            ))
        }
        Err(e) => {
            line = format!("outcome: {e}\n");
            Err(Diagnostic::new(
                EQV0015,
                "the own certificate checker was cancelled".to_owned(),
            ))
        }
    };
    (line, out)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sc_equiv_cert::check::{Claim, Kind, Report, Stats};

    use super::{Limits, own_outcome};

    #[test]
    fn a_rejection_names_the_failed_claims() {
        let claim = |kind, index| Claim { kind, index };
        // In obligation and index order, as the checker reports them.
        let r = Report {
            failed: std::iter::once(claim(Kind::Transition, 7))
                .chain((0..10).map(|i| claim(Kind::Inductive, 100 + i)))
                .collect(),
            stats: Stats::default(),
        };
        let limits = Limits {
            time: Duration::from_secs(1),
            memory_bytes: 0,
        };
        let (line, out) = own_outcome(&Ok(r), &limits);
        assert_eq!(line, "outcome: rejected, failed: Transition, Inductive\n");
        let d = out.unwrap_err();
        assert_eq!(d.code().as_str(), "EQV0006");
        let m = d.message.clone();
        assert!(m.contains("Transition 1 claims: 7"), "{m}");
        assert!(
            m.contains("Inductive 10 claims: 100, 101, 102, 103, 104, 105, 106, 107, ..."),
            "{m}"
        );
    }
}
