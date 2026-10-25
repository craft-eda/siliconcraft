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
/// with that prefix; a row with the exact name wins over a prefix row.
#[must_use]
pub fn lookup<'t>(table: &'t [Construct], context: &str, name: &str) -> Option<&'t Construct> {
    let in_context = || table.iter().filter(|c| c.context == context);
    in_context().find(|c| c.name == name).or_else(|| {
        in_context().find(|c| {
            c.name
                .strip_suffix('*')
                .is_some_and(|p| name.starts_with(p))
        })
    })
}

/// The version of an inventory entry for a row the table keeps on purpose, with no source.
pub const EXTRA: &str = "extra";

/// One line of an inventory: a construct of the published reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item<'a> {
    /// The construct name; a name ending in `*` is a prefix.
    pub name: &'a str,
    /// The enclosing construct, as in the construct table.
    pub context: &'a str,
    /// The document version that lists it, or [`EXTRA`].
    pub version: &'a str,
    /// Document, page and section; for an extra row, the reason.
    pub reference: &'a str,
    /// A remark, empty if none.
    pub note: &'a str,
}

/// Parses an inventory: tab separated lines `name, context, version, reference, note`. Lines
/// that start with `#` and the header line are skipped.
///
/// # Errors
///
/// Returns a message with the line number when a line has too few fields or an empty
/// name, context, version or reference.
pub fn parse_inventory(text: &str) -> Result<Vec<Item<'_>>, String> {
    let mut items = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') || line.starts_with("name\t") {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [name, context, version, reference, note] = f[..] else {
            return Err(format!("line {}: expected 5 tab separated fields", i + 1));
        };
        if [name, context, version, reference].contains(&"") {
            return Err(format!("line {}: empty field", i + 1));
        }
        items.push(Item {
            name,
            context,
            version,
            reference,
            note,
        });
    }
    Ok(items)
}

/// Counts of constructs per class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Read and used.
    pub supported: usize,
    /// Skipped with a note.
    pub ignored: usize,
    /// Rejected with an error.
    pub error: usize,
}

impl Counts {
    /// All constructs.
    #[must_use]
    pub fn total(&self) -> usize {
        self.supported + self.ignored + self.error
    }

    fn add(&mut self, support: Support) {
        match support {
            Support::Supported => self.supported += 1,
            Support::Ignored => self.ignored += 1,
            Support::Error => self.error += 1,
        }
    }
}

/// How an inventory and a construct table fit together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Inventory entries by class of their row.
    pub total: Counts,
    /// The entries with version [`EXTRA`], by class.
    pub extra: Counts,
    /// Entries by class, per context, in the order of the table.
    pub by_context: Vec<(String, Counts)>,
    /// Entries by class, per version, sorted by version.
    pub by_version: Vec<(String, Counts)>,
    /// Entries (`context: name`) that no row classifies.
    pub unclassified: Vec<String>,
    /// Rows (`context: name`) that no entry maps to.
    pub stray: Vec<String>,
}

impl Report {
    /// True if every entry has a row and every row has an entry.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.unclassified.is_empty() && self.stray.is_empty()
    }

    /// One line per problem.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let entry = self.unclassified.iter().map(|e| format!("no row for {e}"));
        let row = self
            .stray
            .iter()
            .map(|r| format!("no inventory entry for {r}"));
        entry.chain(row).collect()
    }
}

/// Matches `items` with the rows of `table` in both directions. An entry maps to the row that
/// [`lookup`] finds for it; a row with no such entry is stray.
#[must_use]
pub fn report(table: &[Construct], items: &[Item<'_>]) -> Report {
    let mut r = Report::default();
    let mut used = vec![false; table.len()];
    let mut contexts: Vec<(String, Counts)> = Vec::new();
    for c in table {
        if !contexts.iter().any(|(n, _)| n == c.context) {
            contexts.push((c.context.to_owned(), Counts::default()));
        }
    }
    let mut versions: BTreeMap<String, Counts> = BTreeMap::new();
    for item in items {
        let Some(row) = lookup(table, item.context, item.name) else {
            r.unclassified
                .push(format!("{}: {}", item.context, item.name));
            continue;
        };
        if let Some(i) = table.iter().position(|c| std::ptr::eq(c, row)) {
            used[i] = true;
        }
        r.total.add(row.support);
        if item.version == EXTRA {
            r.extra.add(row.support);
        }
        versions
            .entry(item.version.to_owned())
            .or_default()
            .add(row.support);
        if let Some((_, counts)) = contexts.iter_mut().find(|(n, _)| n == item.context) {
            counts.add(row.support);
        }
    }
    for (c, seen) in table.iter().zip(used) {
        if !seen {
            r.stray.push(format!("{}: {}", c.context, c.name));
        }
    }
    r.by_context = contexts;
    r.by_version = versions.into_iter().collect();
    r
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

    const TABLE: [Construct; 3] = [
        Construct {
            context: "cell",
            name: "area",
            support: Support::Supported,
            note: "",
        },
        Construct {
            context: "cell",
            name: "default_*",
            support: Support::Ignored,
            note: "",
        },
        Construct {
            context: "cell",
            name: "old",
            support: Support::Error,
            note: "",
        },
    ];

    #[test]
    fn inventory_parses_and_skips_comments_and_header() {
        let text = "# c\nname\tcontext\tversion\treference\tnote\narea\tcell\t1\tp1\t\n";
        let items = parse_inventory(text).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "area");
        assert_eq!(items[0].note, "");
    }

    #[test]
    fn inventory_rejects_bad_lines() {
        assert!(
            parse_inventory("area\tcell\t1\n")
                .unwrap_err()
                .contains("line 1")
        );
        assert!(
            parse_inventory("area\t\t1\tp\t\n")
                .unwrap_err()
                .contains("empty")
        );
    }

    #[test]
    fn report_checks_both_directions() {
        let text = "area\tcell\t1\tp1\t\ndefault_x\tcell\t1\tp2\t\nmissing\tcell\t1\tp3\t\n";
        let items = parse_inventory(text).unwrap();
        let r = report(&TABLE, &items);
        assert_eq!(r.unclassified, ["cell: missing"]);
        assert_eq!(r.stray, ["cell: old"]);
        assert!(!r.is_clean());
        assert_eq!(r.problems().len(), 2);
        assert_eq!(r.total.supported, 1);
        assert_eq!(r.total.ignored, 1);
        assert_eq!(r.by_context[0].1.total(), 2);
        assert_eq!(r.by_version, [("1".to_owned(), r.total)]);
    }

    #[test]
    fn report_counts_extra_rows() {
        let text = "area\tcell\textra\twhy\t\ndefault_x\tcell\t1\tp\t\nold\tcell\t1\tp\t\n";
        let items = parse_inventory(text).unwrap();
        let r = report(&TABLE, &items);
        assert!(r.is_clean());
        assert_eq!(r.extra.supported, 1);
        assert_eq!(r.total.total(), 3);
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
