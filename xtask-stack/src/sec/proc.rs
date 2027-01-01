//! Runs the external tools of the sign-off check. Every process starts in its own process
//! group, has a time limit and is stopped by us: when the limit passes, and when it has
//! finished, the whole group gets `SIGKILL`, so no child of a tool outlives the run.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};

use super::verdict::{Ric3, parse_ric3};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

/// How a process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// It ended by itself with this exit code (`None`: killed by a signal).
    Done(Option<i32>),
    /// The time limit passed and the process group was killed.
    TimedOut,
}

/// The standard output and the standard error of a run, as text.
#[derive(Debug, Clone)]
pub struct Output {
    pub exit: Exit,
    pub stdout: String,
    pub stderr: String,
}

/// Kills the process group `leader` and ignores a group that is already gone.
fn kill_group(leader: u32) {
    if let Ok(pid) = i32::try_from(leader) {
        // ESRCH (no such group) is the normal answer when everything has exited.
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// Runs `cmd` in its own process group with the output in `out` and `err`, and stops it after
/// `limit`. The group is killed in every case.
///
/// # Errors
/// The process cannot start or its output cannot be read.
pub fn run_limited(mut cmd: Command, out: &Path, err: &Path, limit: Duration) -> Result<Output> {
    let stdout =
        std::fs::File::create(out).with_context(|| format!("cannot create {}", out.display()))?;
    let stderr =
        std::fs::File::create(err).with_context(|| format!("cannot create {}", err.display()))?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    let exit = run_group(cmd, limit, None)?;
    Ok(Output {
        exit,
        stdout: String::from_utf8_lossy(&std::fs::read(out)?).into_owned(),
        stderr: String::from_utf8_lossy(&std::fs::read(err)?).into_owned(),
    })
}

/// Runs `cmd` in its own process group with the standard streams it is given, and stops it after
/// `limit`, or as soon as `stop` is set. The group is killed in every case. `TimedOut` is both
/// the limit and the stop.
///
/// # Errors
/// The process cannot start.
pub fn run_group(mut cmd: Command, limit: Duration, stop: Option<&AtomicBool>) -> Result<Exit> {
    use std::os::unix::process::CommandExt as _;
    let mut child = cmd
        .process_group(0)
        .spawn()
        .with_context(|| format!("cannot start {}", cmd.get_program().to_string_lossy()))?;
    let leader = child.id();
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    let start = std::time::Instant::now();
    let exit = loop {
        if let Some(status) = child.try_wait()? {
            break Exit::Done(status.code());
        }
        if start.elapsed() >= limit || stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
            kill_group(leader);
            child.wait()?;
            break Exit::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    kill_group(leader);
    Ok(exit)
}

/// One rIC3 portfolio run on `aig` within `limit`; `None` when the limit passed.
///
/// `ric3 check --cex` makes the portfolio write a certificate for every result. The worker of
/// rIC3 1.5.2 that wins with k-induction and the simple path constraint panics when it has to
/// write the certificate of a proof (`src/kind.rs`, "not support certifaiger"): the forked worker
/// dies and the run never ends. So the run is made without `--cex`, which prints `UNSAT`, `SAT`
/// or `UNKNOWN`. Only a `SAT` is run once more with `--cex`, to read which properties fail (a
/// counterexample needs no proof, so that worker does not panic); when that run gives no
/// witness, the result stays a `SAT` with no property named.
///
/// # Errors
/// A tool that cannot start.
pub fn ric3_portfolio(
    ric3: &Path,
    dir: &Path,
    aig: &Path,
    tag: &str,
    limit: Duration,
) -> Result<Option<Ric3>> {
    let run = |cex: bool, name: &str, limit: Duration| -> Result<Option<Ric3>> {
        let mut cmd = Command::new(ric3);
        cmd.current_dir(dir).args(["check", "--ui", "false"]);
        if cex {
            cmd.arg("--cex");
        }
        cmd.arg(aig).arg("portfolio");
        let out = run_limited(
            cmd,
            &dir.join(format!("ric3-{name}.out")),
            &dir.join(format!("ric3-{name}.err")),
            limit,
        )?;
        Ok(match out.exit {
            Exit::TimedOut => None,
            Exit::Done(_) => Some(parse_ric3(&out.stdout, &out.stderr)),
        })
    };
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    let start = std::time::Instant::now();
    let first = run(false, tag, limit)?;
    if let Some(Ric3::Sat(_)) = first {
        let left = limit.saturating_sub(start.elapsed());
        if let Some(Ric3::Sat(bad)) = run(true, &format!("{tag}-cex"), left)? {
            return Ok(Some(Ric3::Sat(bad)));
        }
        return Ok(Some(Ric3::Sat(Vec::new())));
    }
    Ok(first)
}

/// The largest resident set of one process that this process has started and waited for, in MiB.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "a size in KiB, printed rounded")]
pub fn peak_child_mib() -> f64 {
    use nix::sys::resource::{UsageWho, getrusage};
    getrusage(UsageWho::RUSAGE_CHILDREN).map_or(0.0, |u| u.max_rss() as f64 / 1024.0)
}

/// One run of one rIC3 engine (`kind` without its preprocessing, with `--cex`) on `aig` within
/// `limit`; `None` when the limit passed. The preprocessing (`frts`, `scorr`) takes ten times as
/// long as the search on these models. The model of a cone check has no latch and one bad-state property, so one engine
/// decides it and the portfolio (which starts a worker per engine) is not needed. The result is
/// what the output says and the output (the witness of a `SAT` is in it).
///
/// # Errors
/// A tool that cannot start.
pub fn ric3_engine(
    ric3: &Path,
    dir: &Path,
    aig: &Path,
    tag: &str,
    limit: Duration,
) -> Result<Option<(Ric3, String)>> {
    let mut cmd = Command::new(ric3);
    cmd.current_dir(dir)
        .args(["check", "--ui", "false", "--cex"])
        .arg(aig)
        .args(["kind", "--preproc", "false"]);
    let out = run_limited(
        cmd,
        &dir.join(format!("ric3-{tag}.out")),
        &dir.join(format!("ric3-{tag}.err")),
        limit,
    )?;
    let _ = std::fs::remove_file(dir.join(format!("ric3-{tag}.out")));
    let _ = std::fs::remove_file(dir.join(format!("ric3-{tag}.err")));
    Ok(match out.exit {
        Exit::TimedOut => None,
        Exit::Done(_) => Some((parse_ric3(&out.stdout, &out.stderr), out.stdout)),
    })
}

/// What ABC said about a combinational miter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Abc {
    /// `UNSATISFIABLE`: the output of the miter is constant 0.
    Unsat,
    /// `SATISFIABLE`, with the input values of the counterexample (`write_cex`) when it wrote them.
    Sat(Option<String>),
    /// Anything else (`UNDECIDED`, an error, no answer).
    Unknown,
}

/// Reads the answer of `sat` from the standard output of ABC.
#[must_use]
pub fn parse_abc(stdout: &str) -> Abc {
    for l in stdout.lines() {
        let t = l.trim_start();
        if t.starts_with("UNSATISFIABLE") {
            return Abc::Unsat;
        }
        if t.starts_with("SATISFIABLE") {
            return Abc::Sat(None);
        }
    }
    Abc::Unknown
}

/// ABC (`sat` on the structurally hashed miter) on `aig`, a combinational model with one output
/// that is 1 where the check fails, within `limit`; `None` when the limit passed.
///
/// # Errors
/// A tool that cannot start.
pub fn abc_sat(
    abc: &Path,
    dir: &Path,
    aig: &Path,
    tag: &str,
    limit: Duration,
) -> Result<Option<Abc>> {
    let cex = dir.join(format!("abc-{tag}.cex"));
    let mut cmd = Command::new(abc);
    cmd.current_dir(dir).arg("-c").arg(format!(
        "read {}; strash; sat; write_cex {}",
        aig.display(),
        cex.display()
    ));
    let (out_f, err_f) = (
        dir.join(format!("abc-{tag}.out")),
        dir.join(format!("abc-{tag}.err")),
    );
    let out = run_limited(cmd, &out_f, &err_f, limit)?;
    let _ = std::fs::remove_file(&out_f);
    let _ = std::fs::remove_file(&err_f);
    let text = std::fs::read_to_string(&cex).unwrap_or_default();
    let _ = std::fs::remove_file(&cex);
    Ok(match out.exit {
        Exit::TimedOut => None,
        Exit::Done(_) => Some(match parse_abc(&out.stdout) {
            Abc::Sat(_) => Abc::Sat((!text.trim().is_empty()).then(|| text.trim().to_owned())),
            other => other,
        }),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A stub that behaves like rIC3 1.5.2 with `--cex`: it never ends on a proof, and prints
    /// a witness for a failing property. Without `--cex` it prints the result only.
    fn stub(dir: &Path, unsat: bool) -> std::path::PathBuf {
        let body = if unsat {
            "case \"$*\" in *--cex*) sleep 300;; *) printf 'UNSAT\\n';; esac"
        } else {
            "case \"$*\" in *--cex*) printf 'SAT\\n1\\nb3\\n00\\n.\\n';; *) printf 'SAT\\n';; esac"
        };
        let p = dir.join("ric3");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn a_proof_is_run_without_cex_and_a_difference_is_run_again_with_it() {
        let d = tempfile::tempdir().unwrap();
        let aig = d.path().join("m.aig");
        std::fs::write(&aig, "aig 0 0 0 0 0 0\n").unwrap();
        let limit = Duration::from_secs(30);
        let proof = ric3_portfolio(&stub(d.path(), true), d.path(), &aig, "t", limit).unwrap();
        assert_eq!(proof, Some(Ric3::Unsat));
        let diff = ric3_portfolio(&stub(d.path(), false), d.path(), &aig, "u", limit).unwrap();
        assert_eq!(diff, Some(Ric3::Sat(vec![3])));
        // A `SAT` whose run with `--cex` does not end in time stays a `SAT` with no property.
        let slow = d.path().join("slow");
        std::fs::create_dir(&slow).unwrap();
        let body = "case \"$*\" in *--cex*) sleep 300;; *) printf 'SAT\\n';; esac";
        let p = slow.join("ric3");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = ric3_portfolio(&p, &slow, &aig, "w", Duration::from_secs(2)).unwrap();
        assert_eq!(r, Some(Ric3::Sat(Vec::new())));
    }

    #[test]
    fn a_process_that_ends_is_reported_with_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2; exit 3"]);
        let o = run_limited(
            cmd,
            &dir.path().join("o"),
            &dir.path().join("e"),
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(o.exit, Exit::Done(Some(3)));
        assert_eq!(o.stdout, "out\n");
        assert_eq!(o.stderr, "err\n");
    }

    #[test]
    fn a_process_over_the_limit_is_killed_with_its_children() {
        // Nothing but the kill ends the sleep before `SLEEP_SECONDS`; that is the bound on the
        // run, so load cannot fail it and a run that was never stopped does.
        const SLEEP_SECONDS: u64 = 300;
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("grandchild.pid");
        // The shell starts a child that outlives it unless the whole group is killed.
        let script = format!(
            "sleep {SLEEP_SECONDS} & echo $! > {}; wait",
            marker.display()
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);
        #[allow(
            clippy::disallowed_methods,
            reason = "measures the wait of the test only"
        )]
        let t = std::time::Instant::now();
        let o = run_limited(
            cmd,
            &dir.path().join("o"),
            &dir.path().join("e"),
            Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(o.exit, Exit::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(SLEEP_SECONDS));
        let pid = std::fs::read_to_string(&marker).unwrap().trim().to_owned();
        // Give the kernel a moment to reap, then the process must be gone.
        for _ in 0..50 {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the child {pid} of the killed process is still running");
    }

    #[test]
    fn the_answer_of_abc_is_read() {
        assert_eq!(
            parse_abc("ABC command line \"sat\"\nUNSATISFIABLE  Time = 0.64 sec\n"),
            Abc::Unsat
        );
        assert_eq!(
            parse_abc("SATISFIABLE    Time =     0.01 sec\n"),
            Abc::Sat(None)
        );
        assert_eq!(parse_abc("UNDECIDED      Time = 1 sec\n"), Abc::Unknown);
        assert_eq!(parse_abc("Error: Empty network.\n"), Abc::Unknown);
    }

    /// A stand-in for ABC: a script that gets `-c "read F; strash; sat; write_cex C"`.
    fn abc_stub(dir: &Path, body: &str) -> std::path::PathBuf {
        let p = dir.join("yosys-abc");
        let script = format!("#!/bin/sh\ncmd=\"$2\"\ncex=${{cmd##*write_cex }}\n{body}\n");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn abc_answers_are_read_with_the_counterexample_file() {
        let d = tempfile::tempdir().unwrap();
        let aig = d.path().join("m.aig");
        std::fs::write(&aig, b"x").unwrap();
        let sat = abc_stub(
            d.path(),
            "printf 'SATISFIABLE  Time = 0.01 sec\\n'; printf '10\\n' > \"$cex\"",
        );
        let got = abc_sat(&sat, d.path(), &aig, "a", Duration::from_secs(30)).unwrap();
        assert_eq!(got, Some(Abc::Sat(Some("10".to_owned()))));
        // The cex file is removed, and a SAT without one is a SAT without a witness.
        let sat = abc_stub(d.path(), "printf 'SATISFIABLE\\n'");
        let got = abc_sat(&sat, d.path(), &aig, "b", Duration::from_secs(30)).unwrap();
        assert_eq!(got, Some(Abc::Sat(None)));
        let unsat = abc_stub(d.path(), "printf 'UNSATISFIABLE\\n'");
        let got = abc_sat(&unsat, d.path(), &aig, "c", Duration::from_secs(30)).unwrap();
        assert_eq!(got, Some(Abc::Unsat));
        let undecided = abc_stub(d.path(), "printf 'UNDECIDED\\n'");
        let got = abc_sat(&undecided, d.path(), &aig, "d", Duration::from_secs(30)).unwrap();
        assert_eq!(got, Some(Abc::Unknown));
    }

    #[test]
    fn abc_over_the_limit_is_killed_and_has_no_answer() {
        let d = tempfile::tempdir().unwrap();
        let aig = d.path().join("m.aig");
        std::fs::write(&aig, b"x").unwrap();
        let slow = abc_stub(d.path(), "sleep 300");
        let got = abc_sat(&slow, d.path(), &aig, "t", Duration::from_secs(1)).unwrap();
        assert_eq!(got, None);
    }

    #[test]
    fn a_missing_abc_is_an_error_that_names_the_path() {
        let d = tempfile::tempdir().unwrap();
        let aig = d.path().join("m.aig");
        std::fs::write(&aig, b"x").unwrap();
        let missing = d.path().join("no-such-dir").join("yosys-abc");
        let err = abc_sat(&missing, d.path(), &aig, "m", Duration::from_secs(5)).unwrap_err();
        assert!(format!("{err:#}").contains("no-such-dir"), "{err:#}");
    }
}
