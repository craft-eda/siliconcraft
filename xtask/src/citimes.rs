//! The record of a `cargo xtask ci` run: for each step its wall time, the CPU time of its
//! child processes, what cargo compiled and what sccache served. A table goes to stderr at the
//! end, one JSON line goes to `<git common dir>/sc-ci-times.jsonl`, and `cargo xtask ci-times`
//! reads the file.
//!
//! The one choke point is [`exec`], which `cmd::run_with` and `cmd::output_with` call. The work
//! that is not an external command (layers, ratchet, lints) is wrapped in [`step`]. Without
//! [`begin`] nothing is recorded and `exec` is a plain process start.
//!
//! What a step reports about the compiler:
//! - `cargo build`, `check`, `clippy` and `doc` run with `--message-format
//!   json-render-diagnostics`. Cargo prints the human diagnostics on stderr as before and one
//!   JSON line per finished unit on stdout, which is all that stdout holds for these commands.
//!   A package counts as compiled when one of its units was not fresh.
//! - `cargo nextest run` and `list` own their stdout, so their stderr is copied through to ours
//!   chunk by chunk and read on the way: the `Compiling` lines give the compiled packages (fresh
//!   packages are not printed, so `fresh` is unknown) and the `Starting N tests` line gives the
//!   end of the build part. Colour is kept (`CARGO_TERM_COLOR=always` when stderr is a
//!   terminal), but the nextest progress bar is not drawn through a pipe.
//! - `cargo run` of `xtask-stack` has the program's own stdout, so it is not counted; `stack`
//!   builds the package first with `cargo build`, which is counted, so the run is only the run.
//!
//! A nested `cargo xtask` (inside `nix develop`) writes its steps to the file named by
//! `SC_CI_CHILD_LOG`, and the step that started it shows them as its children.
//!
//! The recorder holds one entry per step (bounded by the number of steps, and the compiled
//! package names of a step by the workspace size) and copies stderr in 8 KiB chunks with a
//! partial line capped at 64 KiB, so nothing grows with the run time.

#![allow(
    clippy::disallowed_methods,
    reason = "this module measures wall time, the host and the thread count; nothing here reaches a result of the tools"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cmd;

/// The most lines the record file keeps; the oldest are dropped when a run adds one past it.
pub const MAX_LINES: usize = 2000;

/// The record file, in the git common directory (shared by all worktrees of the host).
const FILE_NAME: &str = "sc-ci-times.jsonl";

/// The environment variable that names the file a nested `cargo xtask` writes its steps to.
const CHILD_LOG: &str = "SC_CI_CHILD_LOG";

/// The longest partial line the stderr scanner keeps.
const LINE_CAP: usize = 64 * 1024;

/// The longest step name.
const NAME_CAP: usize = 100;

/// What a step spends its time on, for the shares of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Compiling or linting (the build part of a test run is counted here too).
    Compile,
    /// Running tests.
    Test,
    /// Compiling and running, not told apart.
    Mixed,
    /// Everything else.
    #[default]
    Other,
}

/// The sccache counters of one step (the difference of two `--show-stats` readings).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sccache {
    pub requests: u64,
    pub hits: u64,
    pub misses: u64,
    pub not_cacheable: u64,
}

/// One measured step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// The command line as printed after `$ `, with `-p` lists and filters shortened.
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    /// 0 for a step of the run, more for a step inside another one.
    #[serde(default)]
    pub depth: u8,
    pub wall_s: f64,
    /// User plus system time of the child processes the step waited for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_s: Option<f64>,
    /// The exit code (128 plus the signal after a signal).
    #[serde(default)]
    pub exit: i32,
    /// Packages cargo compiled. `None` when the step is not counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled: Option<u32>,
    /// Packages cargo found fresh. `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<u32>,
    /// The compiled path packages with the kind of their first compiled target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crates: Vec<String>,
    /// Test runs: the seconds until the tests start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_s: Option<f64>,
    /// Test runs: the seconds from the start of the tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_s: Option<f64>,
    /// Test runs: the number of tests that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_run: Option<u32>,
    /// The test list: binaries whose result was cached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binaries_cached: Option<u32>,
    /// The test list: binaries that have to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binaries_to_run: Option<u32>,
    /// `None` when sccache is not in use or the step is not a cargo step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sccache: Option<Sccache>,
}

/// One run: the line of the record file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    /// Seconds since the epoch at the end of the run.
    pub time: u64,
    pub host: String,
    pub commit: String,
    pub tree: String,
    pub dirty: bool,
    /// `full` or `affected`.
    pub mode: String,
    pub crates: Vec<String>,
    pub threads: usize,
    pub load_start: Option<f64>,
    pub load_end: Option<f64>,
    pub wall_s: f64,
    pub ok: bool,
    /// Whether `RUSTC_WRAPPER` is sccache, so the steps carry its counters.
    pub sccache: bool,
    pub steps: Vec<Step>,
}

struct Rec {
    start: Instant,
    load_start: Option<f64>,
    steps: Vec<Step>,
    sccache: bool,
    mode: String,
    crates: Vec<String>,
    /// `Some` in a nested `cargo xtask`: where its steps go.
    child_log: Option<PathBuf>,
}

static REC: Mutex<Option<Rec>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Rec) -> T) -> Option<T> {
    let mut g = REC.lock().ok()?;
    g.as_mut().map(f)
}

/// Whether a run is being recorded.
pub fn active() -> bool {
    with(|_| ()).is_some()
}

/// Starts recording a run.
pub fn begin() {
    if let Ok(mut g) = REC.lock() {
        *g = Some(Rec {
            start: Instant::now(),
            load_start: load_average(),
            steps: Vec::new(),
            sccache: crate::cache::sccache_active(),
            mode: String::new(),
            crates: Vec::new(),
            child_log: None,
        });
    }
}

