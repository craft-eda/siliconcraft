//! Phase recording: the time of every step phase, from the `phase` spans.
//!
//! Phases are marked in one way only: `Live::phase` opens a `phase` span inside the `step`
//! span of the runner. [`PhaseLayer`] is one more layer of the `tracing` registry (see
//! `trace.rs`). It keeps, for every (step, phase path), the number of calls, the wall time,
//! the process CPU time, the time with at most one thread busy and the most resident memory that
//! the sampler saw, and a run writes them to `phases.json` ([`write_run`]). The file is a measurement: it carries times, is in no hash
//! and no deterministic comparison.
//!
//! Bound: one entry per distinct (step path, phase path) of the run. The phase names come from
//! the meta of the commands and their nesting is fixed in code, so the number is the number of
//! steps times the phases of their commands, whatever the design size or the number of calls.
//! A call only changes counters of its entry. The sampler thread keeps no history.
//!
//! The time of a key counts its outermost open instance once: while any instance of the key is
//! open (also several, on different threads, or nested), the key has one start, and the wall and
//! CPU time between the first enter and the last exit are added when the last instance closes.
//! CPU is the process-wide user plus system time (`getrusage` of the process and of its waited-for
//! children), so it also covers work that the phase gave to other threads and to child processes
//! (the benchmark harness measures a step the same way). A child is counted when it is waited
//! for: a child reaped after the phase closes counts in the phase open at that time.
//!
//! Open phases on the thread that runs the step, or give a worker span its parent: rayon does not
//! carry spans, so a phase opened in a worker task without a parent is recorded as
//! `<step>/<name>`, under the step that was opened last.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use craft_api::diag::Diagnostic;
use serde::Serialize;
use tracing::span::Attributes;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use crate::codes::PHASES_NOT_WRITTEN;
use crate::sink::io_error;

/// The name of the file in the run directory.
pub const FILE: &str = "phases.json";

/// The version of the file.
pub const SCHEMA_VERSION: u32 = 1;

/// The least time between two looks of the sampler at the running tasks.
const SAMPLE_EVERY: Duration = Duration::from_millis(10);

/// The sampler sleeps at least this many times the time its last look took, so it uses at most
/// one in `SAMPLE_COST_RATIO + 1` of one core (5 percent), however many tasks the process has.
const SAMPLE_COST_RATIO: u32 = 19;

/// How often the sampler writes the table so far to `phases.json` (when the run has a
/// directory), so a run that is killed leaves its totals up to the last write.
const SNAPSHOT_EVERY: Duration = Duration::from_secs(30);

/// The number of tasks of this process that are running right now, or `None` if it cannot be
/// told. The sampler calls it; a test can give another one.
pub type Source = Box<dyn Fn() -> Option<usize> + Send + Sync>;

/// The tasks of this process in state `R` (`/proc/self/task/*/stat`), the calling task not
/// counted. `None` without `/proc`, so on other systems than Linux.
#[must_use]
pub fn proc_running_tasks() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        let me = std::fs::read_link("/proc/thread-self").ok()?;
        let me = me.file_name()?.to_owned();
        let mut running = 0;
        for task in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
            if task.file_name() == me {
                continue;
            }
            // A task can end between the listing and the read: it is not running then.
            let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
                continue;
            };
            // The name is in parentheses and may hold spaces: the state follows the last `)`.
            let state = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start());
            if state.is_some_and(|s| s.starts_with('R')) {
                running += 1;
            }
        }
        Some(running)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The resident memory of this process in bytes (`/proc/self/status`); `None` without `/proc`.
fn resident() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/self/status").ok()?;
        let kib = text.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
        let kib: u64 = kib.trim().strip_suffix(" kB")?.trim_end().parse().ok()?;
        Some(kib << 10)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The user plus system CPU time of this process and of the children it has waited for, in
/// seconds (0 for a part that cannot be read).
fn cpu_now() -> f64 {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeValLike;
    let part = |who| {
        let Ok(u) = getrusage(who) else {
            return 0.0;
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "microseconds of a run: far below 2^53"
        )]
        {
            (u.user_time().num_microseconds() + u.system_time().num_microseconds()) as f64 / 1e6
        }
    };
    part(UsageWho::RUSAGE_SELF) + part(UsageWho::RUSAGE_CHILDREN)
}

