//! `stream.jsonl`: the stream of a run, for `siliconcraft watch`.
//!
//! One [`StreamLine`] per line: the time since the file was created (`t_ms`) and a
//! [`StreamEvent`], in arrival order. The file is not a result. It carries wall-clock times and
//! work samples, so it is in no hash and no deterministic comparison. A reader that finds it
//! missing or cut off shows the record alone.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use sc_api::diag::Diagnostic;
use sc_api::event::Event;
use sc_kernel::job::Progress;
use serde::{Deserialize, Serialize};

use super::{StreamEvent, StreamListener};
use crate::sink::{Sink, io_error};

/// The least time between two `work` lines of one step, in milliseconds (10 per second).
const WORK_INTERVAL_MS: u64 = 100;

/// The longest time a line waits in the buffer, in milliseconds.
const FLUSH_INTERVAL_MS: u64 = 100;

/// One line of `stream.jsonl`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct StreamLine {
    /// Milliseconds since the file was created.
    pub t_ms: u64,
    /// The event.
    #[serde(flatten)]
    pub event: StreamEvent,
}

/// A line as written: the event borrowed.
#[derive(Serialize)]
struct Out<'a> {
    t_ms: u64,
    #[serde(flatten)]
    event: &'a StreamEvent,
}

/// Milliseconds on a monotonic clock, for [`StreamWriter::create_now`].
#[must_use]
#[allow(
    clippy::disallowed_methods,
    reason = "the TUI is not a result: stream.jsonl carries times and is in no deterministic output"
)]
fn monotonic_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

struct State {
    file: BufWriter<File>,
    /// When the buffer was flushed last, in milliseconds since the file was created.
    last_flush: u64,
    last_work: BTreeMap<String, u64>,
    failed: Option<Diagnostic>,
}

/// Writes `stream.jsonl`. Share it as an `Arc`: it is a [`StreamListener`], and
/// [`StreamWriter::sink`] gives the adapter that reports a write error at the end of the run.
pub struct StreamWriter {
    state: Mutex<State>,
    clock: fn() -> u64,
    t0: u64,
    path: String,
}

impl std::fmt::Debug for StreamWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamWriter").finish_non_exhaustive()
    }
}

impl StreamWriter {
    /// Creates (or truncates) the file. `clock` gives milliseconds; the lines carry the time
    /// since this call.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be created.
    pub fn create(path: &Path, clock: fn() -> u64) -> Result<StreamWriter, Diagnostic> {
        let file = File::create(path).map_err(|e| io_error("create", path, &e))?;
        Ok(StreamWriter {
            state: Mutex::new(State {
                file: BufWriter::new(file),
                last_flush: 0,
                last_work: BTreeMap::new(),
                failed: None,
            }),
            t0: clock(),
            clock,
            path: path.display().to_string(),
        })
    }

    /// Creates (or truncates) the file with the monotonic clock of this process.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be created.
    pub fn create_now(path: &Path) -> Result<StreamWriter, Diagnostic> {
        StreamWriter::create(path, monotonic_ms)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        (self.clock)().saturating_sub(self.t0)
    }

    /// Writes one line into the buffer, and flushes it if the line ends a step or the buffer
    /// is 100 ms old, so `siliconcraft watch` is never far behind. A write error is kept for
    /// [`Sink::finish`]; a listener cannot return it.
    fn write(&self, st: &mut State, t_ms: u64, event: &StreamEvent) {
        let Ok(mut text) = serde_json::to_string(&Out { t_ms, event }) else {
            return;
        };
        text.push('\n');
        let result = st.file.write_all(text.as_bytes());
        let due = matches!(event, StreamEvent::StepEnd { .. })
            || self.now().saturating_sub(st.last_flush) >= FLUSH_INTERVAL_MS;
        let result = if result.is_ok() && due {
            self.flush_now(st)
        } else {
            result
        };
        self.record(st, result);
    }

    fn flush_now(&self, st: &mut State) -> std::io::Result<()> {
        st.last_flush = self.now();
        st.file.flush()
    }

    fn record(&self, st: &mut State, result: std::io::Result<()>) {
        if let Err(e) = result
            && st.failed.is_none()
        {
            st.failed = Some(io_error("write", Path::new(&self.path), &e));
        }
    }

    /// Flushes the buffer now. A write error is kept for [`Sink::finish`].
    pub fn flush(&self) {
        let mut st = self.state();
        let r = self.flush_now(&mut st);
        self.record(&mut st, r);
    }

    /// Flushes the buffer if its oldest line is 100 ms old. The loop that samples the work
    /// calls it through [`StreamWriter::sample`], so a line is never held for long.
    pub fn flush_due(&self) {
        let mut st = self.state();
        if self.now().saturating_sub(st.last_flush) >= FLUSH_INTERVAL_MS {
            let r = self.flush_now(&mut st);
            self.record(&mut st, r);
        }
    }

    /// Writes a work sample of `step`, at most 10 per second for each step. Called from the
    /// loop that samples `CancelHandle::job_progress`.
    pub fn sample(&self, step: &str, p: Progress) {
        self.flush_due();
        let t_ms = self.now();
        let mut st = self.state();
        if let Some(&last) = st.last_work.get(step)
            && t_ms.saturating_sub(last) < WORK_INTERVAL_MS
        {
            return;
        }
        st.last_work.insert(step.to_owned(), t_ms);
        let event = StreamEvent::Work {
            step: step.to_owned(),
            done: p.done,
            total: p.total,
        };
        self.write(&mut st, t_ms, &event);
    }

    /// The adapter for the sinks of the run: it writes nothing (the stream comes as a
    /// listener), and its `finish` flushes the file and returns the first write error.
    #[must_use]
    pub fn sink(self: &Arc<Self>) -> Box<dyn Sink> {
        Box::new(StreamSink(Arc::clone(self)))
    }
}

impl StreamListener for StreamWriter {
    fn event(&self, e: &StreamEvent) {
        let t_ms = self.now();
        let mut st = self.state();
        self.write(&mut st, t_ms, e);
    }
}

struct StreamSink(Arc<StreamWriter>);

impl Sink for StreamSink {
    fn events(&mut self, _: &[Event]) -> Result<(), Diagnostic> {
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        let mut st = self.0.state();
        let r = self.0.flush_now(&mut st);
        self.0.record(&mut st, r);
        match st.failed.take() {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }
}
