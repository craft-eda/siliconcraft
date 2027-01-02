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

use craft_api::diag::Diagnostic;
use craft_api::event::Event;
use craft_kernel::job::Progress;
use serde::{Deserialize, Serialize};

use super::{StreamEvent, StreamListener};
use crate::codes::STREAM_CAPPED;
use crate::sink::{Sink, io_error};

/// The least time between two `work` lines of one step, in milliseconds (10 per second).
const WORK_INTERVAL_MS: u64 = 100;

/// The longest time a line waits in the buffer, in milliseconds.
const FLUSH_INTERVAL_MS: u64 = 100;

/// The most bytes the file takes before it stops taking the open and close of phases and units,
/// counts, details and work samples (256 MiB). A step with a phase opened for every item of a
/// long loop would else grow it with the run time. Past it the file keeps the step begin and end
/// lines, the rows and stops of the loops, and the metrics, and one line `stream.capped` (the
/// value is the cap in bytes); a metric `stream.dropped` at the end of the run counts what was
/// left out. [`StreamWriter::capped`] gives the warning for the caller.
pub const MAX_BYTES: u64 = 256 << 20;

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
    /// Bytes written into the buffer so far.
    written: u64,
    /// The cap in bytes ([`MAX_BYTES`]).
    max_bytes: u64,
    /// The cap was reached: only the lines that [`keeps_past_cap`] names are written.
    capped: bool,
    /// The events left out after the cap.
    dropped: u64,
    /// A line is in the buffer and not flushed.
    dirty: bool,
    /// When the buffer was flushed last, in milliseconds since the file was created.
    last_flush: u64,
    last_work: BTreeMap<String, u64>,
    failed: Option<Diagnostic>,
    path: String,
}

/// Keeps the first write error as a diagnostic; the file takes no more lines after it.
fn record(st: &mut State, result: std::io::Result<()>) {
    if let Err(e) = result
        && st.failed.is_none()
    {
        st.failed = Some(io_error("write", Path::new(&st.path), &e));
    }
}

/// The lines that are written after the cap: they are few (a row is one line of a loop
/// iteration) and say where the file stands.
fn keeps_past_cap(e: &StreamEvent) -> bool {
    matches!(
        e,
        StreamEvent::StepBegin { .. }
            | StreamEvent::StepEnd { .. }
            | StreamEvent::Row { .. }
            | StreamEvent::Stop { .. }
            | StreamEvent::Metric(_)
    )
}