/// Starts recording in a nested `cargo xtask` when an outer run asked for it.
pub fn begin_child() {
    if let Some(p) = std::env::var_os(CHILD_LOG) {
        begin();
        with(|r| r.child_log = Some(PathBuf::from(p)));
    }
}

/// The end of a nested `cargo xtask`: hands the steps to the outer run.
pub fn end_child() {
    let taken = REC.lock().ok().and_then(|mut g| g.take());
    let Some(Rec {
        steps,
        child_log: Some(path),
        ..
    }) = taken
    else {
        return;
    };
    let mut text = String::new();
    for s in &steps {
        if let Ok(l) = serde_json::to_string(s) {
            text.push_str(&l);
            text.push('\n');
        }
    }
    if let Ok(mut f) = OpenOptions::new().append(true).open(path) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// Names the mode and the selected crates of the run.
pub fn set_selection(mode: &str, crates: &[String]) {
    with(|r| {
        mode.clone_into(&mut r.mode);
        r.crates = crates.to_vec();
    });
}

/// Records the test binaries of the cache on the step that listed them.
pub fn note_cache(cached: usize, to_run: usize) {
    with(|r| {
        if let Some(s) = r.steps.last_mut() {
            s.binaries_cached = u32::try_from(cached).ok();
            s.binaries_to_run = u32::try_from(to_run).ok();
        }
    });
}

/// Runs `f` as a step that is not an external command. Steps that `f` records become its
/// children.
///
/// # Errors
/// The error of `f`.
pub fn step<T>(name: &str, kind: Kind, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let Some(first) = with(|r| r.steps.len()) else {
        return f();
    };
    let t0 = Instant::now();
    let c0 = children_cpu_s();
    let out = f();
    let wall = t0.elapsed().as_secs_f64();
    let cpu = delta(c0, children_cpu_s());
    with(|r| {
        let at = first.min(r.steps.len());
        for s in &mut r.steps[at..] {
            s.depth = s.depth.saturating_add(1);
        }
        r.steps.insert(
            at,
            Step {
                name: name.to_owned(),
                kind,
                wall_s: round3(wall),
                cpu_s: cpu.map(round3),
                exit: i32::from(out.is_err()),
                ..Step::default()
            },
        );
    });
    out
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn delta(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    Some((b? - a?).max(0.0))
}

/// User plus system seconds of the children this process has waited for (Linux).
fn children_cpu_s() -> Option<f64> {
    let s = fs::read_to_string("/proc/self/stat").ok()?;
    cpu_from_stat(&s)
}

/// `cutime + cstime` of a `/proc/<pid>/stat` line, in seconds (the clock tick of the Linux
/// interface is 100 per second).
fn cpu_from_stat(stat: &str) -> Option<f64> {
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    // After the name: state is field 3, so cutime (16) and cstime (17) are at 13 and 14.
    let cu: u64 = f.get(13)?.parse().ok()?;
    let cs: u64 = f.get(14)?.parse().ok()?;
    #[allow(clippy::cast_precision_loss)]
    Some((cu + cs) as f64 / 100.0)
}

fn load_average() -> Option<f64> {
    fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// How the output of a process is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tap {
    None,
    /// Cargo's JSON messages on stdout.
    Json,
    /// The human stderr of nextest.
    Nextest,
}

fn tap_of(program: &str, args: &[&str], capture: bool) -> Tap {
    if program != "cargo" {
        return Tap::None;
    }
    match (args.first().copied(), args.get(1).copied()) {
        (Some("build" | "check" | "clippy" | "doc"), _) if !capture => Tap::Json,
        (Some("nextest"), Some("run" | "list")) => Tap::Nextest,
        _ => Tap::None,
    }
}

fn kind_of(program: &str, args: &[&str]) -> Kind {
    match (program, args.first().copied(), args.get(1).copied()) {
        ("cargo", Some("build" | "check" | "clippy" | "doc"), _)
        | ("cargo", Some("nextest"), Some("list")) => Kind::Compile,
        ("cargo", Some("nextest"), Some("run")) => Kind::Test,
        ("cargo", Some("run"), _) => Kind::Mixed,
        _ => Kind::Other,
    }
}

/// The command line as printed, shortened: runs of `-p NAME` become `-p(N)`, the filter after
/// `-E` becomes `...`, and the text is capped.
fn short_name(program: &str, args: &[String]) -> String {
    let mut out: Vec<String> = vec![program.to_owned()];
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-p" && i + 1 < args.len() {
            let mut n = 0;
            while i + 1 < args.len() && args[i] == "-p" {
                n += 1;
                i += 2;
            }
            out.push(format!("-p({n})"));
        } else if args[i] == "-E" && i + 1 < args.len() {
            out.push("-E ...".to_owned());
            i += 2;
        } else {
            out.push(args[i].clone());
            i += 1;
        }
    }
    let s = out.join(" ");
    if s.chars().count() > NAME_CAP {
        let cut: String = s.chars().take(NAME_CAP - 3).collect();
        format!("{cut}...")
    } else {
        s
    }
}

/// What the output scan found.
#[derive(Default)]
struct Seen {
    compiled: Option<u32>,
    fresh: Option<u32>,
    crates: Vec<String>,
    /// Seconds from the start to the line `Starting N tests across M binaries`, and N.
    starting: Option<(f64, u32)>,
}

#[derive(Deserialize)]
struct Artifact {
    package_id: Option<String>,
    target: Option<ArtifactTarget>,
    fresh: Option<bool>,
}

#[derive(Deserialize)]
struct ArtifactTarget {
    #[serde(default)]
    kind: Vec<String>,
}

