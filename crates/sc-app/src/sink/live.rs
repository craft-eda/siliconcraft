//! `live.jsonl`: the live events of a run, for `sc watch`.
//!
//! The file is not a result. It carries wall-clock times and work samples, so it is in no hash
//! and no deterministic comparison. A reader that finds it missing or cut off shows the record
//! alone.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody};
use sc_api::live::{LiveEvent, LiveListener};
use sc_kernel::job::Progress;
use serde::{Deserialize, Serialize};

use super::{Sink, io_error};

/// The least time between two `work` lines of one step, in milliseconds (10 per second).
const WORK_INTERVAL_MS: u64 = 100;

/// The longest time a line waits in the buffer, in milliseconds.
const FLUSH_INTERVAL_MS: u64 = 100;

/// One line of `live.jsonl`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LiveLine {
    /// A live event.
    Event {
        /// Milliseconds since the file was created.
        t_ms: u64,
        /// The event.
        event: LiveEvent,
    },
    /// A sample of the work done by the running step.
    Work {
        /// Milliseconds since the file was created.
        t_ms: u64,
        /// The step path.
        step: String,
        /// Work units charged so far.
        done: u64,
        /// The expected total, or 0 when unknown.
        total: u64,
    },
    /// A step ended; it comes from the record, so a reader can close the live step.
    StepEnd {
        /// Milliseconds since the file was created.
        t_ms: u64,
        /// The step path.
        step: String,
    },
}

/// Milliseconds on a monotonic clock, for [`LiveWriter::create_now`].
#[must_use]
#[allow(
    clippy::disallowed_methods,
    reason = "the TUI is not a result: live.jsonl carries times and is in no deterministic output"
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

/// Writes `live.jsonl`. Share it as an `Arc`: it is a [`LiveListener`], and
/// [`LiveWriter::sink`] gives the adapter for the record.
pub struct LiveWriter {
    state: Mutex<State>,
    clock: fn() -> u64,
    t0: u64,
    path: String,
}

impl std::fmt::Debug for LiveWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveWriter").finish_non_exhaustive()
    }
}

