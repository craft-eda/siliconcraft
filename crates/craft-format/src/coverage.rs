//! Construct tables and folded diagnostics for ignored or unknown constructs.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};

use crate::Span;
use crate::codes::IO0003;

pub use craft_api::coverage::{Construct, Support, ignored_message, times};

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

/// The header line of an inventory file.
const HEADER: &str = "name\tcontext\tversion\treference\tnote";

/// Parses an inventory: tab separated lines `name, context, version, reference, note`. Lines
/// that start with `#` and the first line that is the header are skipped.
///
/// # Errors
///
/// Returns a message with the line number when a line has too few fields, an empty
/// name, context, version or reference, or the same (context, name) as an earlier line.
pub fn parse_inventory(text: &str) -> Result<Vec<Item<'_>>, String> {
    let mut items: Vec<Item<'_>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut header_done = false;
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !header_done {
            header_done = true;
            if line == HEADER {
                continue;
            }
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [name, context, version, reference, note] = f[..] else {
            return Err(format!("line {}: expected 5 tab separated fields", i + 1));
        };
        if [name, context, version, reference].contains(&"") {
            return Err(format!("line {}: empty field", i + 1));
        }
        if !seen.insert((context, name)) {
            return Err(format!("line {}: duplicate {context}: {name}", i + 1));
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
    /// Skipped with a warning.
    pub warned: usize,
    /// Rejected with an error.
    pub error: usize,
}

impl Counts {
    /// All constructs.
    #[must_use]
    pub fn total(&self) -> usize {
        self.supported + self.ignored + self.warned + self.error
    }

    fn add(&mut self, support: Support) {
        match support {
            Support::Supported => self.supported += 1,
            Support::Ignored => self.ignored += 1,
            Support::Warned => self.warned += 1,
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
    /// The entries whose note starts with `context`: the reference does not show the
    /// construct in that context.
    pub not_shown: usize,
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
    #[cfg(test)]
    pub(crate) fn is_clean(&self) -> bool {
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
        if item.note.starts_with("context") {
            r.not_shown += 1;
        }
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
}

/// The most distinct (context, name) pairs a [`Tally`] lists. The largest inventory (Liberty)
/// has about 1500 entries and a real file shows a fraction of them, so a valid input stays
/// below the cap; a hostile one with endless distinct unknown words does not. Later pairs
/// fold into one overflow warning.
pub const MAX_DISTINCT: usize = 1024;

/// Occurrences past [`MAX_DISTINCT`]: the first span and the count.
struct Overflow {
    first: Span,
    count: u64,
}

/// Folds repeated ignored or unknown constructs into one diagnostic per (context, name), for
/// at most [`MAX_DISTINCT`] pairs in order of first sight. Later new pairs fold into one
/// [`IO0003`] warning that counts their occurrences.
#[derive(Default)]
pub struct Tally {
    entries: BTreeMap<(String, String), Entry>,
    overflow: Option<Overflow>,
}

impl Tally {
    /// An empty tally.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one unknown construct. The severity is that of `code`, a warning.
    pub fn unknown(&mut self, code: Code, context: &str, name: &str, span: Span) {
        self.record(code, context, name, span, "");
    }

    /// Records one ignored construct. The severity is that of `code`, a note. `note` says
    /// what is lost; the first note of a pair is kept and appended to the message.
    pub fn ignored(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        note: &'static str,
    ) {
        self.record(code, context, name, span, note);
    }

    /// Records one skipped construct whose gap can make results optimistic. The severity is
    /// that of `code`, a warning. `note` names the gap and the issue that tracks it.
    pub fn warned(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        note: &'static str,
    ) {
        self.record(code, context, name, span, note);
    }

    fn record(&mut self, code: Code, context: &str, name: &str, span: Span, note: &'static str) {
        let full = self.entries.len() >= MAX_DISTINCT;
        let key = (context.to_owned(), name.to_owned());
        if let Some(e) = self.entries.get_mut(&key) {
            e.count += 1;
        } else if full {
            self.overflow
                .get_or_insert(Overflow {
                    first: span,
                    count: 0,
                })
                .count += 1;
        } else {
            self.entries.insert(
                key,
                Entry {
                    code,
                    first: span,
                    count: 1,
                    note,
                },
            );
        }
    }

    /// Whether [`Tally::absorb`] takes in each of `others`, in turn.
    #[must_use]
    pub fn fits(&self, others: &[&Tally]) -> bool {
        if self.overflow.is_some() || others.iter().any(|o| o.overflow.is_some()) {
            return false;
        }
        let mut keys: std::collections::BTreeSet<&(String, String)> = self.entries.keys().collect();
        for o in others {
            keys.extend(o.entries.keys());
            if keys.len() > MAX_DISTINCT {
                return false;
            }
        }
        true
    }

    /// Adds the records of `other`, made on other text: counts add up, and the first record
    /// of a pair is the one with the earlier span. False, with this tally in part changed,
    /// when either is past [`MAX_DISTINCT`] pairs or both together would be.
    pub fn absorb(&mut self, other: Tally) -> bool {
        if self.overflow.is_some() || other.overflow.is_some() {
            return false;
        }
        let new = other
            .entries
            .keys()
            .filter(|k| !self.entries.contains_key(*k))
            .count();
        if self.entries.len() + new > MAX_DISTINCT {
            return false;
        }
        for (key, e) in other.entries {
            match self.entries.entry(key) {
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(e);
                }
                std::collections::btree_map::Entry::Occupied(mut o) => {
                    let o = o.get_mut();
                    let count = o.count + e.count;
                    if (e.first.start, e.first.end) < (o.first.start, o.first.end) {
                        *o = e;
                    }
                    o.count = count;
                }
            }
        }
        true
    }

    /// One diagnostic per recorded pair, sorted by first span: a note for an ignored
    /// construct, a warning for an unknown one. The payload is
    /// `{"count", "context", "construct", "note"}` and the location is the first span. Past
    /// [`MAX_DISTINCT`] pairs, one last [`IO0003`] warning counts the rest (payload
    /// `{"count", "cap"}`).
    #[must_use]
    pub fn finish(self, file: &str) -> Vec<Diagnostic> {
        let overflow = self.overflow.map(|o| {
            Diagnostic::new(
                IO0003,
                format!(
                    "{} not listed: more than {MAX_DISTINCT} distinct constructs",
                    times(o.count)
                ),
            )
            .at(o.first.loc(file))
            .with_payload(serde_json::json!({ "count": o.count, "cap": MAX_DISTINCT }))
        });
        let mut rows: Vec<_> = self.entries.into_iter().collect();
        rows.sort_by_key(|(_, e)| (e.first.start, e.first.end));
        let listed = rows.into_iter().map(|((context, name), e)| {
            let msg = ignored_message(&name, &context, e.count, e.note);
            Diagnostic::new(e.code, msg)
                .at(e.first.loc(file))
                .with_payload(serde_json::json!({
                    "count": e.count,
                    "context": context,
                    "construct": name,
                    "note": e.note,
                }))
        });
        listed.chain(overflow).collect()
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Location, Severity};

    use super::*;

    const NOTE: Code = Code::note("LIB0100");
    const WARN: Code = Code::warning("LIB0101");

    #[test]
    fn tally_folds_repeats() {
        let mut t = Tally::new();
        for (start, end) in [(10, 20), (30, 40), (50, 60)] {
            t.ignored(
                NOTE,
                "cell",
                "leakage_power",
                Span { start, end },
                "power is lost",
            );
        }
        t.unknown(WARN, "pin", "capacitance", Span { start: 1, end: 5 });
        let d = t.finish("a.lib");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].payload["count"], 1);
        assert_eq!(d[1].payload["count"], 3);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(d[1].severity(), Severity::Note);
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
    fn tally_caps_distinct_keys_and_folds_the_rest() {
        let mut t = Tally::new();
        let total = MAX_DISTINCT * 4;
        for i in 0..total {
            let start = i as u64;
            let span = Span {
                start,
                end: start + 1,
            };
            t.unknown(WARN, "top", &format!("k{i}"), span);
            assert!(t.entries.len() <= MAX_DISTINCT);
        }
        // A key that is already listed still counts after the cap.
        t.unknown(
            WARN,
            "top",
            "k0",
            Span {
                start: 9000,
                end: 9001,
            },
        );
        let d = t.finish("a.lib");
        assert_eq!(d.len(), MAX_DISTINCT + 1);
        // The first keys in file order, then the overflow.
        assert_eq!(d[0].payload["construct"], "k0");
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(
            d[MAX_DISTINCT - 1].payload["construct"],
            format!("k{}", MAX_DISTINCT - 1)
        );
        let last = &d[MAX_DISTINCT];
        assert_eq!(last.code(), IO0003);
        assert_eq!(last.severity(), Severity::Warning);
        assert_eq!(last.payload["count"], total - MAX_DISTINCT);
        assert_eq!(last.payload["cap"], MAX_DISTINCT);
        assert_eq!(
            last.message,
            "3072 times not listed: more than 1024 distinct constructs"
        );
        assert_eq!(
            last.locations,
            vec![Location::Span {
                file: "a.lib".into(),
                start: MAX_DISTINCT as u64,
                end: MAX_DISTINCT as u64 + 1
            }]
        );
    }

    #[test]
    fn tally_cap_counts_ignored_and_warned_too() {
        let mut t = Tally::new();
        let total = MAX_DISTINCT + 5;
        for i in 0..total {
            let start = i as u64;
            let span = Span {
                start,
                end: start + 1,
            };
            let name = format!("k{i}");
            if i % 2 == 0 {
                t.ignored(NOTE, "top", &name, span, "lost");
            } else {
                t.warned(WARN, "top", &name, span, "optimistic");
            }
            assert!(t.entries.len() <= MAX_DISTINCT);
        }
        let d = t.finish("a.lib");
        assert_eq!(d.len(), MAX_DISTINCT + 1);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(d[1].severity(), Severity::Warning);
        let last = &d[MAX_DISTINCT];
        assert_eq!(last.code(), IO0003);
        assert_eq!(last.severity(), Severity::Warning);
        assert_eq!(last.payload["count"], 5);
        assert_eq!(
            last.message,
            "5 times not listed: more than 1024 distinct constructs"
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
    fn inventory_rejects_duplicates() {
        let e = parse_inventory("a\tcell\t1\tp\t\na\tcell\t2\tq\t\n").unwrap_err();
        assert!(e.contains("line 2") && e.contains("duplicate"), "{e}");
        assert!(parse_inventory("a\tcell\t1\tp\t\na\tpin\t1\tp\t\n").is_ok());
    }

    #[test]
    fn an_entry_named_name_is_not_the_header() {
        let text = "name\tcontext\tversion\treference\tnote\nname\tcell\t1\tp\t\n";
        let items = parse_inventory(text).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "name");
        // Without a header line the same row is an entry.
        assert_eq!(parse_inventory("name\tcell\t1\tp\t\n").unwrap().len(), 1);
    }

    #[test]
    fn report_counts_contexts_not_shown() {
        let text = "area\tcell\t1\tp\tcontext not in reference\nold\tcell\t1\tp\t\n";
        let r = report(&TABLE, &parse_inventory(text).unwrap());
        assert_eq!(r.not_shown, 1);
    }

    #[test]
    fn lookup_prefers_the_exact_name_over_a_prefix() {
        // The prefix row comes first; the exact row still wins.
        let table = [
            Construct {
                context: "c",
                name: "default_*",
                support: Support::Ignored,
                note: "prefix",
            },
            Construct {
                context: "c",
                name: "default_wire_load",
                support: Support::Error,
                note: "exact",
            },
        ];
        assert_eq!(
            lookup(&table, "c", "default_wire_load").unwrap().note,
            "exact"
        );
        assert_eq!(lookup(&table, "c", "default_other").unwrap().note, "prefix");
        assert!(lookup(&table, "d", "default_other").is_none());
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