/// The package name in a cargo package id (`path+file:///x/crates/a#a@0.1.0` or the older
/// `path+file:///x/crates/a#0.1.0`).
fn package_name(id: &str) -> Option<String> {
    let (loc, frag) = id.split_once('#')?;
    if let Some((n, _)) = frag.split_once('@') {
        return Some(n.to_owned());
    }
    loc.rsplit('/').next().map(str::to_owned)
}

/// Reads the `compiler-artifact` lines of cargo's JSON messages.
#[derive(Default)]
struct JsonScan {
    /// Per package: whether a unit of it was compiled; the names of compiled path packages.
    pkgs: BTreeMap<String, bool>,
    crates: BTreeSet<String>,
}

impl JsonScan {
    fn line(&mut self, line: &str) {
        if !line.contains("\"compiler-artifact\"") {
            return;
        }
        let Ok(a) = serde_json::from_str::<Artifact>(line) else {
            return;
        };
        let Some(id) = a.package_id else { return };
        let compiled = a.fresh == Some(false);
        let e = self.pkgs.entry(id.clone()).or_insert(false);
        *e |= compiled;
        if compiled && id.starts_with("path+") {
            let kind = a
                .target
                .and_then(|t| t.kind.into_iter().next())
                .unwrap_or_default();
            self.crates.insert(format!(
                "{} ({kind})",
                package_name(&id).unwrap_or_else(|| id.clone())
            ));
        }
    }

    fn seen(self) -> Seen {
        let compiled = self.pkgs.values().filter(|c| **c).count();
        Seen {
            compiled: u32::try_from(compiled).ok(),
            fresh: u32::try_from(self.pkgs.len() - compiled).ok(),
            crates: self.crates.into_iter().collect(),
            starting: None,
        }
    }
}

/// Removes the terminal colour sequences of a line.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reads the human output of nextest, a chunk at a time.
struct LineScan {
    buf: Vec<u8>,
    t0: Instant,
    compiled: BTreeSet<String>,
    crates: BTreeSet<String>,
    starting: Option<(f64, u32)>,
}

impl LineScan {
    fn new(t0: Instant) -> Self {
        Self {
            buf: Vec::new(),
            t0,
            compiled: BTreeSet::new(),
            crates: BTreeSet::new(),
            starting: None,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        for &b in chunk {
            if b == b'\n' || b == b'\r' {
                let line = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                self.line(&line);
            } else if self.buf.len() < LINE_CAP {
                self.buf.push(b);
            }
        }
    }

    fn line(&mut self, raw: &str) {
        let plain = strip_ansi(raw);
        let t = plain.trim_start();
        if let Some(rest) = t.strip_prefix("Compiling ") {
            let mut w = rest.split_whitespace();
            let (Some(name), Some(ver)) = (w.next(), w.next()) else {
                return;
            };
            let id = format!("{name} {ver}");
            if self.compiled.insert(id) && w.next().is_some_and(|p| p.starts_with("(/")) {
                self.crates.insert(name.to_owned());
            }
        } else if self.starting.is_none()
            && t.starts_with("Starting ")
            && t.contains(" tests across ")
        {
            let n = t["Starting ".len()..]
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            self.starting = Some((self.t0.elapsed().as_secs_f64(), n));
        }
    }

    fn seen(self) -> Seen {
        Seen {
            compiled: u32::try_from(self.compiled.len()).ok(),
            fresh: None,
            crates: self.crates.into_iter().collect(),
            starting: self.starting,
        }
    }
}

/// The result of [`exec`].
pub struct Exec {
    pub status: ExitStatus,
    /// The standard output, when it was asked for.
    pub stdout: Vec<u8>,
}

fn plain(c: &mut Command, capture: bool) -> std::io::Result<Exec> {
    if capture {
        let o = c.stderr(Stdio::inherit()).output()?;
        Ok(Exec {
            status: o.status,
            stdout: o.stdout,
        })
    } else {
        Ok(Exec {
            status: c.status()?,
            stdout: Vec::new(),
        })
    }
}

fn exit_code(s: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    s.code()
        .or_else(|| s.signal().map(|n| 128 + n))
        .unwrap_or(1)
}

/// Starts `build(args)` and measures it when a run is recorded; otherwise it only runs it.
/// `capture` collects the standard output.
///
/// # Errors
/// The process cannot start or its output cannot be read.
pub fn exec(
    program: &str,
    args: &[&str],
    capture: bool,
    build: impl Fn(&[&str]) -> Command,
) -> std::io::Result<Exec> {
    if !active() {
        return plain(&mut build(args), capture);
    }
    let tap = tap_of(program, args, capture);
    let mut full: Vec<&str> = args.to_vec();
    if tap == Tap::Json {
        full.insert(1, "--message-format=json-render-diagnostics");
    }
    let mut c = build(&full);
    let nested = (program == "nix")
        .then(|| tempfile::NamedTempFile::new().ok())
        .flatten();
    if let Some(f) = &nested {
        c.env(CHILD_LOG, f.path());
    }
    if tap == Tap::Nextest && std::io::stderr().is_terminal() {
        c.env("CARGO_TERM_COLOR", "always");
    }
    let sccache_on = with(|r| r.sccache).unwrap_or(false) && program == "cargo";
    let s0 = sccache_on.then(sccache_stats).flatten();
    let c0 = children_cpu_s();
    let t0 = Instant::now();
    let (status, stdout, seen) = drive(&mut c, tap, capture, t0)?;
    let wall = t0.elapsed().as_secs_f64();
    let cpu = delta(c0, children_cpu_s());
    let sc = delta_sccache(s0, sccache_on.then(sccache_stats).flatten());
    let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut step = Step {
        name: short_name(program, &owned),
        kind: kind_of(program, args),
        wall_s: round3(wall),
        cpu_s: cpu.map(round3),
        exit: exit_code(status),
        compiled: seen.compiled,
        fresh: seen.fresh,
        crates: seen.crates,
        sccache: sc,
        ..Step::default()
    };
    if tap == Tap::Nextest && args.get(1) == Some(&"run") {
        let build_s = seen.starting.map_or(wall, |(t, _)| t.min(wall));
        step.build_s = Some(round3(build_s));
        step.run_s = seen.starting.map(|_| round3(wall - build_s));
        step.tests_run = seen.starting.map(|(_, n)| n);
    }
    let children = nested.map(|f| read_children(f.path())).unwrap_or_default();
    with(|r| {
        r.steps.push(step);
        for mut ch in children {
            ch.depth = ch.depth.saturating_add(1);
            r.steps.push(ch);
        }
    });
    Ok(Exec { status, stdout })
}

/// Runs a prepared command as a step called `label` (the compiler is not counted).
///
/// # Errors
/// The process cannot start.
pub fn exec_named(label: &str, kind: Kind, c: &mut Command) -> std::io::Result<ExitStatus> {
    if !active() {
        return c.status();
    }
    let c0 = children_cpu_s();
    let t0 = Instant::now();
    let status = c.status()?;
    let wall = t0.elapsed().as_secs_f64();
    let cpu = delta(c0, children_cpu_s());
    with(|r| {
        r.steps.push(Step {
            name: label.chars().take(NAME_CAP).collect(),
            kind,
            wall_s: round3(wall),
            cpu_s: cpu.map(round3),
            exit: exit_code(status),
            ..Step::default()
        });
    });
    Ok(status)
}

fn read_children(path: &Path) -> Vec<Step> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Starts the child, reads what the tap asks for and waits for it.
fn drive(
    c: &mut Command,
    tap: Tap,
    capture: bool,
    t0: Instant,
) -> std::io::Result<(ExitStatus, Vec<u8>, Seen)> {
    match tap {
        Tap::Json => c.stdout(Stdio::piped()),
        Tap::Nextest => c.stderr(Stdio::piped()),
        Tap::None => c,
    };
    if capture && tap != Tap::Json {
        c.stdout(Stdio::piped());
    }
    let mut child: Child = c.spawn()?;
    let stderr_reader = (tap == Tap::Nextest)
        .then(|| child.stderr.take())
        .flatten()
        .map(|mut e| {
            std::thread::spawn(move || {
                let mut scan = LineScan::new(t0);
                let mut chunk = [0u8; 8192];
                let mut err = std::io::stderr();
                while let Ok(n) = e.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let _ = err.write_all(&chunk[..n]);
                    let _ = err.flush();
                    scan.feed(&chunk[..n]);
                }
                scan.seen()
            })
        });
    let mut stdout = Vec::new();
    let mut json = JsonScan::default();
    if let Some(out) = child.stdout.take() {
        if tap == Tap::Json {
            let mut r = BufReader::new(out);
            let mut line = Vec::new();
            loop {
                line.clear();
                if r.read_until(b'\n', &mut line)? == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&line);
                if text.trim_start().starts_with('{') {
                    json.line(&text);
                } else {
                    // Not a cargo message: it is the output of the command.
                    let _ = std::io::stdout().write_all(&line);
                }
            }
        } else {
            let mut out = out;
            out.read_to_end(&mut stdout)?;
        }
    }
    let status = child.wait()?;
    let seen = match stderr_reader {
        Some(h) => h.join().unwrap_or_default(),
        None if tap == Tap::Json => json.seen(),
        None => Seen::default(),
    };
    Ok((status, stdout, seen))
}