#[allow(
    clippy::disallowed_methods,
    reason = "phases.json is a measurement: it carries times and is in no deterministic output"
)]
fn now() -> Instant {
    Instant::now()
}

/// `-0.0` written as `0.0`.
fn nz(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// One entry of the table.
struct Entry {
    step: String,
    path: String,
    calls: u64,
    wall_s: f64,
    cpu_s: f64,
    one_thread_s: Option<f64>,
    /// The most resident memory that the sampler saw while it was open.
    peak_rss: Option<u64>,
    /// Open instances; the times are added when this goes back to 0.
    open: u32,
    t0: Instant,
    cpu0: f64,
}

#[derive(Default)]
struct State {
    /// Index of `entries` by (step, path). Never iterated: the output follows `entries`.
    index: HashMap<(String, String), usize>,
    /// In first-open order.
    entries: Vec<Entry>,
    /// The step span opened last.
    step: String,
    /// Whether a sampler runs, so every entry has a one-thread time.
    sampling: bool,
    /// Counts the starts: a span made before a later start belongs to a table that is gone.
    generation: u64,
}

impl State {
    fn slot(&mut self, step: String, path: String) -> usize {
        let key = (step, path);
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let i = self.entries.len();
        self.entries.push(Entry {
            step: key.0.clone(),
            path: key.1.clone(),
            calls: 0,
            wall_s: 0.0,
            cpu_s: 0.0,
            one_thread_s: self.sampling.then_some(0.0),
            peak_rss: None,
            open: 0,
            t0: now(),
            cpu0: 0.0,
        });
        self.index.insert(key, i);
        i
    }
}

/// What the layer collects. One per run; [`global`] is the one of the process.
pub struct Recorder {
    state: Mutex<State>,
    source: Option<Source>,
    enabled: AtomicBool,
    stop: AtomicBool,
    sampler: Mutex<Option<JoinHandle<()>>>,
    threads: AtomicUsize,
    /// Where the sampler writes the table so far, if the run has a directory.
    snapshot_dir: Mutex<Option<std::path::PathBuf>>,
    /// The time between two writes of the table so far, in milliseconds.
    snapshot_ms: std::sync::atomic::AtomicU64,
}

/// One row of [`Report`] and of `phases.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PhaseRow {
    /// The path of the step.
    pub step: String,
    /// The phase names from the outermost to this one, joined with `/`.
    pub path: String,
    /// How many spans of this key were opened.
    pub calls: u64,
    /// Seconds from the first enter to the last exit of the outermost open instances.
    pub wall_s: f64,
    /// Process CPU seconds (user and system) in the same time.
    pub cpu_s: f64,
    /// Seconds in which at most one thread of the process was running; absent without a
    /// sampler (no `/proc`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_thread_s: Option<f64>,
    /// The most resident memory of the process, in bytes, that the sampler saw while a span of this
    /// key was open; absent when it saw none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_rss_bytes: Option<u64>,
}

/// The table of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The rows in first-open order.
    pub phases: Vec<PhaseRow>,
    /// The thread count of the run's pool (0 if none was noted).
    pub threads: usize,
}

#[derive(Serialize)]
struct File<'a> {
    schema_version: u32,
    /// Set in the table written while the run goes on, never in the final file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
    threads: usize,
    phases: &'a [PhaseRow],
}

impl Report {
    /// Writes `phases.json` into `dir` with `threads` as the thread count.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be written.
    pub fn write(&self, dir: &Path, threads: usize) -> Result<(), Diagnostic> {
        self.write_to(&dir.join(FILE), threads, false)
    }

