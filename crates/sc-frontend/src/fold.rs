//! Folds the constructs a run meets into one diagnostic per construct.

use std::collections::BTreeMap;

use sc_api::coverage::{Construct, Support, ignored_message, times};
use sc_api::diag::{Diagnostic, Location};

use crate::codes::{RTL0301, RTL0302};

struct Entry {
    construct: &'static Construct,
    first: Location,
    count: u64,
    /// True when one use needs the value of the construct, so an ignored row is an error.
    forced: bool,
}

/// Counts the uses of constructs that are ignored or not supported.
#[derive(Default)]
pub(crate) struct Fold {
    entries: BTreeMap<(&'static str, &'static str), Entry>,
}

/// The sort key of a location: file, then byte offsets. Other locations sort last.
fn order(loc: &Location) -> (u8, &str, u32, u32) {
    match loc {
        Location::Span { file, start, end } => (0, file, *start, *end),
        Location::Object { .. } => (1, "", 0, 0),
    }
}

impl Fold {
    /// Records one use of `c` at `loc`. A supported row is not recorded.
    pub(crate) fn use_construct(&mut self, c: &'static Construct, loc: Location) {
        self.record(c, loc, false);
    }

    /// Records one use of `c` at `loc` where its value is needed. A value cannot be dropped,
    /// so the use is an error whatever the row says. A supported row is not recorded.
    pub(crate) fn use_forced(&mut self, c: &'static Construct, loc: Location) {
        self.record(c, loc, true);
    }

    fn record(&mut self, c: &'static Construct, loc: Location, forced: bool) {
        if c.support == Support::Supported {
            return;
        }
        self.entries
            .entry((c.context, c.name))
            .and_modify(|e| {
                e.count += 1;
                e.forced |= forced;
                if order(&loc) < order(&e.first) {
                    e.first = loc.clone();
                }
            })
            .or_insert(Entry {
                construct: c,
                first: loc,
                count: 1,
                forced,
            });
    }

    /// One diagnostic per (context, name), sorted by first location: a note (`RTL0301`) for
    /// an ignored construct, an error (`RTL0302`) for one that is not supported or whose value
    /// is needed. The payload
    /// is `{"count", "context", "construct", "note"}`.
    pub(crate) fn finish(self) -> Vec<Diagnostic> {
        let mut rows: Vec<Entry> = self.entries.into_values().collect();
        rows.sort_by(|a, b| order(&a.first).cmp(&order(&b.first)));
        rows.into_iter()
            .map(|e| {
                let c = e.construct;
                let d = if c.support == Support::Ignored && e.forced {
                    Diagnostic::error(
                        RTL0302,
                        format!(
                            "`{}` in `{}` is not supported where its value is needed ({}): {}",
                            c.name,
                            c.context,
                            times(e.count),
                            c.note
                        ),
                    )
                } else if c.support == Support::Error {
                    Diagnostic::error(
                        RTL0302,
                        format!(
                            "`{}` in `{}` is not supported ({}): {}",
                            c.name,
                            c.context,
                            times(e.count),
                            c.note
                        ),
                    )
                } else {
                    Diagnostic::note(RTL0301, ignored_message(c.name, c.context, e.count, c.note))
                };
                d.at(e.first).with_payload(serde_json::json!({
                    "count": e.count,
                    "context": c.context,
                    "construct": c.name,
                    "note": c.note,
                }))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Severity;

    use super::*;
    use crate::codes::{RTL0301, RTL0302};

    fn at(start: u32) -> Location {
        Location::Span {
            file: "a.sv".into(),
            start,
            end: start + 1,
        }
    }

    #[test]
    fn fold_skips_supported_rows() {
        let supported = crate::lookup("expression", "+").unwrap();
        assert_eq!(supported.support, sc_api::coverage::Support::Supported);
        let mut f = Fold::default();
        f.use_construct(supported, at(1));
        assert_eq!(f.finish(), Vec::new());
    }

    #[test]
    fn fold_counts_and_orders() {
        let ignored = crate::lookup("procedure", "initial").unwrap();
        let error = crate::lookup("expression", "===").unwrap();
        let mut f = Fold::default();
        f.use_construct(ignored, at(40));
        f.use_construct(error, at(10));
        f.use_construct(ignored, at(50));
        f.use_construct(ignored, at(60));
        let d = f.finish();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].code, RTL0302);
        assert_eq!(d[0].severity, Severity::Error);
        assert_eq!(
            d[0].message,
            format!(
                "`===` in `expression` is not supported (1 time): {}",
                error.note
            )
        );
        assert_eq!(d[0].locations, vec![at(10)]);
        assert_eq!(d[1].code, RTL0301);
        assert_eq!(d[1].severity, Severity::Note);
        assert_eq!(
            d[1].message,
            sc_api::coverage::ignored_message("initial", "procedure", 3, ignored.note)
        );
        assert_eq!(d[1].locations, vec![at(40)]);
        assert_eq!(d[1].payload["count"], 3);
        assert_eq!(d[1].payload["context"], "procedure");
        assert_eq!(d[1].payload["construct"], "initial");
        assert_eq!(d[1].payload["note"], ignored.note);
    }

    #[test]
    fn forced_use_of_an_ignored_row_is_an_error() {
        let ignored = crate::lookup("system", "$display").unwrap();
        assert_eq!(ignored.support, sc_api::coverage::Support::Ignored);
        let mut f = Fold::default();
        f.use_construct(ignored, at(30));
        f.use_forced(ignored, at(20));
        let d = f.finish();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code, RTL0302);
        assert_eq!(d[0].severity, Severity::Error);
        assert_eq!(
            d[0].message,
            format!(
                "`$display` in `system` is not supported where its value is needed (2 times): {}",
                ignored.note
            )
        );
        assert_eq!(d[0].locations, vec![at(20)]);
    }
}
