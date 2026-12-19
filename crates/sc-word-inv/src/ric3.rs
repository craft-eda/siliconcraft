//! Running rIC3, the untrusted model checker.
//!
//! The binary is `$SC_RIC3/bin/ric3` (the variable of the dev shell, as in `sc-equiv`). The IC3
//! engine runs on every bad at once and writes its certificate (`UNSAT`) or its witness (`SAT`)
//! to a file. The answer is the last line of standard output.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sc_api::diag::Diagnostic;

use crate::codes::WIV0003;

/// What rIC3 answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Every bad is unreachable; the file holds the certificate.
    Safe,
    /// A bad is reachable; the file holds the witness.
    Unsafe,
    /// No result.
    Unknown,
}

/// One run.
#[derive(Clone, Debug)]
pub struct Run {
    /// The answer.
    pub answer: Answer,
    /// The wall time of the process.
    pub wall: Duration,
}

/// The rIC3 binary of `SC_RIC3`.
///
/// # Errors
///
/// `WIV0003` when the variable is not set.
pub fn binary_from_env() -> Result<PathBuf, Vec<Diagnostic>> {
    match std::env::var_os("SC_RIC3") {
        Some(p) => Ok(PathBuf::from(p).join("bin").join("ric3")),
        None => Err(vec![Diagnostic::new(
            WIV0003,
            "SC_RIC3 is not set (use the dev shell of the synth tools, or point it at an rIC3 \
             build)"
                .to_owned(),
        )]),
    }
}

/// Runs the IC3 engine of `ric3` on `model` and writes the certificate or witness to `cert`.
///
/// # Errors
///
/// `WIV0003` when the process does not start, does not exit with status 0, or prints no answer.
pub fn run(ric3: &Path, model: &Path, cert: &Path) -> Result<Run, Vec<Diagnostic>> {
    #[allow(
        clippy::disallowed_methods,
        reason = "the time of a tool process is reported, it is never a result"
    )]
    let t = Instant::now();
    let out = Command::new(ric3)
        .arg("check")
        .arg(model)
        .arg("--cert")
        .arg(cert)
        .args(["--ui", "false", "ic3"])
        .output()
        .map_err(|e| {
            vec![Diagnostic::new(
                WIV0003,
                format!("cannot run {}: {e}", ric3.display()),
            )]
        })?;
    let wall = t.elapsed();
    if !out.status.success() {
        return Err(vec![Diagnostic::new(
            WIV0003,
            format!(
                "rIC3 exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
                    .chars()
                    .take(300)
                    .collect::<String>()
            ),
        )]);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let answer = match text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
    {
        Some("UNSAT") => Answer::Safe,
        Some("SAT") => Answer::Unsafe,
        Some("UNKNOWN") => Answer::Unknown,
        other => {
            return Err(vec![Diagnostic::new(
                WIV0003,
                format!("rIC3 printed no answer (last line {other:?})"),
            )]);
        }
    };
    Ok(Run { answer, wall })
}