/// The counters of `sccache --show-stats --stats-format json`.
fn parse_sccache(json: &str) -> Option<Sccache> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let s = v.get("stats")?;
    let sum = |k: &str| -> u64 {
        s.get(k)
            .and_then(|c| c.get("counts"))
            .and_then(serde_json::Value::as_object)
            .map_or(0, |m| {
                m.values().filter_map(serde_json::Value::as_u64).sum()
            })
    };
    let num = |k: &str| s.get(k).and_then(serde_json::Value::as_u64).unwrap_or(0);
    Some(Sccache {
        requests: num("compile_requests"),
        hits: sum("cache_hits"),
        misses: sum("cache_misses"),
        not_cacheable: num("requests_not_cacheable"),
    })
}

fn sccache_stats() -> Option<Sccache> {
    let out = Command::new("sccache")
        .args(["--show-stats", "--stats-format", "json"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_sccache(std::str::from_utf8(&out.stdout).ok()?)
}

fn delta_sccache(a: Option<Sccache>, b: Option<Sccache>) -> Option<Sccache> {
    let (a, b) = (a?, b?);
    Some(Sccache {
        requests: b.requests.saturating_sub(a.requests),
        hits: b.hits.saturating_sub(a.hits),
        misses: b.misses.saturating_sub(a.misses),
        not_cacheable: b.not_cacheable.saturating_sub(a.not_cacheable),
    })
}

/// The seconds of the steps of depth 0 by what they spent time on:
/// `[compile, test, mixed, other]`.
fn shares(steps: &[Step]) -> [f64; 4] {
    let mut t = [0.0; 4];
    for s in steps.iter().filter(|s| s.depth == 0) {
        match (s.kind, s.build_s, s.run_s) {
            (Kind::Test, Some(b), r) => {
                t[0] += b;
                t[1] += r.unwrap_or(0.0);
            }
            (Kind::Compile, ..) => t[0] += s.wall_s,
            (Kind::Test, ..) => t[1] += s.wall_s,
            (Kind::Mixed, ..) => t[2] += s.wall_s,
            (Kind::Other, ..) => t[3] += s.wall_s,
        }
    }
    t
}

/// The table printed at the end of a run.
pub fn render_table(run: &Run) -> String {
    use std::fmt::Write as _;
    let width = run
        .steps
        .iter()
        .map(|s| s.name.chars().count() + 2 * usize::from(s.depth))
        .max()
        .unwrap_or(4)
        .max(5);
    let mut o = String::new();
    let _ = writeln!(
        o,
        "ci times: {:width$}  {:>8} {:>8} {:>11} {:>11}",
        "step", "wall s", "cpu s", "compiled", "sccache",
    );
    let (mut cpu, mut comp, mut fresh) = (0.0, 0u32, 0u32);
    for s in &run.steps {
        let name = format!("{}{}", "  ".repeat(usize::from(s.depth)), s.name);
        let cpu_s = s.cpu_s.map_or("-".to_owned(), |c| format!("{c:.1}"));
        let cf = match (s.compiled, s.fresh) {
            (Some(c), Some(f)) => format!("{c}/{f}"),
            (Some(c), None) => format!("{c}/?"),
            _ => "-".to_owned(),
        };
        let sc = s
            .sccache
            .as_ref()
            .map_or("-".to_owned(), |c| format!("{}/{}", c.hits, c.misses));
        let _ = writeln!(
            o,
            "          {name:width$}  {:>8.1} {cpu_s:>8} {cf:>11} {sc:>11}{}",
            s.wall_s,
            if s.exit == 0 {
                String::new()
            } else {
                format!("  exit {}", s.exit)
            },
        );
        if s.depth == 0 {
            cpu += s.cpu_s.unwrap_or(0.0);
            comp += s.compiled.unwrap_or(0);
            fresh += s.fresh.unwrap_or(0);
        }
    }
    let _ = writeln!(
        o,
        "          {:width$}  {:>8.1} {cpu:>8.1} {:>11}",
        "total",
        run.wall_s,
        format!("{comp}/{fresh}"),
    );
    let t = shares(&run.steps);
    let sum: f64 = t.iter().sum();
    let pct = |x: f64| if sum > 0.0 { 100.0 * x / sum } else { 0.0 };
    let _ = write!(
        o,
        "          share of the steps' wall time: compile {:.0}%, tests {:.0}%, compile and tests not told apart {:.0}%, other {:.0}%",
        pct(t[0]),
        pct(t[1]),
        pct(t[2]),
        pct(t[3]),
    );
    o
}

fn host() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Ends the recording: prints the table and appends the line. Neither can fail the run.
pub fn finish(ok: bool) {
    let taken = REC.lock().ok().and_then(|mut g| g.take());
    let Some(r) = taken else { return };
    let git = |a: &[&str]| {
        cmd::output("git", a)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    let run = Run {
        time: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        host: host(),
        commit: git(&["rev-parse", "HEAD"]),
        tree: git(&["rev-parse", "HEAD^{tree}"]),
        dirty: cmd::build_env()
            .iter()
            .any(|(k, v)| k == "SC_GIT_DIRTY" && v == "1"),
        mode: r.mode,
        crates: r.crates,
        threads: std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
        load_start: r.load_start,
        load_end: load_average(),
        wall_s: round3(r.start.elapsed().as_secs_f64()),
        ok,
        sccache: r.sccache,
        steps: r.steps,
    };
    eprintln!("{}", render_table(&run));
    let dir = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    if dir.is_empty() {
        eprintln!("ci times: no git directory, nothing recorded");
        return;
    }
    let path = Path::new(&dir).join(FILE_NAME);
    match append(&path, &run) {
        Ok(()) => eprintln!("ci times: recorded in {}", path.display()),
        Err(e) => eprintln!("ci times: cannot record in {}: {e:#}", path.display()),
    }
}

/// Appends one line with one `write` on a file opened for append, then keeps the newest
/// [`MAX_LINES`] lines (through a temporary file and a rename).
fn append(path: &Path, run: &Run) -> Result<()> {
    let mut line = serde_json::to_string(run)?;
    line.push('\n');
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    f.write(line.as_bytes())
        .and_then(|n| {
            if n == line.len() {
                Ok(())
            } else {
                Err(std::io::Error::other("short write"))
            }
        })
        .context("cannot append")?;
    drop(f);
    trim(path, MAX_LINES)
}

/// Keeps the last `max` lines of the file.
fn trim(path: &Path, max: usize) -> Result<()> {
    let text = fs::read_to_string(path)?;
    let n = text.lines().count();
    if n <= max {
        return Ok(());
    }
    let keep: Vec<&str> = text.lines().skip(n - max).collect();
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, keep.join("\n") + "\n")?;
    fs::rename(&tmp, path)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The reader: `cargo xtask ci-times`.

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => f64::midpoint(v[n / 2 - 1], v[n / 2]),
    }
}

/// `YYYY-MM-DD HH:MM` (UTC) of seconds since the epoch.
fn utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86400).unwrap_or(0);
    let rem = secs % 86400;
    // Civil date from days since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// The numbers of one step name over the runs.