    /// Writes the file at `path`.
    fn write_to(&self, path: &Path, threads: usize, partial: bool) -> Result<(), Diagnostic> {
        let rows: Vec<PhaseRow> = self
            .phases
            .iter()
            .map(|p| PhaseRow {
                wall_s: nz(p.wall_s),
                cpu_s: nz(p.cpu_s),
                one_thread_s: p.one_thread_s.map(nz),
                ..p.clone()
            })
            .collect();
        let file = File {
            schema_version: SCHEMA_VERSION,
            partial,
            threads,
            phases: &rows,
        };
        let mut text = serde_json::to_string(&file).unwrap_or_default();
        text.push('\n');
        std::fs::write(path, text).map_err(|e| io_error("write", path, &e))
    }
}

impl Recorder {
    /// A recorder with the sampler `source` (`None`: no sampler, no one-thread time).
    #[must_use]
    pub fn new(source: Option<Source>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            source,
            enabled: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            sampler: Mutex::new(None),
            threads: AtomicUsize::new(0),
            snapshot_dir: Mutex::new(None),
            snapshot_ms: std::sync::atomic::AtomicU64::new(
                u64::try_from(SNAPSHOT_EVERY.as_millis()).unwrap_or(u64::MAX),
            ),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Clears the table and starts the sampler thread (if the source works). The thread holds
    /// no strong reference, ends with [`Recorder::finish`] or when the recorder is dropped, and
    /// never keeps the process alive.
    pub fn start(self: &Arc<Self>) {
        self.halt();
        let sampling = self.source.as_ref().is_some_and(|s| s().is_some());
        let mut st = self.lock();
        let generation = st.generation + 1;
        *st = State {
            sampling,
            generation,
            ..State::default()
        };
        drop(st);
        if !sampling {
            return;
        }
        self.stop.store(false, Ordering::Release);
        let weak = Arc::downgrade(self);
        let handle = std::thread::Builder::new()
            .name("phase-sampler".to_owned())
            .spawn(move || sample_loop(&weak))
            .ok();
        *self.sampler.lock().unwrap_or_else(PoisonError::into_inner) = handle;
    }

    /// Stops the sampler thread and waits for it.
    fn halt(&self) {
        self.stop.store(true, Ordering::Release);
        let handle = self
            .sampler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    /// Stops the sampler and returns the table.
    pub fn finish(&self) -> Report {
        self.halt();
        self.report()
    }

    /// The table so far. An entry that is open counts the time since it opened, so a table
    /// taken while a phase runs says where the time went up to now.
    fn report(&self) -> Report {
        let st = self.lock();
        let cpu = cpu_now();
        Report {
            phases: st
                .entries
                .iter()
                .map(|e| {
                    let (dw, dc) = if e.open > 0 {
                        (e.t0.elapsed().as_secs_f64(), (cpu - e.cpu0).max(0.0))
                    } else {
                        (0.0, 0.0)
                    };
                    PhaseRow {
                        step: e.step.clone(),
                        path: e.path.clone(),
                        calls: e.calls,
                        wall_s: e.wall_s + dw,
                        cpu_s: e.cpu_s + dc,
                        one_thread_s: e.one_thread_s,
                        peak_rss_bytes: e.peak_rss,
                    }
                })
                .collect(),
            threads: self.threads.load(Ordering::Relaxed),
        }
    }

    /// Writes the table so far into `dir` (through a temporary file, so a reader or a kill
    /// never sees half a file). The file has a fixed size per entry, so it is bounded.
    fn snapshot(&self, dir: &Path) {
        let report = self.report();
        let tmp = dir.join(format!("{FILE}.tmp"));
        if report.write_to(&tmp, report.threads, true).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(FILE));
        }
    }

