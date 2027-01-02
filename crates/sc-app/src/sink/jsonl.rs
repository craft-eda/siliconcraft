//! The `events.jsonl` sink: one JSON object per line, deterministic.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_api::event::Event;

use super::{Sink, io_error};

/// Writes events as JSON lines. Events hold no wall-clock time or host data, so the file is
/// the same for the same run.
#[derive(Debug)]
pub struct JsonlSink {
    file: File,
    path: PathBuf,
}

impl JsonlSink {
    /// Creates the file. An existing file is replaced.
    ///
    /// # Errors
    ///
    /// `IO0002` if the file cannot be created.
    pub fn create(path: &Path) -> Result<Self, Diagnostic> {
        let file = File::create(path).map_err(|e| io_error("create", path, &e))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }
}

/// One event as a JSON line.
#[allow(
    clippy::expect_used,
    reason = "an event holds only strings, numbers and maps with string keys, so it always serialises"
)]
fn to_line(e: &Event) -> String {
    serde_json::to_string(e).expect("an event serialises to JSON")
}

impl Sink for JsonlSink {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        let mut text = String::new();
        for e in events {
            let line = to_line(e);
            text.push_str(&line);
            text.push('\n');
        }
        self.file
            .write_all(text.as_bytes())
            .and_then(|()| self.file.flush())
            .map_err(|e| io_error("write", &self.path, &e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::event::{EventBody, StepStatus, TaskKey};
    use std::collections::BTreeMap;

    #[test]
    fn jsonl_lines() {
        let events = vec![
            Event {
                step: "a".into(),
                body: EventBody::StepBegin {
                    command: "db.stats".into(),
                    pipeline: None,
                },
            },
            Event {
                step: "a".into(),
                body: EventBody::Diagnostic {
                    task: Some(TaskKey(2)),
                    seq: 0,
                    diagnostic: Box::new(
                        Diagnostic::new(craft_api::diag::API0001, "hello")
                            .with_severity(craft_api::diag::Severity::Note),
                    ),
                },
            },
            Event {
                step: "a".into(),
                body: EventBody::StepEnd {
                    status: StepStatus::Ok,
                    backends: BTreeMap::new(),
                },
            },
        ];
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("events.jsonl");
        let mut s = JsonlSink::create(&path).unwrap();
        s.events(&events[..1]).unwrap();
        s.events(&events[1..]).unwrap();
        s.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        let back: Vec<Event> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(text.lines().count(), 3);
        assert_eq!(back, events);
    }

    #[test]
    fn create_in_missing_dir_is_io_error() {
        let t = tempfile::tempdir().unwrap();
        let e = JsonlSink::create(&t.path().join("no/such/events.jsonl")).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
    }
}
