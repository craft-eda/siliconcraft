//! Sinks: where the events and metrics of a run go.

pub mod jsonl;
#[cfg(feature = "parquet")]
pub mod parquet;
pub mod sarif;

use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, Metric};

/// An `IO0002` error for a file that cannot be created, read or written.
pub(crate) fn io_error(what: &str, path: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        craft_format::IO0002,
        format!("cannot {what} `{}`: {e}", path.display()),
    )
}

/// The RTL files of the design (logical path and text), for sinks that draw source snippets.
#[derive(Clone, Debug)]
pub struct RtlText(craft_frontend::rtl::Rtl);

impl RtlText {
    /// The RTL of the latest design of `db`, if it holds any.
    #[must_use]
    pub fn of(db: &craft_db::Db) -> Option<RtlText> {
        let snap = db.snapshot();
        snap.design
            .ext::<craft_frontend::rtl::Rtl>(&craft_frontend::rtl::RTL)
            .map(|r| RtlText(r.clone()))
    }

    /// Files given as (logical path, text), for tests of sinks. `None` if a path is not a
    /// logical path.
    #[must_use]
    pub fn from_files(files: Vec<(String, String)>) -> Option<RtlText> {
        craft_frontend::rtl::Rtl::new(craft_frontend::rtl::RtlInput {
            sources: files,
            headers: Vec::new(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            unit: craft_frontend::exchange::bundle::CompilationUnit::Single,
        })
        .ok()
        .map(RtlText)
    }

    /// The text of the file with the logical path `path`.
    #[must_use]
    pub fn text(&self, path: &str) -> Option<&str> {
        self.0.text(path)
    }

    /// Whether `other` holds the same files.
    #[must_use]
    pub fn same(&self, other: &RtlText) -> bool {
        self.0.content_eq(&other.0)
    }
}

/// Hands the RTL of `db` to every sink, if a diagnostic of `events` has a span. The look-up
/// is per batch, never per diagnostic.
pub(crate) fn offer_rtl(db: &craft_db::Db, events: &[Event], sinks: &mut [Box<dyn Sink>]) {
    let spans = events.iter().any(|e| match &e.body {
        craft_api::event::EventBody::Diagnostic { diagnostic, .. } => diagnostic
            .locations
            .iter()
            .any(|l| matches!(l, craft_api::diag::Location::Span { .. })),
        _ => false,
    });
    if !spans {
        return;
    }
    if let Some(rtl) = RtlText::of(db) {
        for s in sinks {
            s.rtl(&rtl);
        }
    }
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

    /// Takes the RTL of the design, before the events of a step that has a diagnostic with a
    /// span. The paths of those spans are logical paths into these files.
    fn rtl(&mut self, _rtl: &RtlText) {}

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
    use craft_api::event::{EventBody, StepStatus};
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