#[derive(Default)]
struct Acc {
    wall: Vec<f64>,
    cpu: Vec<f64>,
    comp: Vec<f64>,
}

/// One row of the per-step table: name, runs, median and maximum wall, median and maximum CPU,
/// median compiled.
type Row<'a> = (&'a str, usize, f64, f64, f64, f64, Option<f64>);

/// The rows of the per-step table, the slowest first (ties by name).
fn step_rows(runs: &[Run]) -> Vec<Row<'_>> {
    let mut by: BTreeMap<&str, Acc> = BTreeMap::new();
    for r in runs {
        for s in &r.steps {
            let a = by.entry(s.name.as_str()).or_default();
            a.wall.push(s.wall_s);
            if let Some(c) = s.cpu_s {
                a.cpu.push(c);
            }
            if let Some(c) = s.compiled {
                a.comp.push(f64::from(c));
            }
        }
    }
    let max = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    let mut rows: Vec<Row> = by
        .into_iter()
        .map(|(n, mut a)| {
            let (mw, mc) = (max(&a.wall), max(&a.cpu));
            let comp = (!a.comp.is_empty()).then(|| median(&mut a.comp));
            let runs = a.wall.len();
            (
                n,
                runs,
                median(&mut a.wall),
                mw,
                median(&mut a.cpu),
                mc,
                comp,
            )
        })
        .collect();
    rows.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(b.0)));
    rows
}

