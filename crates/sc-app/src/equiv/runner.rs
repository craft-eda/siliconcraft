//! The equivalence `Runner`: pinned tools run as supervised processes.
//!
//! The supervision (process group, kill, cancellation, memory cap over the group) is
//! `sc_worker::proc`; the pin check is the blake3 digest of `sc_worker::pin`. The tools need
//! the run directory, so there is no sandbox beyond the process group.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv::codes::EQV0008;
use sc_equiv::runner::{
    Capture, Invocation, Limits, ProcessResult, Runner, StopReason, Tool, ToolIdentity,
};
use sc_kernel::Job;
use sc_worker::{Process, Watch, Watched, digest_file, watch};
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

/// The name of a tool in the manifest, or `None` for a tool this runner does not know.
fn manifest_name(tool: Tool) -> Option<&'static str> {
    match tool {
        Tool::SlangDriver => Some("slang"),
        Tool::Certifaiger => Some("certifaiger"),
        _ => None,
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
    /// # Errors
    ///
    /// `EQV0008` when the variable is not set, or as for [`ProcessRunner::from_manifest`].
    pub fn from_env() -> Result<Self, Diagnostic> {
        let path = std::env::var_os(TOOLS_VAR).ok_or_else(|| {
            unavailable(format!(
                "no tool manifest: set {TOOLS_VAR} to an equiv-tools.json"
            ))
        })?;
        Self::from_manifest(Path::new(&path))
    }

    /// Loads a tool manifest (`{"format":1,"tools":{name:{path,version,blake3,..}}}`) and
    /// checks the blake3 digest of every tool binary.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the file cannot be read or parsed, its format is not 1, a path is
    /// relative, a binary cannot be read or a digest differs from the pinned one.
    pub fn from_manifest(path: &Path) -> Result<Self, Diagnostic> {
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
        Ok(Self {
            tools,
            job: Job::default(),
        })
    }

    /// The same runner, stopping its processes when `job` is cancelled
    /// ([`StopReason::Cancelled`]).
    #[must_use]
    pub fn with_job(mut self, job: Job) -> Self {
        self.job = job;
        self
    }
}

/// Where one stream goes while the process runs.
enum Sink {
    Memory(File, usize),
    File,
}

