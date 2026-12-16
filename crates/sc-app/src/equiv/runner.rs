//! The equivalence `Runner`: pinned tools run as supervised processes.
//!
//! The supervision (process group, kill, cancellation, memory cap over the group) is
//! `sc_worker::proc`; the pin check is the blake3 digest of `sc_worker::pin`. The tools need
//! the run directory, so there is no sandbox beyond the process group.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv::codes::{EQV0008, EQV0018};
use sc_equiv::runner::{
    Capture, Invocation, Limits, ProcessResult, Runner, StopReason, Tool, ToolIdentity,
};
use sc_kernel::Job;
use sc_worker::{Collector, Process, Watch, Watched, capture, digest_file, watch};
use serde::Deserialize;

/// The variable that names the tool manifest.
pub const TOOLS_VAR: &str = "SC_EQUIV_TOOLS";

#[derive(Deserialize)]
struct Manifest {
    format: u64,
    tools: BTreeMap<String, Entry>,
}

/// Extra fields of an entry (the versions of the tools behind `certifaiger`) are ignored.
#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    version: String,
    blake3: String,
}

/// The name of a tool in the manifest. A new `Tool` does not compile until it is mapped.
fn manifest_name(tool: Tool) -> &'static str {
    match tool {
        Tool::SlangDriver => "slang",
        Tool::Certifaiger => "certifaiger",
        Tool::Ric3 => "ric3",
    }
}

