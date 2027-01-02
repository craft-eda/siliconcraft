//! The file sandbox of the slang and GHDL workers, as the runner sees it: the arguments that
//! ask the worker for its report, and the reading of that report.
//!
//! The worker denies itself every file access before it reads the sources: with Landlock, or
//! with a seccomp filter where the kernel has no Landlock (`workers/sandbox/sandbox.cpp`). It
//! writes the mechanism it used to [`REPORT_FILE`]. A run under seccomp is the note `RTL0436`,
//! a run under Landlock (or the sandbox of macOS) is silent, and a report the runner does not
//! know is the error `RTL0437`, so the worker never changes its mechanism unseen.

use craft_api::diag::Diagnostic;
use craft_worker::{Request, Response};
use serde_json::json;

use crate::codes::{NO_SANDBOX, SECCOMP_SANDBOX};

/// The file to which the worker writes the sandbox it used, one line.
pub const REPORT_FILE: &str = "sandbox.txt";

/// The sandbox that the worker may use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sandbox {
    /// Landlock where the kernel has it, else seccomp (on Linux); the sandbox of the system on
    /// macOS. Every run of a user takes this.
    #[default]
    Auto,
    /// Seccomp, also where the kernel has Landlock. The two give the same guarantee; the tests
    /// use this to run the path of a kernel without Landlock on any host.
    Seccomp,
}

/// Adds to the job `req` the arguments of the report and of `sandbox`, and the report as an
/// output.
pub(crate) fn add(req: &mut Request, sandbox: Sandbox) {
    req.args
        .extend(["--sandbox-report", REPORT_FILE].map(String::from));
    if sandbox == Sandbox::Seccomp {
        req.args.extend(["--sandbox", "seccomp"].map(String::from));
    }
    req.outputs.push(REPORT_FILE.to_owned());
}

/// The note of a worker (`slang` or `GHDL`, as `who`) that ended with 0, from its report:
/// `RTL0436` under seccomp, none under Landlock or the sandbox of macOS. `sandbox` is what the
/// job asked for.
///
/// # Errors
///
/// `RTL0437` when the report names no mechanism that the runner knows, or not seccomp when the
/// job asked for it.
pub(crate) fn note(
    who: &str,
    sandbox: Sandbox,
    resp: &Response,
) -> Result<Option<Diagnostic>, Diagnostic> {
    let text = resp
        .files
        .get(REPORT_FILE)
        .map(|b| String::from_utf8_lossy(b).into_owned());
    let why = match sandbox {
        Sandbox::Auto => "because Landlock is unavailable",
        Sandbox::Seccomp => "because the job asked for seccomp",
    };
    match (text.as_deref(), sandbox) {
        (Some("landlock\n" | "macos\n"), Sandbox::Auto) => Ok(None),
        (Some("seccomp\n"), _) => Ok(Some(
            Diagnostic::new(
                SECCOMP_SANDBOX,
                format!("the {who} worker denied itself file access with seccomp, {why}"),
            )
            .with_payload(json!({"worker": who, "sandbox": "seccomp"})),
        )),
        (other, _) => {
            let shown = match other {
                Some(t) => format!("`{}`", t.trim_end()),
                None => "a file larger than the cap of its outputs".to_owned(),
            };
            let asked = match sandbox {
                Sandbox::Auto => "no known file sandbox",
                Sandbox::Seccomp => "another file sandbox than the seccomp the job asked for",
            };
            Err(Diagnostic::new(
                NO_SANDBOX,
                format!("the {who} worker reported {asked}: it wrote {shown}"),
            )
            .with_payload(json!({"worker": who})))
        }
    }
}