/// The report over the last `last` runs of the lines in `text`.
pub fn report(text: &str, last: usize) -> String {
    use std::fmt::Write as _;
    let mut bad = 0;
    let mut runs: Vec<Run> = Vec::new();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Run>(l) {
            Ok(r) => runs.push(r),
            Err(_) => bad += 1,
        }
    }
    let skip = runs.len().saturating_sub(last);
    let runs = &runs[skip..];
    let mut o = String::new();
    let _ = writeln!(
        o,
        "runs: {}{}",
        runs.len(),
        if bad > 0 {
            format!(" ({bad} unreadable lines skipped)")
        } else {
            String::new()
        }
    );
    let _ = writeln!(o, "\nper run (oldest first)");
    let _ = writeln!(
        o,
        "{:16} {:12} {:8} {:8} {:>3} {:>8} {:>8} {:>8} {:>6} {:>10} {:>9}",
        "time (UTC)",
        "host",
        "commit",
        "mode",
        "ok",
        "wall s",
        "cpu s",
        "compiled",
        "crates",
        "load s/e",
        "threads"
    );
    for r in runs {
        let top = r.steps.iter().filter(|s| s.depth == 0);
        let cpu: f64 = top.clone().filter_map(|s| s.cpu_s).sum();
        let comp: u32 = top.filter_map(|s| s.compiled).sum();
        let load = |x: Option<f64>| x.map_or("-".to_owned(), |v| format!("{v:.0}"));
        let _ = writeln!(
            o,
            "{:16} {:12} {:8} {:8} {:>3} {:>8.1} {cpu:>8.1} {comp:>8} {:>6} {:>10} {:>9}",
            utc(r.time),
            r.host,
            r.commit.chars().take(8).collect::<String>(),
            r.mode,
            if r.ok { "yes" } else { "no" },
            r.wall_s,
            r.crates.len(),
            format!("{}/{}", load(r.load_start), load(r.load_end)),
            r.threads,
        );
    }
    let rows = step_rows(runs);
    let _ = writeln!(o, "\nper step (by median wall time)");
    let _ = writeln!(
        o,
        "{:>4} {:>9} {:>9} {:>9} {:>9} {:>9}  step",
        "runs", "wall med", "wall max", "cpu med", "cpu max", "compiled"
    );
    for (n, k, w, wm, c, cm, comp) in rows {
        let _ = writeln!(
            o,
            "{k:>4} {w:>9.1} {wm:>9.1} {c:>9.1} {cm:>9.1} {:>9}  {n}",
            comp.map_or("-".to_owned(), |v| format!("{v:.0}")),
        );
    }
    o
}