/// Writes `stream.jsonl`. Share it as an `Arc`: it is a [`StreamListener`], and
/// [`StreamWriter::sink`] gives the adapter that reports a write error at the end of the run.
pub struct StreamWriter {
    state: Arc<Mutex<State>>,
    clock: fn() -> u64,
    t0: u64,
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
            state: Arc::new(Mutex::new(State {
                file: BufWriter::new(file),
                written: 0,
                max_bytes: MAX_BYTES,
                capped: false,
                dropped: 0,
                dirty: false,
                last_flush: 0,
                last_work: BTreeMap::new(),
                failed: None,
                path: path.display().to_string(),
            })),
            t0: clock(),
            clock,
        })
    }

    /// Creates (or truncates) the file with the monotonic clock of this process.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be created.
    pub fn create_now(path: &Path) -> Result<StreamWriter, Diagnostic> {
        let w = StreamWriter::create(path, monotonic_ms)?;
        w.start_flusher();
        Ok(w)
    }

    /// Starts the thread that flushes a line that has waited [`FLUSH_INTERVAL_MS`]. A line is
    /// flushed when a later line comes, so without it the last lines before a long quiet time
    /// (a phase that runs for an hour) stay in the buffer and the file looks stopped. The
    /// thread holds no strong reference and ends when the writer is dropped.
    fn start_flusher(&self) {
        let weak = Arc::downgrade(&self.state);
        let (clock, t0) = (self.clock, self.t0);
        let _ = std::thread::Builder::new()
            .name("stream-flusher".to_owned())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(FLUSH_INTERVAL_MS));
                    let Some(state) = weak.upgrade() else { return };
                    let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
                    let now = clock().saturating_sub(t0);
                    if st.dirty && now.saturating_sub(st.last_flush) >= FLUSH_INTERVAL_MS {
                        st.last_flush = now;
                        st.dirty = false;
                        let r = st.file.flush();
                        record(&mut st, r);
                    }
                }
            });
    }

    /// The warning for a caller when the file reached its cap: how many events it left out.
    #[must_use]
    pub fn capped(&self) -> Option<Diagnostic> {
        let st = self.state();
        st.capped.then(|| {
            Diagnostic::new(
                STREAM_CAPPED,
                format!(
                    "`stream.jsonl` reached its size cap of {} MiB; {} later phase and unit open and close lines, counts, details and work samples are not in it (the record, `events.jsonl` and `metrics.parquet`, is complete)",
                    st.max_bytes >> 20,
                    st.dropped
                ),
            )
        })
    }

    /// The first write error, if one happened: the file takes no more lines after it. The flusher
    /// thread finds an error of a flush as well, so it shows before the end of the run.
    #[must_use]
    pub fn failure(&self) -> Option<Diagnostic> {
        self.state().failed.clone()
    }

    /// Sets the cap in bytes (for tests).
    #[doc(hidden)]
    pub fn set_max_bytes(&self, max_bytes: u64) {
        self.state().max_bytes = max_bytes;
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
        if st.failed.is_some() {
            return;
        }
        if st.capped && !keeps_past_cap(event) {
            st.dropped += 1;
            return;
        }
        let Ok(mut text) = serde_json::to_string(&Out { t_ms, event }) else {
            return;
        };
        text.push('\n');
        if !st.capped && st.written + text.len() as u64 > st.max_bytes && !keeps_past_cap(event) {
            st.capped = true;
            st.dropped += 1;
            let cap = StreamEvent::Metric(craft_api::event::Metric {
                step: String::new(),
                seq: 0,
                iter: None,
                name: "stream.capped".to_owned(),
                #[allow(clippy::cast_precision_loss, reason = "a size cap: far below 2^53")]
                value: st.max_bytes as f64,
            });
            if let Ok(mut line) = serde_json::to_string(&Out { t_ms, event: &cap }) {
                line.push('\n');
                let r = st.file.write_all(line.as_bytes());
                record(st, r);
            }
            return;
        }
        st.written += text.len() as u64;
        let result = st.file.write_all(text.as_bytes());
        st.dirty = true;
        let due = matches!(event, StreamEvent::StepEnd { .. })
            || self.now().saturating_sub(st.last_flush) >= FLUSH_INTERVAL_MS;
        let result = if result.is_ok() && due {
            self.flush_now(st)
        } else {
            result
        };
        record(st, result);
    }

    fn flush_now(&self, st: &mut State) -> std::io::Result<()> {
        st.last_flush = self.now();
        st.dirty = false;
        st.file.flush()
    }

    /// Flushes the buffer now. A write error is kept for [`Sink::finish`].
    pub fn flush(&self) {
        let mut st = self.state();
        let r = self.flush_now(&mut st);
        record(&mut st, r);
    }

    /// Flushes the buffer if its oldest line is 100 ms old. The loop that samples the work
    /// calls it through [`StreamWriter::sample`], so a line is never held for long.
    pub fn flush_due(&self) {
        let mut st = self.state();
        if self.now().saturating_sub(st.last_flush) >= FLUSH_INTERVAL_MS {
            let r = self.flush_now(&mut st);
            record(&mut st, r);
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
        if st.capped && st.failed.is_none() {
            let dropped = StreamEvent::Metric(craft_api::event::Metric {
                step: String::new(),
                seq: 1,
                iter: None,
                name: "stream.dropped".to_owned(),
                #[allow(clippy::cast_precision_loss, reason = "an event count: far below 2^53")]
                value: st.dropped as f64,
            });
            if let Ok(mut line) = serde_json::to_string(&Out {
                t_ms: self.0.now(),
                event: &dropped,
            }) {
                line.push('\n');
                let r = st.file.write_all(line.as_bytes());
                record(&mut st, r);
            }
        }
        let r = self.0.flush_now(&mut st);
        record(&mut st, r);
        match st.failed.take() {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn begin(step: &str) -> StreamEvent {
        StreamEvent::StepBegin {
            step: step.into(),
            command: "c".into(),
        }
    }

    #[test]
    fn after_a_write_error_no_more_lines_are_taken() {
        // /dev/full takes every write with ENOSPC; a step end flushes at once.
        let w = StreamWriter::create(Path::new("/dev/full"), || 0).unwrap();
        w.event(&begin("a"));
        w.event(&StreamEvent::StepEnd { step: "a".into() });
        assert!(w.failure().is_some());
        let before = w.state().written;
        w.event(&begin("b"));
        w.event(&StreamEvent::StepEnd { step: "b".into() });
        assert_eq!(w.state().written, before);
    }
}
