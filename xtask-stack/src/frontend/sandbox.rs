//! The probes of the file sandbox of the workers (`cargo xtask frontend sandbox-probes`, also
//! part of `frontend check`). They run the pinned slang and GHDL workers of `SC_WORKERS`
//! through the runner of `craft-frontend`, once as a user run does (Landlock where the kernel has
//! it, else seccomp) and once asking for seccomp, so the seccomp path is tested on a host with
//! Landlock too:
//!
//! - an include outside the request is `RTL0405` under seccomp, with the text of the fixture;
//! - a design elaborates under seccomp to the exchange of its fixture, with the note `RTL0436`
//!   first and its exact message;
//! - a user run gives the note exactly when the kernel has no Landlock (`landlock` is not in
//!   `/sys/kernel/security/lsm`), so a Landlock run stays silent where Landlock exists;
//! - every VHDL case gives the same exchange (or the same diagnostics) under both, equal to
//!   its fixture;
//! - each worker in its mode `--sandbox-probe` fails every system call of the list of its
//!   sandbox with `EACCES` and keeps the calls on an open descriptor (`syscall_probes`): the
//!   include cases cannot show this alone, because the worker refuses a path outside the
//!   request before any system call.

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow};
use craft_api::diag::{Diagnostic, Severity};
use craft_frontend::exchange::model::Exchange;
use craft_frontend::exchange::read;
use craft_frontend::rtl::Rtl;
use craft_frontend::sandbox::Sandbox;
use craft_frontend::slang::Elaborated;
use craft_kernel::Job;
use craft_worker::{Limits, WorkerEnv, Workers};

use super::{EXCHANGE_DIR, case_bundle, load_cases};

/// The VHDL cases and their exchanges, relative to the workspace root.
const VHDL_DIR: &str = "crates/craft-frontend/tests/vhdl";
const VHDL_EXCHANGE_DIR: &str = "crates/craft-frontend/tests/vhdl_exchange";

/// The cases whose include leaves the request: the absolute path of a host file that exists,
/// one that does not, and a path that climbs out of the request.
const INCLUDE_CASES: [&str; 4] = [
    "include_abs",
    "include_abs_here",
    "include_abs_nope",
    "include_escape",
];

/// The probes that `--sandbox-probe` of a worker runs, in order (`workers/sandbox/sandbox.cpp`):
/// under every sandbox, then under seccomp only.
const PROBES_ALL: [&str; 5] = [
    "fstat",
    "fstatat-empty-path",
    "statx-empty-path",
    "write",
    "openat",
];
const PROBES_SECCOMP: [&str; 10] = [
    "newfstatat",
    "statx",
    "faccessat",
    "readlinkat",
    "chdir",
    "mkdirat",
    "execve",
    "socket",
    "process_vm_readv",
    "bpf",
];

/// The lines `--sandbox-probe` must print when the sandbox `used` is in force.
fn probe_lines(used: &str) -> Vec<String> {
    let seccomp: &[&str] = if used == "seccomp" {
        &PROBES_SECCOMP
    } else {
        &[]
    };
    std::iter::once(format!("sandbox {used}"))
        .chain(PROBES_ALL.iter().chain(seccomp).map(|p| format!("ok {p}")))
        .collect()
}

