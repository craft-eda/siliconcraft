//! Sinks: where the events and metrics of a run go.

pub mod jsonl;
pub mod live;
#[cfg(feature = "parquet")]
pub mod parquet;
pub mod sarif;
pub mod terminal;

use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_api::event::{Event, Metric};

/// An `IO0002` error for a file that cannot be created, read or written.
pub(crate) fn io_error(what: &str, path: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        sc_io::IO0002,
        format!("cannot {what} `{}`: {e}", path.display()),
    )
}

/// Receives the events and metrics of a run, in order.
pub trait Sink {
    /// Takes a batch of events.
    ///
    /// # Errors
    ///
    /// A diagnostic if the batch cannot be written.
    fn events(&mut self, _events: &[Event]) -> Result<(), Diagnostic> {
        Ok(())
    }

    /// Takes a batch of metrics.
    ///
    /// # Errors
    ///
    /// A diagnostic if the batch cannot be written.
    fn metrics(&mut self, _metrics: &[Metric]) -> Result<(), Diagnostic> {
        Ok(())
    }

    /// Ends the run. Called once, after the last batch.
    ///
    /// # Errors
    ///
    /// A diagnostic if the output cannot be completed.
    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// A sink that keeps everything in memory, for tests.
#[derive(Debug, Default)]
pub struct MemorySink {
    /// All events received.
    pub events: Vec<Event>,
    /// All metrics received.
    pub metrics: Vec<Metric>,
}

impl Sink for MemorySink {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        self.events.extend_from_slice(events);
        Ok(())
    }

    fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
        self.metrics.extend_from_slice(metrics);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::event::{EventBody, StepStatus};
    use std::collections::BTreeMap;

    #[test]
    fn memory_sink_keeps_batches() {
        let e = Event {
            step: "a".into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        };
        let m = Metric {
            step: "a".into(),
            seq: 0,
            iter: None,
            name: "x".into(),
            value: 1.0,
        };
        let mut s = MemorySink::default();
        s.events(std::slice::from_ref(&e)).unwrap();
        s.events(std::slice::from_ref(&e)).unwrap();
        s.metrics(std::slice::from_ref(&m)).unwrap();
        s.finish().unwrap();
        assert_eq!(s.events, vec![e.clone(), e]);
        assert_eq!(s.metrics, vec![m]);
    }
}