/// Opens the file a stream is written to.
fn open_stream(c: &Capture, cwd: &Path) -> Result<(File, Sink), Diagnostic> {
    match c {
        Capture::Memory { cap_bytes } => {
            let f = tempfile::tempfile()
                .map_err(|e| unavailable(format!("cannot create a capture file: {e}")))?;
            let clone = f
                .try_clone()
                .map_err(|e| unavailable(format!("cannot create a capture file: {e}")))?;
            Ok((f, Sink::Memory(clone, *cap_bytes)))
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
        Sink::Memory(mut f, cap) => {
            let mut buf = Vec::new();
            if f.seek(SeekFrom::Start(0)).is_err() {
                return (buf, false);
            }
            let _ = f.by_ref().take(cap as u64 + 1).read_to_end(&mut buf);
            let truncated = buf.len() > cap;
            buf.truncate(cap);
            (buf, truncated)
        }
    }
}

impl Runner for ProcessRunner {
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic> {
        let name = manifest_name(tool)
            .ok_or_else(|| unavailable(format!("tool {tool:?} has no entry in the manifest")))?;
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
        let (out, out_sink) = open_stream(&inv.stdout, &inv.cwd)?;
        let (err, err_sink) = open_stream(&inv.stderr, &inv.cwd)?;
        let start = std::time::Instant::now();
        let mut p = Process::spawn(&id.path, &inv.args, &inv.cwd, None, out, err).map_err(|e| {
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

    use super::*;

    const GENEROUS: Duration = Duration::from_secs(60);

    /// A manifest in `dir` with the tool `slang` being a shell script with `body`.
    fn setup(dir: &Path, body: &str) -> PathBuf {
        let path = std::env::var("PATH").unwrap_or_default();
        let script = dir.join("slang");
        std::fs::write(&script, format!("#!/bin/sh\nPATH='{path}'\n{body}\n")).unwrap();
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

    fn inv(dir: &Path, args: &[&str], cap: usize) -> Invocation {
        Invocation {
            tool: Tool::SlangDriver,
            args: args.iter().map(OsString::from).collect(),
            cwd: dir.to_owned(),
            stdout: Capture::Memory { cap_bytes: cap },
            stderr: Capture::Memory { cap_bytes: 1024 },
        }
    }

    fn limits(time: Duration, memory_bytes: u64) -> Limits {
        Limits { time, memory_bytes }
    }

    #[test]
    fn missing_manifest_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let e = ProcessRunner::from_manifest(&d.path().join("none.json")).unwrap_err();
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
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            return;
        }
        let e = ProcessRunner::from_env().unwrap_err();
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
        std::fs::OpenOptions::new()
            .append(true)
            .open(d.path().join("slang"))
            .unwrap();
        let mut s = std::fs::read_to_string(d.path().join("slang")).unwrap();
        s.push_str("# changed\n");
        std::fs::write(d.path().join("slang"), s).unwrap();
        let e = ProcessRunner::from_manifest(&m).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert_eq!(
            e.message,
            "tool `slang` (binary slang) does not match its pinned blake3 digest"
        );
    }

    #[test]
    fn identify_reports_the_pin_and_unlisted_tools_are_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "exit 0")).unwrap();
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
    fn exit_code_reported() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(
            d.path(),
            "echo \"out $1\"; echo oops >&2; exit 7",
        ))
        .unwrap();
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
    fn stdout_cap_truncates() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "echo 0123456789")).unwrap();
        let res = r
            .run(&inv(d.path(), &[], 4), &limits(GENEROUS, 1 << 40))
            .unwrap();
        assert_eq!(res.stdout, b"0123");
        assert!(res.truncated);
        assert_eq!(res.exit, Some(0));
    }

    #[test]
    fn stdout_to_a_file() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "echo hello")).unwrap();
        let mut i = inv(d.path(), &[], 4);
        i.stdout = Capture::File(PathBuf::from("out.txt"));
        let res = r.run(&i, &limits(GENEROUS, 1 << 40)).unwrap();
        assert_eq!(res.stdout, Vec::<u8>::new());
        assert!(!res.truncated);
        assert_eq!(std::fs::read(d.path().join("out.txt")).unwrap(), b"hello\n");
    }

    /// True when a process with this pid exists (a zombie counts as gone).
    fn alive(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
    }

    #[test]
    fn time_limit_kills_the_group() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("child.pid");
        // A child that sleeps in the group, and a parent that waits for it.
        let r = ProcessRunner::from_manifest(&setup(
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
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // The kill has been sent and the child reaped by init; allow it a moment.
        for _ in 0..200 {
            if !alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!alive(pid), "the child of the tool outlived the run");
    }

    #[test]
    fn memory_cap_stops_the_tool() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(
            d.path(),
            "x=$(head -c 80000000 /dev/zero | tr '\\0' a)\nsleep 120",
        ))
        .unwrap();
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 20_000_000))
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Memory));
        assert_eq!(res.exit, None);
        assert!(res.peak_rss_bytes.unwrap() > 20_000_000);
    }

    #[test]
    fn cancel_stops_the_tool() {
        let d = tempfile::tempdir().unwrap();
        let job = Job::default();
        job.cancel();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "sleep 120"))
            .unwrap()
            .with_job(job);
        let res = r
            .run(&inv(d.path(), &[], 100), &limits(GENEROUS, 1 << 40))
            .unwrap();
        assert_eq!(res.stopped, Some(StopReason::Cancelled));
    }

    #[test]
    fn a_tool_that_cannot_start_is_eqv0008() {
        let d = tempfile::tempdir().unwrap();
        let r = ProcessRunner::from_manifest(&setup(d.path(), "exit 0")).unwrap();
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