/// Runs `--sandbox-probe` of each worker, as a user run does and asking for seccomp, in an
/// empty folder, and requires exit 0 and exactly the lines of `probe_lines`.
fn syscall_probes(workers: &Workers, scratch: &Path, landlock: bool) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    for who in ["slang", "ghdl"] {
        let pin = workers
            .pin(who)
            .map_err(|d| anyhow!("worker {who}: {}", d.message))?;
        let auto = if landlock { "landlock" } else { "seccomp" };
        for (forced, used) in [(true, "seccomp"), (false, auto)] {
            let mut cmd = std::process::Command::new(&pin.path);
            cmd.arg("--sandbox-probe").current_dir(scratch);
            if forced {
                cmd.args(["--sandbox", "seccomp"]);
            }
            let out = cmd.output()?;
            let text = String::from_utf8_lossy(&out.stdout);
            let got: Vec<&str> = text.lines().collect();
            let want = probe_lines(used);
            let flag = if forced { " --sandbox seccomp" } else { "" };
            let what = format!("{who} --sandbox-probe{flag}");
            if out.status.code() != Some(0) || got != want {
                failures.push(format!(
                    "{what}: exit {:?}, want the lines {want:?}, got {got:?}; stderr: {}",
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            } else {
                println!(
                    "sandbox-probes: {what}: {} probes pass under {used}",
                    want.len() - 1
                );
            }
        }
    }
    Ok(failures)
}

/// A case that elaborates without an error.
const GOOD_CASE: &str = "ff_async_reset";

const NOTE: &str = "RTL0436";

/// The message of the note for the worker `who` and the sandbox the job asked for.
fn note_message(who: &str, sandbox: Sandbox) -> String {
    let why = match sandbox {
        Sandbox::Auto => "because Landlock is unavailable",
        Sandbox::Seccomp => "because the job asked for seccomp",
    };
    format!("the {who} worker denied itself file access with seccomp, {why}")
}

/// True when the kernel lists Landlock among its active security modules.
fn kernel_has_landlock() -> bool {
    std::fs::read_to_string("/sys/kernel/security/lsm")
        .is_ok_and(|t| t.trim().split(',').any(|m| m == "landlock"))
}

/// The diagnostics of a run, the exchange when it had no error.
fn split(r: Result<Elaborated, Vec<Diagnostic>>) -> (Option<Exchange>, Vec<Diagnostic>) {
    match r {
        Ok(e) => (Some(e.exchange), e.diags),
        Err(d) => (None, d),
    }
}

/// The failures of the note in `diags` of the worker `who`: it must be the first diagnostic
/// with its exact message when `want` is set, and absent otherwise.
fn check_note(what: &str, who: &str, diags: &[Diagnostic], want: Option<Sandbox>) -> Vec<String> {
    let notes: Vec<&Diagnostic> = diags.iter().filter(|d| d.code().as_str() == NOTE).collect();
    match want {
        None if notes.is_empty() => Vec::new(),
        None => vec![format!("{what}: a run under Landlock gave the note {NOTE}")],
        Some(sandbox) => {
            let first = diags.first();
            let ok = notes.len() == 1
                && first.is_some_and(|d| {
                    d.code().as_str() == NOTE
                        && d.severity() == Severity::Note
                        && d.message == note_message(who, sandbox)
                });
            if ok {
                Vec::new()
            } else {
                vec![format!(
                    "{what}: the run under seccomp does not begin with the one note {NOTE} `{}`: {:?}",
                    note_message(who, sandbox),
                    diags
                        .iter()
                        .map(|d| format!("{} {}", d.code().as_str(), d.message))
                        .collect::<Vec<_>>()
                )]
            }
        }
    }
}

/// The diagnostics without the note, as (code, message).
fn others(diags: &[Diagnostic]) -> Vec<(String, String)> {
    diags
        .iter()
        .filter(|d| d.code().as_str() != NOTE)
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// Runs every probe and returns the failures.
pub(crate) fn probes(root: &Path) -> Result<Vec<String>> {
    let workers = Workers::from_env().map_err(|d| anyhow!("workers: {}", d.message))?;
    let dir = tempfile::tempdir()?;
    let job = Job::default();
    let env = WorkerEnv {
        workers: &workers,
        job: &job,
        scratch: dir.path(),
        limits: Limits {
            hang_guard: Duration::from_secs(120),
        },
    };
    let landlock = kernel_has_landlock();
    println!(
        "sandbox-probes: the kernel {} Landlock",
        if landlock { "has" } else { "has no" }
    );
    // What a user run must report: nothing where the kernel has Landlock, else the note.
    let auto_note = if landlock { None } else { Some(Sandbox::Auto) };
    let mut failures = syscall_probes(&workers, dir.path(), landlock)?;

    let cases = load_cases(root, None)?;
    for name in INCLUDE_CASES.iter().chain(std::iter::once(&GOOD_CASE)) {
        let case = cases
            .iter()
            .find(|c| c.name == *name)
            .ok_or_else(|| anyhow!("no case {name}"))?;
        let want = read(&std::fs::read(
            root.join(EXCHANGE_DIR).join(format!("{name}.json")),
        )?)
        .map_err(|d| anyhow!("{name}: the fixture: {}", d.message))?;
        for sandbox in [Sandbox::Seccomp, Sandbox::Auto] {
            let what = format!("slang {name} ({sandbox:?})");
            let r =
                craft_frontend::slang::elaborate_bundle_in(&env, case_bundle(case, false), sandbox);
            let (exchange, diags) = split(r);
            let want_note = match sandbox {
                Sandbox::Seccomp => Some(Sandbox::Seccomp),
                Sandbox::Auto => auto_note,
            };
            failures.extend(check_note(&what, "slang", &diags, want_note));
            if *name == GOOD_CASE {
                if exchange.as_ref() != Some(&want) {
                    failures.push(format!(
                        "{what}: the exchange is not the fixture: {:?}",
                        others(&diags)
                    ));
                }
                continue;
            }
            // The include is refused with the text of the fixture, which says nothing of
            // whether the host has the file.
            let errors: Vec<&Diagnostic> = diags
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect();
            let fixture_msg = want
                .diags
                .iter()
                .find(|d| d.name == "IncludeOutsideBundle")
                .map(|d| d.msg.clone());
            let ok = exchange.is_none()
                && errors.len() == 1
                && errors[0].code().as_str() == "RTL0405"
                && Some(&errors[0].message) == fixture_msg.as_ref();
            if !ok {
                failures.push(format!(
                    "{what}: want the one error RTL0405 `{}`, got {:?}",
                    fixture_msg.unwrap_or_default(),
                    others(&diags)
                ));
            }
        }
    }

    failures.extend(vhdl(root, &env, auto_note)?);
    Ok(failures)
}

/// Every VHDL case under both sandboxes: the same answer, equal to the fixture.
fn vhdl(root: &Path, env: &WorkerEnv<'_>, auto_note: Option<Sandbox>) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(root.join(VHDL_DIR))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".vhd"))
                .map(str::to_owned)
        })
        .collect();
    names.sort();
    if names.is_empty() {
        failures.push(format!("no VHDL case in {VHDL_DIR}"));
    }
    for name in names {
        let text = std::fs::read_to_string(root.join(VHDL_DIR).join(format!("{name}.vhd")))?;
        let rtl = Rtl::new_vhdl(vec![("work".to_owned(), format!("{name}.vhd"), text)])
            .map_err(|d| anyhow!("{name}: {d:?}"))?;
        let bundle = craft_frontend::ghdl::request(
            &rtl,
            std::slice::from_ref(&name),
            &[],
            &craft_frontend::vhdl::VhdlOptions {
                relaxed: false,
                ..Default::default()
            },
        );
        let want = read(&std::fs::read(
            root.join(VHDL_EXCHANGE_DIR).join(format!("{name}.json")),
        )?)
        .map_err(|d| anyhow!("{name}: the fixture: {}", d.message))?;
        let mut answers = Vec::new();
        for sandbox in [Sandbox::Auto, Sandbox::Seccomp] {
            let what = format!("GHDL {name} ({sandbox:?})");
            let (exchange, diags) = split(craft_frontend::ghdl::elaborate_bundle_in(
                env,
                bundle.clone(),
                sandbox,
            ));
            let want_note = match sandbox {
                Sandbox::Seccomp => Some(Sandbox::Seccomp),
                Sandbox::Auto => auto_note,
            };
            failures.extend(check_note(&what, "GHDL", &diags, want_note));
            if let Some(ex) = &exchange
                && *ex != want
            {
                failures.push(format!("{what}: the exchange is not the fixture"));
            }
            answers.push((exchange, others(&diags)));
        }
        if answers[0] != answers[1] {
            failures.push(format!(
                "GHDL {name}: the answers under Landlock and seccomp differ: {:?} and {:?}",
                answers[0].1, answers[1].1
            ));
        }
    }
    Ok(failures)
}
