//! Construct tables and folded diagnostics for ignored or unknown constructs.

use std::collections::BTreeMap;

use sc_api::diag::{Code, Diagnostic, Severity};

use crate::Span;

/// How a reader treats a construct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Read and used.
    Supported,
    /// Skipped with a note.
    Ignored,
    /// Rejected with an error.
    Error,
}

/// One row of a construct table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Construct {
    /// The enclosing construct, such as a group name.
    pub context: &'static str,
    /// The construct name.
    pub name: &'static str,
    /// How it is treated.
    pub support: Support,
    /// A short note for the coverage page.
    pub note: &'static str,
}

/// Builds a construct table. Each line is `Kind("context", "note"; "name", ...);` where `Kind`
/// is a [`Support`] variant; all names on the line share the context and the note.
macro_rules! construct_table {
    ($($kind:ident($ctx:expr, $note:expr; $($name:expr),+ $(,)?));+ $(;)?) => {
        &[$($(Construct {
            context: $ctx,
            name: $name,
            support: Support::$kind,
            note: $note,
        }),+),+]
    };
}
pub(crate) use construct_table;

/// Finds the row for `name` inside `context`. A row name that ends in `*` matches every name
/// with that prefix.
#[must_use]
pub fn lookup<'t>(table: &'t [Construct], context: &str, name: &str) -> Option<&'t Construct> {
    table.iter().find(|c| {
        c.context == context
            && match c.name.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix),
                None => c.name == name,
            }
    })
}

struct Entry {
    code: Code,
    first: Span,
    count: u64,
    note: &'static str,
    severity: Severity,
}

/// Folds repeated ignored or unknown constructs into one diagnostic per (context, name).
#[derive(Default)]
pub struct Tally {
    entries: BTreeMap<(String, String), Entry>,
}

impl Tally {
    /// An empty tally.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one unknown construct (a warning).
    pub fn unknown(&mut self, code: Code, context: &str, name: &str, span: Span) {
        self.record(code, context, name, span, "", Severity::Warning);
    }

    /// Records one ignored construct (a note). `note` says what is lost; the first note of a
    /// pair is kept and appended to the message.
    pub fn ignored(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        note: &'static str,
    ) {
        self.record(code, context, name, span, note, Severity::Note);
    }

    fn record(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        note: &'static str,
        severity: Severity,
    ) {
        self.entries
            .entry((context.to_owned(), name.to_owned()))
            .and_modify(|e| e.count += 1)
            .or_insert(Entry {
                code,
                first: span,
                count: 1,
                note,
                severity,
            });
    }

    /// One diagnostic per recorded pair, sorted by first span: a note for an ignored
    /// construct, a warning for an unknown one. The payload is
    /// `{"count", "context", "construct", "note"}` and the location is the first span.
    #[must_use]
    pub fn finish(self, file: &str) -> Vec<Diagnostic> {
        let mut rows: Vec<_> = self.entries.into_iter().collect();
        rows.sort_by_key(|(_, e)| (e.first.start, e.first.end));
        rows.into_iter()
            .map(|((context, name), e)| {
                let msg = ignored_message(&name, &context, e.count, e.note);
                let d = match e.severity {
                    Severity::Warning => Diagnostic::warning(e.code, msg),
                    _ => Diagnostic::note(e.code, msg),
                };
                d.at(e.first.loc(file)).with_payload(serde_json::json!({
                    "count": e.count,
                    "context": context,
                    "construct": name,
                    "note": e.note,
                }))
            })
            .collect()
    }
}

/// The message of the diagnostic for an ignored construct seen `count` times.
#[must_use]
pub fn ignored_message(construct: &str, context: &str, count: u64, note: &str) -> String {
    let tail = if note.is_empty() {
        String::new()
    } else {
        format!(": {note}")
    };
    format!("ignored `{construct}` in `{context}` ({count} times){tail}")
}

#[cfg(test)]
mod tests {
    use sc_api::diag::{Location, Severity};

    use super::*;

    const LIB0100: Code = Code::new("LIB0100");

    #[test]
    fn tally_folds_repeats() {
        let mut t = Tally::new();
        for (start, end) in [(10, 20), (30, 40), (50, 60)] {
            t.ignored(
                LIB0100,
                "cell",
                "leakage_power",
                Span { start, end },
                "power is lost",
            );
        }
        t.unknown(LIB0100, "pin", "capacitance", Span { start: 1, end: 5 });
        let d = t.finish("a.lib");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].payload["count"], 1);
        assert_eq!(d[1].payload["count"], 3);
        assert_eq!(d[0].severity, Severity::Warning);
        assert_eq!(d[1].severity, Severity::Note);
        assert_eq!(
            d[1].locations,
            vec![Location::Span {
                file: "a.lib".into(),
                start: 10,
                end: 20
            }]
        );
    }

    #[test]
    fn lookup_matches_context_and_name() {
        let table = [Construct {
            context: "cell",
            name: "area",
            support: Support::Supported,
            note: "",
        }];
        assert!(lookup(&table, "cell", "area").is_some());
        assert!(lookup(&table, "pin", "area").is_none());
    }
}
