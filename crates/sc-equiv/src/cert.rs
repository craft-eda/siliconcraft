//! The certificate check: gives the files of a proof to the checker of `sc-equiv-cert`, with the
//! solver and the proof checker beside the pinned certifaiger, and maps its answer to the codes of this
//! crate.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use sc_api::diag::Diagnostic;

use crate::codes::{EQV0006, EQV0009, EQV0010, EQV0013, EQV0015, EQV0019};
use crate::runner::Runner;

pub use sc_equiv_cert as checker;
use sc_equiv_cert::cones::Stats;
use sc_equiv_cert::solver::ProcessSolver;
#[cfg(not(any(test, feature = "testing")))]
use sc_equiv_cert::solver::Solver;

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
fn process_solver(check_script: &Path, tmp: PathBuf, time: Duration) -> ProcessSolver {
    let mut solver = ProcessSolver::beside(check_script, tmp);
    #[allow(
        clippy::disallowed_methods,
        reason = "the deadline only stops the check, it never reaches a verdict"
    )]
    let now = std::time::Instant::now();
    solver.deadline = now.checked_add(time);
    solver
}

/// Checks the files of a proof (`step.aig`, `step.claims` and `cones.cert`) for the compared
/// bits in `want`, on `threads` workers, with the `CaDiCaL` and lrat-trim next to the pinned
/// certifaiger script `check_script`, and writes the checker log to `log`.
///
/// # Errors
///
/// - `EQV0006` when the checker does not accept the certificate.
/// - `EQV0009` when a solver or proof checker process fails.
/// - `EQV0010` when the time limit passes, `EQV0015` when `cancel` is set, `EQV0013` when a file cannot be written.
/// - `EQV0019` when it cannot read the design.
pub fn check_cones(
    (check_script, runner): (&Path, &dyn Runner),
    files: [&Path; 3],
    log: &Path,
    time: Duration,
    (threads, cancel): (usize, &AtomicBool),
    want: &[bool],
) -> Result<Stats, Diagnostic> {
    use sc_equiv_cert::cones::file::FileError;
    use sc_equiv_cert::cones::{Options, Refusal, check_files};
    use sc_equiv_cert::solver::SolveError;

    let (tmp, _guard) = work_dir(log)?;
    let solver = process_solver(check_script, tmp, time);
    let opts = Options {
        threads,
        cancel: Some(cancel),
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
            format!("the certificate checker did not accept the proof: {why}"),
        )
    })
}
