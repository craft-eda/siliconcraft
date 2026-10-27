//! Running one worker job in its own process.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValues;
use sc_api::knob::Knobs;
use sc_kernel::{Env, Job};

use crate::codes;
use crate::exchange::{Budgets, Exchange, Outcome, Request, Response, STREAM_LIMIT};
use crate::knobs::WorkerKnobs;
use crate::pin::{Workers, base, valid_name};

/// How many bytes of standard error a failure carries.
const STDERR_TAIL: usize = 4096;

/// How often the runner looks at the worker, the job and the clock.
const POLL: Duration = Duration::from_millis(10);

/// The wall-clock limits of a worker job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The longest a worker may run. Reaching it kills the worker and fails the step.
    pub hang_guard: Duration,
}

impl Limits {
    /// The limits from the `worker.*` knobs.
    ///
    /// # Errors
    ///
    /// `API0003` when a knob value is missing or has the wrong type.
    pub fn from_knobs(v: &KnobValues) -> Result<Limits, Diagnostic> {
        let k = WorkerKnobs::from_values(v)?;
        Ok(Limits {
            // The knob range is 1 to 1 000 000, so the conversion is exact.
            hang_guard: Duration::from_secs(k.hang_guard.unsigned_abs()),
        })
    }
}

/// What a worker job needs from its surroundings.
#[derive(Clone, Copy, Debug)]
pub struct WorkerEnv<'a> {
    /// The pinned workers.
    pub workers: &'a Workers,
    /// The job, for cancellation.
    pub job: &'a Job,
    /// The directory that holds the job directories. It must exist.
    pub scratch: &'a Path,
    /// The wall-clock limits.
    pub limits: Limits,
}