/// The file name of `p`: messages name files this way, never by absolute path.
fn base(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn unavailable(msg: String) -> Diagnostic {
    Diagnostic::new(EQV0008, msg)
}

/// Runs the pinned tools of the tool manifest as supervised processes.
#[derive(Debug)]
pub struct ProcessRunner {
    tools: BTreeMap<String, ToolIdentity>,
    job: Job,
}

impl ProcessRunner {
    /// Loads the manifest named by `SC_EQUIV_TOOLS` and checks the digest of every tool.
    ///
    /// The processes stop with [`StopReason::Cancelled`] when `job` is cancelled.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the variable is not set, or as for [`ProcessRunner::from_manifest`].
    pub fn from_env(job: Job) -> Result<Self, Diagnostic> {
        let path = std::env::var_os(TOOLS_VAR).ok_or_else(|| {
            unavailable(format!(
                "no tool manifest: set {TOOLS_VAR} to an equiv-tools.json"
            ))
        })?;
        Self::from_manifest(Path::new(&path), job)
    }

    /// Loads a tool manifest (`{"format":1,"tools":{name:{path,version,blake3,..}}}`) and
    /// checks the blake3 digest of every tool binary. The processes stop with
    /// [`StopReason::Cancelled`] when `job` is cancelled.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the file cannot be read or parsed, its format is not 1, a path is
    /// relative, a binary cannot be read or a digest differs from the pinned one.
    pub fn from_manifest(path: &Path, job: Job) -> Result<Self, Diagnostic> {
        let bad = |why: String| unavailable(format!("tool manifest {}: {why}", base(path)));
        let text = std::fs::read_to_string(path).map_err(|e| bad(format!("cannot read: {e}")))?;
        let m: Manifest = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
        if m.format != 1 {
            return Err(bad(format!(
                "format {} is not supported, expected 1",
                m.format
            )));
        }
        let mut tools = BTreeMap::new();
        for (name, e) in m.tools {
            if !e.path.is_absolute() {
                return Err(bad(format!("path of `{name}` is not absolute")));
            }
            let digest = digest_file(&e.path).map_err(|err| {
                unavailable(format!(
                    "tool `{name}` cannot be read (binary {}): {err}",
                    base(&e.path)
                ))
            })?;
            if digest != e.blake3 {
                return Err(unavailable(format!(
                    "tool `{name}` (binary {}) does not match its pinned blake3 digest",
                    base(&e.path)
                )));
            }
            tools.insert(
                name,
                ToolIdentity {
                    path: e.path,
                    version: e.version,
                    blake3: e.blake3,
                },
            );
        }
        Ok(Self { tools, job })
    }
}

/// Where one stream goes while the process runs.
enum Sink {
    /// A reader thread keeps at most the cap.
    Memory(Collector),
    File,
}

/// Opens what a stream is written to: a pipe with a reader that keeps at most the cap, or a
/// file.
fn open_stream(c: &Capture, cwd: &Path) -> Result<(File, Sink), Diagnostic> {
    match c {
        Capture::Memory { cap_bytes } => {
            let (w, collector) = capture(*cap_bytes)
                .map_err(|e| unavailable(format!("cannot create a capture pipe: {e}")))?;
            Ok((w, Sink::Memory(collector)))
        }
        Capture::File(p) => {
            let full = cwd.join(p);
            let f = File::create(&full).map_err(|e| {
                unavailable(format!(
                    "cannot create the output file {}: {e}",
                    base(&full)
                ))
            })?;
            Ok((f, Sink::File))
        }
    }
}

/// The captured bytes (at most the cap) and whether the stream was longer.
fn read_back(s: Sink) -> (Vec<u8>, bool) {
    match s {
        Sink::File => (Vec::new(), false),
        Sink::Memory(c) => c.finish(),
    }
}

impl Runner for ProcessRunner {
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic> {
        let name = manifest_name(tool);
        self.tools.get(name).cloned().ok_or_else(|| {
            unavailable(format!(
                "tool `{name}` is not listed in the tool manifest {TOOLS_VAR}"
            ))
        })
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "ProcessResult::wall is a statistic for stats.json and never reaches a result"
    )]
    fn run(&self, inv: &Invocation, limits: &Limits) -> Result<ProcessResult, Diagnostic> {
        let id = self.identify(inv.tool)?;
        if !cfg!(target_os = "linux") {
            return Err(Diagnostic::new(
                EQV0018,
                format!(
                    "tool {:?} cannot run: process tree memory limits require Linux",
                    inv.tool
                ),
            ));
        }
        let (out, out_sink) = open_stream(&inv.stdout, &inv.cwd)?;
        let (err, err_sink) = open_stream(&inv.stderr, &inv.cwd)?;
        let start = std::time::Instant::now();
        let mut p = Process::spawn_env(&id.path, &inv.args, &inv.env, &inv.cwd, None, out, err)
            .map_err(|e| {
                unavailable(format!(
                    "tool {:?} cannot start (binary {}): {e}",
                    inv.tool,
                    base(&id.path)
                ))
            })?;
        let w = Watch {
            job: &self.job,
            wall: limits.time,
            memory_bytes: Some(limits.memory_bytes),
            kill_leftovers: true,
        };
        let watching = watch(&mut p, &w)
            .map_err(|e| unavailable(format!("tool {:?} wait failed: {e}", inv.tool)))?;
        let wall: Duration = start.elapsed();
        let (exit, stopped) = match watching.ended {
            Watched::Exited(status) => (status.code(), None),
            Watched::TimedOut => (None, Some(StopReason::Time)),
            Watched::OverMemory => (None, Some(StopReason::Memory)),
            Watched::Cancelled(_) => (None, Some(StopReason::Cancelled)),
        };
        let (stdout, t_out) = read_back(out_sink);
        let (stderr, t_err) = read_back(err_sink);
        Ok(ProcessResult {
            exit,
            stdout,
            stderr,
            truncated: t_out || t_err,
            wall,
            peak_rss_bytes: watching.peak_rss_bytes,
            stopped,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "linux")]
    use std::sync::Arc;
    #[cfg(target_os = "linux")]
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    const GENEROUS: Duration = Duration::from_secs(60);

    /// A manifest in `dir` with the tool `slang` being a shell script with `body`.
    fn setup(dir: &Path, body: &str) -> PathBuf {
        let path = std::env::var("PATH").unwrap_or_default();
        let script = dir.join("slang");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nexport PATH='{path}'\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let digest = digest_file(&script).unwrap();
        let manifest = dir.join("equiv-tools.json");
        let json = serde_json::json!({
            "format": 1,
            "tools": { "slang": {
                "path": script, "version": "9.9", "blake3": digest, "extra": "ignored" } }
        });
        std::fs::write(&manifest, json.to_string()).unwrap();
        manifest
    }

    fn load(manifest: &Path) -> Result<ProcessRunner, Diagnostic> {
        ProcessRunner::from_manifest(manifest, Job::default())
    }

    fn inv(dir: &Path, args: &[&str], cap: usize) -> Invocation {
        Invocation {
            tool: Tool::SlangDriver,
            args: args.iter().map(OsString::from).collect(),
            env: Vec::new(),
            cwd: dir.to_owned(),
            stdout: Capture::Memory { cap_bytes: cap },
            stderr: Capture::Memory { cap_bytes: 1024 },
        }
    }

    fn limits(time: Duration, memory_bytes: u64) -> Limits {
        Limits { time, memory_bytes }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsupported_memory_cap_has_its_own_diagnostic() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "echo started > started; sleep 60")).unwrap();
        let e = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 1))
            .unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0018");
        assert_eq!(
            e.message,
            "tool SlangDriver cannot run: process tree memory limits require Linux"
        );
        assert!(!d.path().join("started").exists());
    }

    #[test]
    fn missing_manifest_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let e = load(&d.path().join("none.json")).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert!(
            e.message
                .starts_with("tool manifest none.json: cannot read")
        );
    }

    // The only test that touches the process environment.
    #[test]
    fn unset_variable_is_eqv0008() {
        if std::env::var_os(TOOLS_VAR).is_some() {
            // Under `nix develop .#synth` the variable is set: the test is about the
            // unset case, so run the check on a child that has it removed.
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new(exe)
                .args(["--exact", "equiv::runner::tests::unset_variable_is_eqv0008"])
                .env_remove(TOOLS_VAR)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{text}");
            // The child must have run this test, and only it.
            assert!(text.contains("1 passed"), "{text}");
            return;
        }
        let e = ProcessRunner::from_env(Job::default()).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "no tool manifest: set SC_EQUIV_TOOLS to an equiv-tools.json"
        );
    }

    #[test]
    fn hash_mismatch_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let m = setup(d.path(), "exit 0");
        let mut s = std::fs::read_to_string(d.path().join("slang")).unwrap();
        s.push_str("# changed\n");
        std::fs::write(d.path().join("slang"), s).unwrap();
        let e = load(&m).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "tool `slang` (binary slang) does not match its pinned blake3 digest"
        );
    }

    #[test]
    fn identify_reports_the_pin_and_unlisted_tools_are_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "exit 0")).unwrap();
        let id = r.identify(Tool::SlangDriver).unwrap();
        assert_eq!(id.version, "9.9");
        assert_eq!(id.blake3, digest_file(&id.path).unwrap());
        let e = r.identify(Tool::Certifaiger).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "tool `certifaiger` is not listed in the tool manifest SC_EQUIV_TOOLS"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn exit_code_reported() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "echo \"out $1\"; echo oops >&2; exit 7")).unwrap();
        let res = r
            .run(&inv(d.path(), &["a"], 100), &limits(GENEROUS, 1 << 40))
            .unwrap();
        assert_eq!(res.exit, Some(7));
        assert_eq!(res.stdout, b"out a\n");
        assert_eq!(res.stderr, b"oops\n");
        assert!(!res.truncated);
        assert_eq!(res.stopped, None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_environment_is_the_given_variables_only() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "echo \"$TMPDIR|$LC_ALL|$HOME\"")).unwrap();
        let mut i = inv(d.path(), &[], 100);
        i.env = vec![(OsString::from("TMPDIR"), OsString::from("/x/y"))];
        let res = r.run(&i, &limits(GENEROUS, 1 << 40)).unwrap();
        assert_eq!(res.stdout, b"/x/y|C|\n");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn stdout_cap_truncates() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "echo 0123456789")).unwrap();
        let res = r
            .run(&inv(d.path(), &[], 4), &limits(GENEROUS, 1 << 40))
            .unwrap();
        assert_eq!(res.stdout, b"0123");
        assert!(res.truncated);
        assert_eq!(res.exit, Some(0));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn stdout_to_a_file() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "echo hello")).unwrap();
        let mut i = inv(d.path(), &[], 4);
        i.stdout = Capture::File(PathBuf::from("out.txt"));
        let res = r.run(&i, &limits(GENEROUS, 1 << 40)).unwrap();
        assert_eq!(res.stdout, Vec::<u8>::new());
        assert!(!res.truncated);
        assert_eq!(std::fs::read(d.path().join("out.txt")).unwrap(), b"hello\n");
    }

    /// True when a process with this pid exists (a zombie counts as gone).
    #[cfg(target_os = "linux")]
    fn alive(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
    }

    /// The pid in the file, once it holds one.
    #[cfg(target_os = "linux")]
    fn try_pid(path: &Path) -> Option<i32> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    /// The pid in the file, which the run has written before it returned.
    #[cfg(target_os = "linux")]
    fn read_pid(path: &Path) -> i32 {
        try_pid(path).unwrap_or_else(|| panic!("no pid in {}", path.display()))
    }

    /// The kill has been sent and init reaps the process; allow it a moment.
    #[cfg(target_os = "linux")]
    fn gone(pid: i32) -> bool {
        for _ in 0..400 {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    /// The body of a tool that starts the shell commands `helper` in a group of its own
    /// (bash with job control gives a background job a group, as a limiter that calls
    /// `setpgrp` does; the real `check` runs its tools this way) and records its pid.
    #[cfg(target_os = "linux")]
    fn escaping(dir: &Path, helper: &str) -> String {
        let path = std::env::var("PATH").unwrap_or_default();
        let script = dir.join("helper.sh");
        // The helper starts its work only once its pid is recorded, so a test that stops
        // the tool at a limit finds the pid however late the shell got to write it.
        let pidfile = dir.join("helper.pid");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nexport PATH='{path}'\nuntil [ -s {} ]; do sleep 0.01; done\n{helper}\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!(
            "bash -c 'set -m; {} & echo $! > {}; wait'",
            script.display(),
            dir.join("helper.pid").display()
        )
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn time_limit_kills_the_group() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("child.pid");
        // A child that sleeps in the group, and a parent that waits for it.
        let r = load(&setup(
            d.path(),
            &format!("sleep 120 &\necho $! > {}\nwait", pidfile.display()),
        ))
        .unwrap();
        let res = r
            .run(
                &inv(d.path(), &[], 100),
                &limits(Duration::from_millis(300), 1 << 40),
            )
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Time));
        assert_eq!(res.exit, None);
        assert!(
            gone(read_pid(&pidfile)),
            "the child of the tool outlived the run"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn time_limit_kills_a_helper_in_another_group() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), &escaping(d.path(), "sleep 120"))).unwrap();
        let res = r
            .run(
                &inv(d.path(), &[], 100),
                &limits(Duration::from_millis(300), 1 << 40),
            )
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Time));
        assert!(gone(read_pid(&d.path().join("helper.pid"))));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn memory_cap_stops_the_tool_and_its_children() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("child.pid");
        // A background child first, then 80 MB held by the shell itself.
        let r = load(&setup(
            d.path(),
            &format!(
                "sleep 120 &\necho $! > {}\nx=$(head -c 80000000 /dev/zero | tr '\\0' a)\nsleep 120",
                pidfile.display()
            ),
        ))
        .unwrap();
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 20_000_000))
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Memory));
        assert_eq!(res.exit, None);
        assert!(res.peak_rss_bytes.unwrap() > 20_000_000);
        assert!(
            gone(read_pid(&pidfile)),
            "the child outlived the memory stop"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn memory_cap_counts_a_helper_in_another_group() {
        let d = tempfile::tempdir().unwrap();
        // The tool itself holds little; its helper, in a group of its own, holds 80 MB.
        let helper = "x=$(head -c 80000000 /dev/zero | tr '\\0' a); sleep 120";
        let r = load(&setup(d.path(), &escaping(d.path(), helper))).unwrap();
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 20_000_000))
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Memory));
        assert!(gone(read_pid(&d.path().join("helper.pid"))));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn cancel_stops_the_tool() {
        let d = tempfile::tempdir().unwrap();
        let job = Job::default();
        job.cancel();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "sleep 120"), job).unwrap();
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 1 << 40))
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Cancelled));
    }

    /// Cancels `job` once `ready` returns true. The thread ends without a cancel when `done`
    /// is set first (the run ended by itself), so a slow start under load never leaves the
    /// run to its time limit and no bound of the thread's own can fail it.
    #[allow(
        clippy::disallowed_methods,
        reason = "a test thread that cancels the job once the tool has reached a state"
    )]
    #[cfg(target_os = "linux")]
    fn cancel_when(
        job: &Job,
        done: &Arc<AtomicBool>,
        ready: impl Fn() -> bool + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let (job, done) = (job.clone(), Arc::clone(done));
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                if ready() {
                    job.cancel();
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn cancel_kills_a_helper_in_another_group() {
        let d = tempfile::tempdir().unwrap();
        let job = Job::default();
        let r = ProcessRunner::from_manifest(
            &setup(d.path(), &escaping(d.path(), "sleep 120")),
            job.clone(),
        )
        .unwrap();
        let pidfile = d.path().join("helper.pid");
        let done = Arc::new(AtomicBool::new(false));
        let canceller = cancel_when(&job, &done, {
            let pidfile = pidfile.clone();
            move || try_pid(&pidfile).is_some()
        });
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 1 << 40))
            .unwrap();
        done.store(true, Ordering::Release);
        canceller.join().unwrap();
        assert_eq!(res.stopped, Some(StopReason::Cancelled));
        assert!(gone(read_pid(&pidfile)));
    }

    /// The tool writes 300 kB (more than a pipe holds, so it goes on only while the pipe is
    /// drained), marks the file `printed` and then prints without end. The run is cancelled
    /// when the mark exists, so no wall-clock window decides what was captured.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_tool_that_never_stops_printing_keeps_the_cap() {
        let d = tempfile::tempdir().unwrap();
        let job = Job::default();
        let r = ProcessRunner::from_manifest(
            &setup(d.path(), "yes | head -c 300000\ntouch printed\nexec yes"),
            job.clone(),
        )
        .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let canceller = cancel_when(&job, &done, {
            let mark = d.path().join("printed");
            move || mark.exists()
        });
        let res = r
            .run(&inv(d.path(), &[], 16), &limits(GENEROUS, 1 << 40))
            .unwrap();
        done.store(true, Ordering::Release);
        canceller.join().unwrap();
        assert_eq!(res.stopped, Some(StopReason::Cancelled));
        assert_eq!(res.stdout, b"y\ny\ny\ny\ny\ny\ny\ny\n");
        assert!(res.truncated);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_tool_that_cannot_start_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let r = load(&setup(d.path(), "exit 0")).unwrap();
        let mut i = inv(d.path(), &[], 4);
        i.cwd = d.path().join("missing");
        let e = r.run(&i, &limits(GENEROUS, 1 << 40)).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert!(
            e.message
                .starts_with("tool SlangDriver cannot start (binary slang): "),
            "{}",
            e.message
        );
    }
}