/// `cargo xtask ci-times`.
///
/// # Errors
/// The record file cannot be read.
pub fn read(file: Option<&Path>, last: usize) -> Result<()> {
    let path = if let Some(p) = file {
        p.to_path_buf()
    } else {
        let dir = cmd::output(
            "git",
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        Path::new(dir.trim()).join(FILE_NAME)
    };
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "cannot read {} (a `cargo xtask ci` run writes it)",
            path.display()
        )
    })?;
    print!("{}", report(&text, last));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lines of `cargo check --message-format=json-render-diagnostics` (trimmed to the fields
    // the scan reads; the rest is ignored by serde).
    const LIB_FRESH: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/crates/craft-core#0.0.0","manifest_path":"/w/crates/craft-core/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"craft_core","src_path":"/w/crates/craft-core/src/lib.rs","edition":"2024","doc":true,"doctest":true,"test":true},"profile":{"opt_level":"1","debuginfo":1,"debug_assertions":true,"overflow_checks":true,"test":false},"features":[],"filenames":["/w/target/debug/deps/libsc_core.rmeta"],"executable":null,"fresh":true}"#;
    const LIB_COMPILED: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/crates/craft-db#craft-db@0.0.0","manifest_path":"/w/crates/craft-db/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"craft_db","src_path":"/w/crates/craft-db/src/lib.rs","edition":"2024","doc":true,"doctest":true,"test":true},"profile":{"opt_level":"1"},"features":[],"filenames":[],"executable":null,"fresh":false}"#;
    const TEST_COMPILED: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/crates/craft-db#craft-db@0.0.0","manifest_path":"/w/crates/craft-db/Cargo.toml","target":{"kind":["test"],"crate_types":["bin"],"name":"it","src_path":"/w/crates/craft-db/tests/it/main.rs","edition":"2024","doc":false,"doctest":false,"test":true},"profile":{"opt_level":"1"},"features":[],"filenames":[],"executable":null,"fresh":false}"#;
    const REGISTRY_COMPILED: &str = r#"{"reason":"compiler-artifact","package_id":"registry+https://github.com/rust-lang/crates.io-index#serde@1.0.229","manifest_path":"/h/.cargo/registry/src/serde/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"serde","src_path":"/h/serde/src/lib.rs","edition":"2018","doc":true,"doctest":true,"test":true},"profile":{"opt_level":"2"},"features":["derive"],"filenames":[],"executable":null,"fresh":false}"#;
    const REGISTRY_FRESH: &str = r#"{"reason":"compiler-artifact","package_id":"registry+https://github.com/rust-lang/crates.io-index#anyhow@1.0.104","target":{"kind":["lib"],"name":"anyhow"},"fresh":true}"#;
    const NOT_ARTIFACT: &str = r#"{"reason":"build-finished","success":true}"#;

    #[test]
    fn the_json_scan_counts_packages_compiled_and_fresh() {
        let mut s = JsonScan::default();
        for l in [
            LIB_FRESH,
            LIB_COMPILED,
            TEST_COMPILED,
            REGISTRY_COMPILED,
            REGISTRY_FRESH,
            NOT_ARTIFACT,
            "not json at all",
        ] {
            s.line(l);
        }
        let seen = s.seen();
        // craft-db (two units) and serde compiled; craft-core and anyhow fresh.
        assert_eq!(seen.compiled, Some(2));
        assert_eq!(seen.fresh, Some(2));
        // Only the path package is listed, with the kind of each compiled target.
        assert_eq!(seen.crates, ["craft-db (lib)", "craft-db (test)"]);
    }

    #[test]
    fn package_names_come_from_both_id_forms() {
        assert_eq!(
            package_name("path+file:///w/crates/craft-core#0.0.0").as_deref(),
            Some("craft-core")
        );
        assert_eq!(
            package_name("path+file:///w/crates/dir#craft-db@0.0.0").as_deref(),
            Some("craft-db")
        );
        assert_eq!(package_name("no fragment"), None);
    }

    #[test]
    fn the_line_scan_reads_compiling_and_starting_lines() {
        let mut s = LineScan::new(Instant::now());
        // Split in the middle of a line and coloured, as it arrives from a terminal.
        s.feed(b"\x1b[1m\x1b[92m   Compiling\x1b[0m craft-core v0.0.0 (/w/cr");
        s.feed(b"ates/craft-core)\n   Compiling serde v1.0.229\r");
        s.feed(b"   Compiling craft-core v0.0.0 (/w/crates/craft-core)\n");
        s.feed(b"\x1b[1;32m     Starting\x1b[0m 42 tests across 7 binaries\n");
        s.feed(b"     Starting 5 tests across 1 binary\n");
        let seen = s.seen();
        assert_eq!(seen.compiled, Some(2));
        assert_eq!(seen.fresh, None);
        assert_eq!(seen.crates, ["craft-core"]);
        assert_eq!(seen.starting.map(|(_, n)| n), Some(42));
    }

    #[test]
    fn a_line_without_a_newline_is_capped() {
        let mut s = LineScan::new(Instant::now());
        s.feed(&vec![b'x'; LINE_CAP * 3]);
        assert_eq!(s.buf.len(), LINE_CAP);
    }

    #[test]
    fn the_tap_is_chosen_by_the_command() {
        assert_eq!(tap_of("cargo", &["clippy", "-p", "a"], false), Tap::Json);
        assert_eq!(tap_of("cargo", &["doc"], false), Tap::Json);
        // The caller wants the stdout of the command itself.
        assert_eq!(tap_of("cargo", &["build"], true), Tap::None);
        assert_eq!(tap_of("cargo", &["nextest", "run"], false), Tap::Nextest);
        assert_eq!(tap_of("cargo", &["nextest", "list"], true), Tap::Nextest);
        assert_eq!(tap_of("cargo", &["run", "--quiet"], false), Tap::None);
        assert_eq!(tap_of("cargo", &["deny", "check"], false), Tap::None);
        assert_eq!(tap_of("taplo", &["fmt"], false), Tap::None);
        assert_eq!(kind_of("cargo", &["nextest", "run"]), Kind::Test);
        assert_eq!(kind_of("cargo", &["nextest", "list"]), Kind::Compile);
        assert_eq!(kind_of("nix", &["develop"]), Kind::Other);
    }

    #[test]
    fn names_are_shortened() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            short_name("cargo", &a(&["clippy", "-p", "a", "-p", "b", "--locked"])),
            "cargo clippy -p(2) --locked"
        );
        assert_eq!(
            short_name(
                "cargo",
                &a(&["nextest", "run", "-E", "not binary(x)", "--locked"])
            ),
            "cargo nextest run -E ... --locked"
        );
        let long = "x".repeat(300);
        let n = short_name("cargo", &a(&[&long]));
        assert_eq!(n.chars().count(), NAME_CAP);
        assert!(n.ends_with("..."));
    }

    #[test]
    fn the_cpu_time_is_the_waited_for_children() {
        // The name holds a space and a bracket, as a real one can.
        let stat = "123 (my (prog) x) S 1 2 3 4 5 6 7 8 9 10 11 12 150 50 0 0 0";
        assert_eq!(cpu_from_stat(stat), Some(2.0));
        assert_eq!(cpu_from_stat("garbage"), None);
    }

    #[test]
    fn the_sccache_counters_sum_the_languages() {
        let json = r#"{"stats":{"compile_requests":10,"requests_not_cacheable":3,"cache_hits":{"counts":{"Rust":4,"C/C++":1}},"cache_misses":{"counts":{"Rust":2}}}}"#;
        assert_eq!(
            parse_sccache(json),
            Some(Sccache {
                requests: 10,
                hits: 5,
                misses: 2,
                not_cacheable: 3
            })
        );
        assert_eq!(parse_sccache("{}"), None);
        let a = parse_sccache(json);
        let mut b = a.clone().unwrap();
        b.hits += 7;
        b.requests += 7;
        let d = delta_sccache(a, Some(b)).unwrap();
        assert_eq!((d.requests, d.hits, d.misses), (7, 7, 0));
    }

    fn sample_run(time: u64, wall: f64) -> Run {
        Run {
            time,
            host: "box".into(),
            commit: "abcdef0123456789".into(),
            mode: "affected".into(),
            crates: vec!["a".into()],
            threads: 8,
            load_start: Some(1.5),
            load_end: Some(2.5),
            wall_s: wall,
            ok: true,
            steps: vec![
                Step {
                    name: "cargo clippy -p(1)".into(),
                    kind: Kind::Compile,
                    wall_s: wall / 2.0,
                    cpu_s: Some(wall),
                    compiled: Some(4),
                    fresh: Some(9),
                    ..Step::default()
                },
                Step {
                    name: "cargo nextest run -p(1)".into(),
                    kind: Kind::Test,
                    wall_s: wall / 2.0,
                    build_s: Some(wall / 4.0),
                    run_s: Some(wall / 4.0),
                    ..Step::default()
                },
            ],
            ..Run::default()
        }
    }

    #[test]
    fn the_table_shows_the_steps_the_totals_and_the_shares() {
        let t = render_table(&sample_run(0, 40.0));
        assert!(t.contains("cargo clippy -p(1)"), "{t}");
        assert!(t.contains("4/9"), "{t}");
        assert!(t.contains("total"), "{t}");
        // 20 s clippy + 10 s test build = 30 s of 40 s compile, 10 s tests.
        assert!(t.contains("compile 75%, tests 25%"), "{t}");
    }

    #[test]
    fn nested_steps_do_not_count_twice() {
        let mut r = sample_run(0, 40.0);
        let mut inner = r.steps[0].clone();
        inner.depth = 1;
        r.steps.insert(1, inner);
        let t = shares(&r.steps);
        assert!((t[0] - 30.0).abs() < 1e-9, "{t:?}");
    }

    #[test]
    fn a_record_line_round_trips_with_a_fixed_field_order() {
        let r = sample_run(1_700_000_000, 40.0);
        let a = serde_json::to_string(&r).unwrap();
        assert_eq!(a, serde_json::to_string(&r).unwrap());
        assert!(
            a.starts_with(r#"{"time":1700000000,"host":"box","commit":"#),
            "{a}"
        );
        let back: Run = serde_json::from_str(&a).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn the_file_keeps_the_newest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(FILE_NAME);
        for i in 0..7 {
            append(&p, &sample_run(i, 1.0)).unwrap();
        }
        trim(&p, 3).unwrap();
        let times: Vec<u64> = fs::read_to_string(&p)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<Run>(l).unwrap().time)
            .collect();
        assert_eq!(times, [4, 5, 6]);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "temp file left"
        );
    }

    #[test]
    fn the_report_takes_the_last_runs_and_aggregates_by_step() {
        let mut text = String::new();
        for (i, w) in [10.0, 20.0, 30.0, 50.0].into_iter().enumerate() {
            text += &serde_json::to_string(&sample_run(86_400 * (i as u64 + 1), w)).unwrap();
            text.push('\n');
        }
        text.push_str("{broken\n");
        let out = report(&text, 3);
        assert!(
            out.starts_with("runs: 3 (1 unreadable lines skipped)"),
            "{out}"
        );
        // The oldest run is left out: clippy wall is 10, 15, 25 s over the last three.
        let line = out
            .lines()
            .find(|l| l.ends_with("cargo clippy -p(1)"))
            .unwrap();
        assert!(line.contains("   3 "), "{line}");
        assert!(line.contains("15.0"), "{line}");
        assert!(line.contains("25.0"), "{line}");
        assert!(out.contains("1970-01-03 00:00"), "{out}");
        assert!(!out.contains("1970-01-02 00:00"), "{out}");
        assert_eq!(out, report(&text, 3));
    }

    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(1_709_210_096), "2024-02-29 12:34");
    }

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn drive_reads_cargo_json_and_passes_other_stdout_on() {
        let script = format!(
            "printf '%s\\n' '{LIB_COMPILED}' '{LIB_FRESH}' '{NOT_ARTIFACT}'; echo 'program output' >&2; exit 2"
        );
        let (status, out, seen) =
            drive(&mut sh(&script), Tap::Json, false, Instant::now()).unwrap();
        assert_eq!(exit_code(status), 2);
        assert_eq!(out.len(), 0);
        assert_eq!((seen.compiled, seen.fresh), (Some(1), Some(1)));
        assert_eq!(seen.crates, ["craft-db (lib)"]);
    }

    #[test]
    fn drive_copies_nextest_stderr_and_keeps_the_stdout_for_the_caller() {
        let script = "echo '   Compiling a v0.1.0 (/w/a)' >&2; echo '     Starting 3 tests across 1 binary' >&2; printf '{\"list\":1}'";
        let (status, out, seen) =
            drive(&mut sh(script), Tap::Nextest, true, Instant::now()).unwrap();
        assert!(status.success());
        assert_eq!(out, br#"{"list":1}"#);
        assert_eq!(seen.compiled, Some(1));
        assert_eq!(seen.crates, ["a"]);
        assert_eq!(seen.starting.map(|(_, n)| n), Some(3));
    }

    #[test]
    fn a_recorded_step_nests_the_steps_inside_it() {
        begin();
        let r = step("outer", Kind::Other, || {
            exec("sh", &["-c", "exit 0"], false, |a| {
                let mut c = Command::new("sh");
                c.args(a);
                c
            })
            .map(|_| ())
            .map_err(anyhow::Error::from)
        });
        assert!(r.is_ok());
        let steps = with(|r| r.steps.clone()).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!((steps[0].name.as_str(), steps[0].depth), ("outer", 0));
        assert_eq!(steps[1].depth, 1);
        assert!(steps[1].cpu_s.is_some());
        let failed = step("bad", Kind::Other, || -> Result<()> { anyhow::bail!("x") });
        assert!(failed.is_err());
        assert_eq!(with(|r| r.steps.last().map(|s| s.exit)).unwrap(), Some(1));
    }

    #[test]
    fn an_unrecorded_exec_is_a_plain_run() {
        // The global recorder is off in unit tests that do not call `begin`.
        let r = exec("sh", &["-c", "printf out; exit 3"], true, |a| {
            let mut c = Command::new("sh");
            c.args(a);
            c
        })
        .unwrap();
        assert_eq!(r.stdout, b"out");
        assert_eq!(exit_code(r.status), 3);
    }
}