    /// Sets the time between two writes of the table so far (for tests; the default is 30 s).
    #[doc(hidden)]
    pub fn set_snapshot_every(&self, every: Duration) {
        self.snapshot_ms.store(
            u64::try_from(every.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Sets the folder of the periodic write of the table (none: no periodic write).
    pub fn set_snapshot_dir(&self, dir: Option<&Path>) {
        *self
            .snapshot_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = dir.map(Path::to_path_buf);
    }
}

/// The sampler: if a phase is open, adds the time since its last look to every open entry when
/// at most one task of the process was running, and notes the resident memory in them. It looks every [`SAMPLE_EVERY`] at the soonest
/// and sleeps [`SAMPLE_COST_RATIO`] times as long as a look took when that is longer, so a
/// process with many threads does not cost it a core. Every [`SNAPSHOT_EVERY`] it writes the
/// table so far.
fn sample_loop(weak: &Weak<Recorder>) {
    let mut last = now();
    let mut snapped = last;
    let mut pause = SAMPLE_EVERY;
    loop {
        std::thread::sleep(pause);
        let Some(rec) = weak.upgrade() else { return };
        if rec.stop.load(Ordering::Acquire) {
            return;
        }
        let t = now();
        let dt = t.duration_since(last).as_secs_f64();
        last = t;
        if t.duration_since(snapped)
            >= Duration::from_millis(rec.snapshot_ms.load(Ordering::Relaxed))
        {
            snapped = t;
            let dir = rec
                .snapshot_dir
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(dir) = dir {
                rec.snapshot(&dir);
            }
        }
        pause = SAMPLE_EVERY;
        if !rec.lock().entries.iter().any(|e| e.open > 0) {
            continue;
        }
        let Some(n) = rec.source.as_ref().and_then(|s| s()) else {
            continue;
        };
        let rss = resident();
        for e in rec.lock().entries.iter_mut().filter(|e| e.open > 0) {
            e.peak_rss = e.peak_rss.max(rss);
        }
        if n <= 1 {
            for e in rec.lock().entries.iter_mut().filter(|e| e.open > 0) {
                // Not more than the entry has been open, so the sum stays within its wall time.
                let open_for = t.saturating_duration_since(e.t0).as_secs_f64();
                if let Some(x) = e.one_thread_s.as_mut() {
                    *x += dt.min(open_for);
                }
            }
        }
        pause = pause.max(now().duration_since(t) * SAMPLE_COST_RATIO);
    }
}

static GLOBAL: OnceLock<Arc<Recorder>> = OnceLock::new();

/// The recorder of this process, with the `/proc` sampler.
pub fn global() -> &'static Arc<Recorder> {
    GLOBAL.get_or_init(|| Recorder::new(Some(Box::new(proc_running_tasks))))
}

/// Turns the recording of this process on (the default) or off (`--no-phases`). Off, the layer
/// is not installed by `trace` and [`write_run`] writes no file.
pub fn set_enabled(on: bool) {
    global().enabled.store(on, Ordering::Relaxed);
}

/// Whether the recording of this process is on.
#[must_use]
pub fn enabled() -> bool {
    global().enabled()
}

/// Notes the thread count of the run's pool, for `phases.json`.
pub fn note_threads(n: usize) {
    global().threads.store(n, Ordering::Relaxed);
}

/// Starts the recording of a run (clears the table, starts the sampler), if it is on. With a
/// run directory `dir` the sampler writes `phases.json` every 30 seconds, so a run that is
/// killed leaves its totals up to the last write; [`write_run`] writes the final file.
pub fn begin_run(dir: Option<&Path>) {
    if enabled() {
        global().start();
        global().set_snapshot_dir(dir);
    }
}

/// Ends the recording of a run and writes `phases.json` into `dir`. Nothing is written when
/// the recording is off or there is no run directory.
///
/// # Errors
/// `APP0422`, a warning, if the file cannot be written: the caller prints it and the run ends as
/// it would have, because the file is a measurement and not a result.
pub fn write_run(dir: Option<&Path>) -> Result<(), Diagnostic> {
    let rec = global();
    if !rec.enabled() {
        return Ok(());
    }
    let report = rec.finish();
    match dir {
        Some(dir) => report.write(dir, report.threads).map_err(|e| {
            Diagnostic::new(
                PHASES_NOT_WRITTEN,
                format!("`phases.json` was not written: {}", e.message),
            )
        }),
        None => Ok(()),
    }
}

/// The span names this layer wants; `trace` filters the layer with it, so the other spans and
/// the events stay disabled.
#[must_use]
pub fn wants(meta: &tracing::Metadata<'_>) -> bool {
    meta.is_span() && kind(meta).is_some()
}

/// The spans of this crate: a `step` span has the field `path`, a `phase` span the field
/// `name` (`Some(true)` for a step). A span of another crate that is also called `step` has
/// neither.
fn kind(meta: &tracing::Metadata<'_>) -> Option<bool> {
    let field = |n: &str| meta.fields().field(n).is_some();
    match meta.name() {
        "step" if field("path") => Some(true),
        "phase" if field("name") => Some(false),
        _ => None,
    }
}

/// The layer: records `phase` spans under their `step` span in a [`Recorder`].
pub struct PhaseLayer {
    rec: Arc<Recorder>,
}

impl PhaseLayer {
    /// A layer that records into `rec`.
    #[must_use]
    pub fn new(rec: Arc<Recorder>) -> Self {
        Self { rec }
    }

    /// The layer of the process: records into [`global`].
    #[must_use]
    pub fn global() -> Self {
        Self::new(Arc::clone(global()))
    }
}

/// The name field of a span (`path` of a step, `name` of a phase); the other fields of the
/// span (`run`, `command`, `unit`, `total`) are not read.
#[derive(Default)]
struct Pick(String);

impl tracing::field::Visit for Pick {
    fn record_str(&mut self, f: &tracing::field::Field, value: &str) {
        if matches!(f.name(), "path" | "name") {
            value.clone_into(&mut self.0);
        }
    }
    fn record_debug(&mut self, f: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if matches!(f.name(), "path" | "name") {
            self.0 = format!("{value:?}");
        }
    }
}

/// Kept on a step span.
struct StepName(String);
/// Kept on a phase span.
struct PhaseName(String);
/// The entry of a phase span and the generation of the table it is in.
struct Slot(usize, u64);

impl<S: tracing::Subscriber + for<'a> LookupSpan<'a>> Layer<S> for PhaseLayer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &tracing::span::Id, ctx: Context<'_, S>) {
        if !self.rec.enabled() {
            return;
        }
        let Some(is_step) = kind(attrs.metadata()) else {
            return;
        };
        let Some(span) = ctx.span(id) else { return };
        let mut pick = Pick::default();
        attrs.record(&mut pick);
        if is_step {
            self.rec.lock().step.clone_from(&pick.0);
            span.extensions_mut().insert(StepName(pick.0));
            return;
        }
        let mut names = vec![pick.0.clone()];
        let mut step = None;
        for parent in span.scope().skip(1) {
            let ext = parent.extensions();
            if let Some(s) = ext.get::<StepName>() {
                step = Some(s.0.clone());
                break;
            }
            if let Some(p) = ext.get::<PhaseName>() {
                names.push(p.0.clone());
            }
        }
        names.reverse();
        let path = craft_core::hier_name::join(names.iter().map(String::as_str));
        let mut st = self.rec.lock();
        let step = step.unwrap_or_else(|| st.step.clone());
        let i = st.slot(step, path);
        st.entries[i].calls += 1;
        let generation = st.generation;
        drop(st);
        let mut ext = span.extensions_mut();
        ext.insert(PhaseName(pick.0));
        ext.insert(Slot(i, generation));
    }

    fn on_enter(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let Some((i, generation)) = span.extensions().get::<Slot>().map(|s| (s.0, s.1)) else {
            return;
        };
        let mut st = self.rec.lock();
        // A span from before a restart is not in this table.
        if st.generation != generation {
            return;
        }
        let Some(e) = st.entries.get_mut(i) else {
            return;
        };
        e.open += 1;
        if e.open == 1 {
            e.t0 = now();
            e.cpu0 = cpu_now();
        }
    }

    fn on_exit(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let Some((i, generation)) = span.extensions().get::<Slot>().map(|s| (s.0, s.1)) else {
            return;
        };
        let mut st = self.rec.lock();
        if st.generation != generation {
            return;
        }
        let Some(e) = st.entries.get_mut(i) else {
            return;
        };
        e.open = e.open.saturating_sub(1);
        if e.open == 0 {
            e.wall_s += e.t0.elapsed().as_secs_f64();
            e.cpu_s += (cpu_now() - e.cpu0).max(0.0);
        }
    }
}
