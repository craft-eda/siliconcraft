//! `live.jsonl`: the live events of a run, for `sc watch`.
//!
//! The file is not a result. It carries wall-clock times and work samples, so it is in no hash
//! and no deterministic comparison. A reader that finds it missing or cut off shows the record
//! alone.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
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

/// Milliseconds on a monotonic clock, for [`LiveWriter::create`].
#[must_use]
#[allow(
    clippy::disallowed_methods,
    reason = "the TUI is not a result: live.jsonl carries times and is in no deterministic output"
)]
pub fn monotonic_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

struct State {
    file: File,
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
                file,
                last_work: BTreeMap::new(),
                failed: None,
            }),
            t0: clock(),
            clock,
            path: path.display().to_string(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        (self.clock)().saturating_sub(self.t0)
    }

    /// Writes one line. A write error is kept for [`Sink::finish`]; a listener cannot return it.
    fn write(&self, st: &mut State, line: &LiveLine) {
        let Ok(mut text) = serde_json::to_string(line) else {
            return;
        };
        text.push('\n');
        if let Err(e) = st
            .file
            .write_all(text.as_bytes())
            .and_then(|()| st.file.flush())
            && st.failed.is_none()
        {
            st.failed = Some(io_error("write", Path::new(&self.path), &e));
        }
    }

    /// Writes a work sample of `step`, at most 10 per second for each step. Called from the
    /// loop that samples `CancelHandle::job_progress`.
    pub fn sample(&self, step: &str, p: Progress) {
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
        match self.0.state().failed.take() {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use sc_api::event::{Metric, StepStatus};

    use super::*;

    static NOW: AtomicU64 = AtomicU64::new(1_000);

    fn clock() -> u64 {
        NOW.load(Ordering::SeqCst)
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
        NOW.store(1_000, Ordering::SeqCst);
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
        NOW.store(1_250, Ordering::SeqCst);
        w.sample("s1", Progress { done: 3, total: 9 });
        w.live(&metric);
        NOW.store(1_300, Ordering::SeqCst);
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
        NOW.store(5_000, Ordering::SeqCst);
        let w = LiveWriter::create(&path, clock).unwrap();
        for i in 0..1000u64 {
            NOW.store(5_000 + i / 20, Ordering::SeqCst);
            w.sample(
                "s1",
                Progress {
                    done: i,
                    total: 1000,
                },
            );
        }
        let got = lines(&path);
        assert_eq!(got.len(), 1, "{got:?}");
        // Another step has its own limit; the same step later writes again.
        w.sample("s2", Progress { done: 1, total: 2 });
        NOW.store(5_000 + 49 + 100, Ordering::SeqCst);
        w.sample(
            "s1",
            Progress {
                done: 1000,
                total: 1000,
            },
        );
        assert_eq!(lines(&path).len(), 3);
    }
}