impl<'a> WorkerEnv<'a> {
    /// The worker environment of a command: the pinned workers and the scratch folder of
    /// `env`, its job and the limits from its knobs.
    ///
    /// # Errors
    ///
    /// `WRK0001` when `env.workers` is empty or does not hold a [`Workers`]; the message
    /// names `SC_WORKERS`, as [`Workers::pin`] does without a manifest. `WRK0107` when
    /// `env.scratch` is empty. `API0003` as in [`Limits::from_knobs`].
    pub fn of(env: &'a Env) -> Result<WorkerEnv<'a>, Diagnostic> {
        let workers = env
            .workers
            .as_deref()
            .and_then(|w| w.downcast_ref::<Workers>())
            .ok_or_else(|| {
                Diagnostic::new(
                    codes::NOT_PINNED,
                    "workers are not available to this command: no worker set is loaded; \
                     set SC_WORKERS to a workers.json",
                )
            })?;
        let scratch = env.scratch.as_deref().ok_or_else(|| {
            Diagnostic::new(
                codes::NO_SCRATCH,
                "no scratch folder for worker jobs: the command ran outside a session that gives one",
            )
        })?;
        Ok(WorkerEnv {
            workers,
            job: &env.job,
            scratch,
            limits: Limits::from_knobs(&env.knobs)?,
        })
    }
}

fn bad_name(what: &str, name: &str) -> Diagnostic {
    Diagnostic::new(
        crate::codes::BAD_NAME,
        format!(
            "{what} `{name}` is not valid: use A-Z a-z 0-9 . _ - and not `.` or `..`, and each name once"
        ),
    )
}

fn check_names(task: &str, req: &Request) -> Result<(), Diagnostic> {
    if !valid_name(task) {
        return Err(bad_name("task name", task));
    }
    let reserved = |n: &str| matches!(n, "stdin" | "stdout" | "stderr");
    let mut inputs = BTreeSet::new();
    for (n, _) in &req.files {
        if !valid_name(n) || reserved(n) {
            return Err(bad_name("file name", n));
        }
        if !inputs.insert(n.as_str()) {
            return Err(bad_name("duplicate file name", n));
        }
    }
    let mut outputs = BTreeSet::new();
    for n in &req.outputs {
        if !valid_name(n) || reserved(n) {
            return Err(bad_name("output name", n));
        }
        if !outputs.insert(n.as_str()) {
            return Err(bad_name("duplicate output name", n));
        }
        if inputs.contains(n.as_str()) {
            return Err(bad_name("output name that is also an input file", n));
        }
    }
    Ok(())
}

/// `path` is named relative to the scratch directory: the job directory name, then the file.
fn dir_error(what: &str, path: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(codes::JOB_DIR, format!("{what} {}: {e}", path.display()))
}

/// The job directory `dir`, named relative to the scratch directory.
fn rel_dir(dir: &Path) -> PathBuf {
    PathBuf::from(dir.file_name().unwrap_or_default())
}

/// The last [`STDERR_TAIL`] bytes of the file, with the paths under `scratch` made relative.
/// The scrub runs before the cut, so a path that straddles the cut is still scrubbed: the
/// read takes extra bytes for that. When the read did not start at the beginning of the file,
/// the first line is partial and may hold the end of a path that depends on the machine, so
/// the text up to the first line break is dropped.
fn stderr_tail(path: &Path, scratch: &Path) -> String {
    let margin = scratch.as_os_str().len() * 2 + 2;
    let (bytes, partial) = read_tail(path, STDERR_TAIL + margin);
    let text = scrub(&String::from_utf8_lossy(&bytes), scratch);
    let text = if partial {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    let mut from = text.len().saturating_sub(STDERR_TAIL);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    text[from..].to_owned()
}

/// The last `n` bytes of a file, or nothing when it cannot be read. The flag is true when the
/// bytes do not start at the beginning of the file.
fn read_tail(path: &Path, n: usize) -> (Vec<u8>, bool) {
    let Ok(mut f) = File::open(path) else {
        return (Vec::new(), false);
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return (Vec::new(), false);
    };
    let start = len.saturating_sub(n as u64);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return (Vec::new(), false);
    }
    let mut buf = Vec::new();
    let _ = f.take(n as u64).read_to_end(&mut buf);
    (buf, start > 0)
}

/// `text` with the scratch directory and a trailing separator removed, so paths under it
/// become relative. Paths outside the scratch directory are the tool's own text and stay.
fn scrub(text: &str, scratch: &Path) -> String {
    let mut out = text.to_owned();
    let canon = std::fs::canonicalize(scratch).ok();
    for root in std::iter::once(scratch.to_path_buf()).chain(canon) {
        out = out.replace(&format!("{}/", root.display()), "");
    }
    out
}

/// Adds the stderr tail and the job directory to a failure. The directory is given relative
/// to `scratch`, and so are the paths under `scratch` in the tail, so no absolute path of the
/// run reaches a run output.
fn with_context(d: Diagnostic, dir: &Path, scratch: &Path) -> Diagnostic {
    let tail = stderr_tail(&dir.join("stderr"), scratch);
    let mut payload = match d.payload.clone() {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    payload.insert("stderr_tail".into(), tail.into());
    let rel = dir.strip_prefix(scratch).unwrap_or(dir);
    payload.insert("job_dir".into(), rel.display().to_string().into());
    d.with_payload(serde_json::Value::Object(payload))
}

/// Waits for the child. Kills it on cancellation or when the hang guard is reached.
///
/// The hang guard is the only use of wall-clock time here. It fails the step and never
/// reaches a result.
#[allow(
    clippy::disallowed_methods,
    reason = "hang guard: wall-clock time fails the step and never reaches results"
)]
fn wait(running: &mut Running, env: &WorkerEnv<'_>, name: &str) -> Result<ExitStatus, Diagnostic> {
    let start = std::time::Instant::now();
    let io = |e: std::io::Error| {
        Diagnostic::new(
            codes::CANNOT_START,
            format!("worker `{name}` wait failed: {e}"),
        )
    };
    loop {
        if let Some(status) = running.child.try_wait().map_err(io)? {
            running.ended = true;
            return Ok(status);
        }
        if let Err(cancelled) = env.job.check() {
            running.kill();
            return Err(cancelled);
        }
        if start.elapsed() >= env.limits.hang_guard {
            running.kill();
            return Err(Diagnostic::new(
                codes::HANG_GUARD,
                format!(
                    "worker `{name}` ran longer than the hang guard of {} s and was killed",
                    env.limits.hang_guard.as_secs_f64()
                ),
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// Owns the worker process. Dropping it kills the worker's whole process group and reaps
/// the worker, unless it already ended. This covers early returns and panics.
struct Running {
    child: Child,
    ended: bool,
}

impl Running {
    /// Sends SIGKILL to the process group (the worker and its children) and reaps the worker.
    fn kill(&mut self) {
        if self.ended {
            return;
        }
        if let Some(pid) = i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ended = true;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill();
    }
}

fn spawn(pin_path: &Path, name: &str, args: &[String], dir: &Path) -> Result<Running, Diagnostic> {
    let open = |e: std::io::Error, f: &str| dir_error("job file", &rel_dir(dir).join(f), &e);
    let stdin = File::open(dir.join("stdin")).map_err(|e| open(e, "stdin"))?;
    let stdout = File::create(dir.join("stdout")).map_err(|e| open(e, "stdout"))?;
    let stderr = File::create(dir.join("stderr")).map_err(|e| open(e, "stderr"))?;
    Command::new(pin_path)
        .args(args)
        .current_dir(dir)
        .process_group(0)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map(|child| Running {
            child,
            ended: false,
        })
        .map_err(|e| {
            Diagnostic::new(
                codes::CANNOT_START,
                format!(
                    "worker `{name}` cannot start (binary {}): {e}",
                    base(pin_path)
                ),
            )
        })
}

/// What [`read_capped`] found.
enum Capped {
    /// The bytes of the file.
    Bytes(Vec<u8>),
    /// The file is larger than the cap: its size, unread.
    TooLarge(u64),
}

/// Reads a whole file of at most `cap` bytes. The size comes from the metadata before
/// anything is read, and the read stops one byte past the cap, so a file above it, or one
/// that grows past it, never makes the runner allocate more than `cap + 1` bytes.
fn read_capped(path: &Path, cap: u64) -> std::io::Result<Capped> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    if len > cap {
        return Ok(Capped::TooLarge(len));
    }
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    f.take(cap.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > cap {
        return Ok(Capped::TooLarge(buf.len() as u64));
    }
    Ok(Capped::Bytes(buf))
}

/// Reads the files of a finished job into a response: the last [`STREAM_LIMIT`] bytes of
/// standard output and standard error, and the declared outputs up to the cap of the request.
fn collect(dir: &Path, status: ExitStatus, req: &Request) -> Result<Response, Diagnostic> {
    let job_file =
        |name: &str, e: &std::io::Error| dir_error("cannot read", &rel_dir(dir).join(name), e);
    let stream = |name: &str| -> Result<Vec<u8>, Diagnostic> {
        let n = usize::try_from(STREAM_LIMIT).unwrap_or(usize::MAX);
        let path = dir.join(name);
        // `read_tail` reads nothing for a file that it cannot open, so check that first.
        File::open(&path).map_err(|e| job_file(name, &e))?;
        Ok(read_tail(&path, n).0)
    };
    let stdout = stream("stdout")?;
    let stderr = stream("stderr")?;
    let mut files = BTreeMap::new();
    let mut too_large = BTreeMap::new();
    for name in &req.outputs {
        match read_capped(&dir.join(name), req.max_output_bytes) {
            Ok(Capped::Bytes(bytes)) => {
                files.insert(name.clone(), bytes);
            }
            Ok(Capped::TooLarge(size)) => {
                too_large.insert(name.clone(), size);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Diagnostic::new(
                    codes::OUTPUT_MISSING,
                    format!("worker did not write the declared output `{name}`"),
                ));
            }
            Err(e) => return Err(job_file(name, &e)),
        }
    }
    Ok(Response {
        exit: status.code().unwrap_or(-1),
        stdout,
        stderr,
        files,
        too_large,
    })
}

/// Runs one job of `ex` in a worker process and returns what the exchange makes of the
/// response.
///
/// The steps: check cancellation, find the pin and check its digest, build and validate
/// the request, create the job directory `<scratch>/<worker>-<task>`, write the files and
/// standard input, start the worker there with a cleared environment (only `LC_ALL=C` and
/// `TZ=UTC`), wait while checking cancellation and the hang guard, then read the
/// outputs. Failures after the directory exists keep it and carry the last 4096 bytes of
/// standard error and the directory name, relative to the scratch directory, in the payload
/// (`stderr_tail`, `job_dir`). Success
/// removes it.
///
/// # Errors
///
/// `KRN0003` on cancellation (the worker is killed); `WRK0001`, `WRK0003` and `WRK0101` for
/// the pin; `WRK0106` for a name that is not valid; `WRK0105` for the job directory;
/// `WRK0103` when the hang guard is reached; `WRK0102` when the worker ends on a signal;
/// `WRK0104` for a missing output; and whatever the exchange returns.
pub fn run<E: Exchange>(
    env: &WorkerEnv<'_>,
    ex: &E,
    input: &E::Input,
    budgets: Budgets,
    task: &str,
) -> Result<Outcome<E::Output>, Diagnostic> {
    env.job.check()?;
    let pin = env.workers.verified_pin(ex.worker())?;
    let req = ex.request(input, budgets)?;
    check_names(task, &req)?;

    let dir = env.scratch.join(format!("{}-{task}", pin.name));
    std::fs::create_dir(&dir)
        .map_err(|e| dir_error("cannot create job directory", &rel_dir(&dir), &e))?;
    let result = run_in(env, ex, input, &req, pin.path.as_path(), &pin.name, &dir);
    match result {
        Ok(outcome) => {
            std::fs::remove_dir_all(&dir)
                .map_err(|e| dir_error("cannot remove job directory", &rel_dir(&dir), &e))?;
            Ok(outcome)
        }
        Err(d) => Err(with_context(d, &dir, env.scratch)),
    }
}

fn run_in<E: Exchange>(
    env: &WorkerEnv<'_>,
    ex: &E,
    input: &E::Input,
    req: &Request,
    pin_path: &Path,
    name: &str,
    dir: &Path,
) -> Result<Outcome<E::Output>, Diagnostic> {
    let put = |file: &str, bytes: &[u8]| {
        std::fs::write(dir.join(file), bytes)
            .map_err(|e| dir_error("cannot write", &rel_dir(dir).join(file), &e))
    };
    for (file, bytes) in &req.files {
        put(file, bytes)?;
    }
    put("stdin", &req.stdin)?;
    let mut running = spawn(pin_path, name, &req.args, dir)?;
    let status = wait(&mut running, env, name)?;
    if let Some(sig) = status.signal() {
        return Err(Diagnostic::new(
            codes::CRASHED,
            format!("worker `{name}` ended on signal {sig}"),
        )
        .with_payload(serde_json::json!({ "signal": sig })));
    }
    let resp = collect(dir, status, req)?;
    ex.response(input, resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_path_at_the_cut_is_scrubbed() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let file = dir.path().join("stderr");
        // The cut falls 4 bytes before the end of `<scratch>/`.
        let text = format!(
            "{}\n{}/{}",
            "z".repeat(50),
            scratch.display(),
            "a".repeat(STDERR_TAIL - 4)
        );
        std::fs::write(&file, text).unwrap();
        assert_eq!(stderr_tail(&file, &scratch), "a".repeat(STDERR_TAIL - 4));
    }

    #[test]
    fn partial_first_line_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let file = dir.path().join("stderr");
        // The read window starts 3 bytes into a very long first line that begins with the
        // scratch path, which a scrub cannot match. The text after it is short, so the
        // fragment would survive the cut to 4096 bytes.
        let root = scratch.display().to_string();
        let window = STDERR_TAIL + scratch.as_os_str().len() * 2 + 2;
        let rest = "b".repeat(100);
        let long = "c".repeat(window + 3 - rest.len() - root.len() - "/\n".len());
        std::fs::write(&file, format!("{root}/{long}\n{rest}")).unwrap();
        let got = stderr_tail(&file, &scratch);
        assert_eq!(got, rest);
    }
}