impl LiveWriter {
    /// Creates (or truncates) the file. `clock` gives milliseconds; the lines carry the time
    /// since this call.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be created.
    pub fn create(path: &Path, clock: fn() -> u64) -> Result<LiveWriter, Diagnostic> {
        let file = File::create(path).map_err(|e| io_error("create", path, &e))?;
        Ok(LiveWriter {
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
    pub fn create_now(path: &Path) -> Result<LiveWriter, Diagnostic> {
        LiveWriter::create(path, monotonic_ms)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        (self.clock)().saturating_sub(self.t0)
    }

    /// Writes one line into the buffer, and flushes it if the line ends a step or the buffer
    /// is 100 ms old, so `sc watch` is never far behind. A write error is kept for
    /// [`Sink::finish`]; a listener cannot return it.
    fn write(&self, st: &mut State, line: &LiveLine) {
        let Ok(mut text) = serde_json::to_string(line) else {
            return;
        };
        text.push('\n');
        let result = st.file.write_all(text.as_bytes());
        let due = matches!(line, LiveLine::StepEnd { .. })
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
    /// calls it through [`LiveWriter::sample`], so a line is never held for long.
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
        let line = LiveLine::Work {
            t_ms,
            step: step.to_owned(),
            done: p.done,
            total: p.total,
        };
        self.write(&mut st, &line);
    }

    /// The adapter that writes a `step_end` line for each step end of the record. The
    /// diagnostics stay in `events.jsonl`.
    #[must_use]
    pub fn sink(self: &Arc<Self>) -> Box<dyn Sink> {
        Box::new(LiveSink(Arc::clone(self)))
    }
}

impl LiveListener for LiveWriter {
    fn live(&self, e: &LiveEvent) {
        let t_ms = self.now();
        let mut st = self.state();
        let line = LiveLine::Event {
            t_ms,
            event: e.clone(),
        };
        self.write(&mut st, &line);
    }
}

struct LiveSink(Arc<LiveWriter>);

impl Sink for LiveSink {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        for e in events {
            if matches!(e.body, EventBody::StepEnd { .. }) {
                let t_ms = self.0.now();
                let mut st = self.0.state();
                let line = LiveLine::StepEnd {
                    t_ms,
                    step: e.step.clone(),
                };
                self.0.write(&mut st, &line);
            }
        }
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use sc_api::event::{Metric, StepStatus};

    use super::*;

    thread_local! {
        /// The fake clock: one per test thread, so tests do not race.
        static NOW: Cell<u64> = const { Cell::new(1_000) };
    }

    fn set_now(ms: u64) {
        NOW.with(|n| n.set(ms));
    }

    fn clock() -> u64 {
        NOW.with(Cell::get)
    }

    fn lines(path: &Path) -> Vec<LiveLine> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn live_lines_parse_back_as_live_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.jsonl");
        set_now(1_000);
        let w = Arc::new(LiveWriter::create(&path, clock).unwrap());
        let begin = LiveEvent::StepBegin {
            step: "s1".into(),
            command: "place.global".into(),
        };
        let metric = LiveEvent::Metric(Metric {
            step: "s1".into(),
            seq: 0,
            iter: Some(2),
            name: "hpwl".into(),
            value: 12.5,
        });
        w.live(&begin);
        set_now(1_250);
        w.sample("s1", Progress { done: 3, total: 9 });
        w.live(&metric);
        set_now(1_300);
        let mut sink = w.sink();
        sink.events(&[Event {
            step: "s1".into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        }])
        .unwrap();
        sink.finish().unwrap();
        assert_eq!(
            lines(&path),
            [
                LiveLine::Event {
                    t_ms: 0,
                    event: begin
                },
                LiveLine::Work {
                    t_ms: 250,
                    step: "s1".into(),
                    done: 3,
                    total: 9
                },
                LiveLine::Event {
                    t_ms: 250,
                    event: metric
                },
                LiveLine::StepEnd {
                    t_ms: 300,
                    step: "s1".into()
                },
            ]
        );
    }

    #[test]
    fn work_samples_are_coalesced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.jsonl");
        set_now(5_000);
        let w = LiveWriter::create(&path, clock).unwrap();
        for i in 0..1000u64 {
            set_now(5_000 + i / 20);
            w.sample(
                "s1",
                Progress {
                    done: i,
                    total: 1000,
                },
            );
        }
        w.flush();
        let got = lines(&path);
        assert_eq!(got.len(), 1, "{got:?}");
        // Another step has its own limit; the same step later writes again.
        w.sample("s2", Progress { done: 1, total: 2 });
        set_now(5_000 + 49 + 100);
        w.sample(
            "s1",
            Progress {
                done: 1000,
                total: 1000,
            },
        );
        w.flush();
        assert_eq!(lines(&path).len(), 3);
    }

    #[test]
    fn lines_wait_in_the_buffer_until_a_step_end_or_100_ms() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.jsonl");
        set_now(10_000);
        let w = Arc::new(LiveWriter::create(&path, clock).unwrap());
        let begin = LiveEvent::StepBegin {
            step: "s1".into(),
            command: "c".into(),
        };
        set_now(10_010);
        w.live(&begin);
        assert_eq!(lines(&path).len(), 0, "buffered, 10 ms old");
        set_now(10_099);
        w.flush_due();
        assert_eq!(lines(&path).len(), 0, "99 ms is not due");
        set_now(10_100);
        w.flush_due();
        assert_eq!(lines(&path).len(), 1, "100 ms is due");
        set_now(10_110);
        w.live(&begin);
        assert_eq!(lines(&path).len(), 1);
        let mut sink = w.sink();
        sink.events(&[Event {
            step: "s1".into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        }])
        .unwrap();
        assert_eq!(lines(&path).len(), 3, "a step end flushes");
    }
}
