//! Construct tables and folded warnings for ignored or unknown constructs.

use std::collections::BTreeMap;

use sc_api::diag::{Code, Diagnostic};

use crate::Span;

/// How a reader treats a construct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Read and used.
    Supported,
    /// Skipped with a warning.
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

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn lookup<'t>(table: &'t [Construct], context: &str, name: &str) -> Option<&'t Construct> {
    table
        .iter()
        .find(|c| c.context == context && c.name == name)
}

struct Entry {
    code: Code,
    first: Span,
    count: u64,
    note: &'static str,
}

/// Folds repeated ignored or unknown constructs into one warning per (context, name).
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

    /// Records one ignored or unknown construct.
    pub fn ignored(&mut self, code: Code, context: &str, name: &str, span: Span) {
        self.ignored_with_note(code, context, name, span, "");
    }

    /// Like [`Tally::ignored`], with a note on what is lost. The first note of a pair is kept
    /// and appended to the warning message.
    pub fn ignored_with_note(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        note: &'static str,
    ) {
        self.entries
            .entry((context.to_owned(), name.to_owned()))
            .and_modify(|e| e.count += 1)
            .or_insert(Entry {
                code,
                first: span,
                count: 1,
                note,
            });
    }

    /// One warning per recorded pair, sorted by first span. The payload is
    /// `{"count": n}` and the location is the first span.
    #[must_use]
    pub fn finish(self, file: &str) -> Vec<Diagnostic> {
        let mut rows: Vec<_> = self.entries.into_iter().collect();
        rows.sort_by_key(|(_, e)| (e.first.start, e.first.end));
        rows.into_iter()
            .map(|((context, name), e)| {
                let tail = if e.note.is_empty() {
                    String::new()
                } else {
                    format!(": {}", e.note)
                };
                Diagnostic::warning(
                    e.code,
                    format!("ignored `{name}` in `{context}` ({} times){tail}", e.count),
                )
                .at(e.first.loc(file))
                .with_payload(serde_json::json!({ "count": e.count }))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::{Location, Severity};

    use super::*;

    const LIB0100: Code = Code::new("LIB0100");

    #[test]
    fn tally_folds_repeats() {
        let mut t = Tally::new();
        t.ignored(
            LIB0100,
            "cell",
            "leakage_power",
            Span { start: 10, end: 20 },
        );
        t.ignored(
            LIB0100,
            "cell",
            "leakage_power",
            Span { start: 30, end: 40 },
        );
        t.ignored(
            LIB0100,
            "cell",
            "leakage_power",
            Span { start: 50, end: 60 },
        );
        t.ignored(LIB0100, "pin", "capacitance", Span { start: 1, end: 5 });
        let d = t.finish("a.lib");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].payload["count"], 1);
        assert_eq!(d[1].payload["count"], 3);
        assert_eq!(d[1].severity, Severity::Warning);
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
