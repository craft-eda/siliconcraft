//! Folds the constructs a run meets into one diagnostic per construct, and the unknown values
//! that reach a 2-state conversion into one note.

use std::collections::BTreeMap;

use craft_api::coverage::{Construct, Support, ignored_message, times};
use craft_api::diag::{Diagnostic, Location};

use crate::codes::{RTL0225, RTL0301, RTL0302, RTL0304};

/// The ignored rows that drop string-only logic: their note is `RTL0304`, not `RTL0301`.
const STRING_ONLY: &[(&str, &str)] = &[
    ("type", "string variable"),
    ("statement", "string assignment"),
    ("system", "string formatting"),
];

/// The uses of one kind: how many, and the earliest.
struct Slot {
    first: Location,
    count: u64,
}

impl Slot {
    fn add(slot: &mut Option<Slot>, loc: Location) {
        match slot {
            Some(s) => {
                s.count += 1;
                if order(&loc) < order(&s.first) {
                    s.first = loc;
                }
            }
            None => {
                *slot = Some(Slot {
                    first: loc,
                    count: 1,
                });
            }
        }
    }
}

struct Entry {
    construct: &'static Construct,
    /// Uses that are errors or notes by the row.
    plain: Option<Slot>,
    /// Uses of an ignored row that need the value, so they are errors.
    forced: Option<Slot>,
}

/// Counts the uses of constructs that are ignored or not supported.
#[derive(Default)]
pub(crate) struct Fold {
    entries: BTreeMap<(&'static str, &'static str), Entry>,
    /// Unknown values that reach a 2-state conversion (`RTL0225`).
    unknown: Option<Slot>,
    /// The largest sizes that the run met.
    peaks: Peaks,
    /// The ops built as their value instead of an op (`expr::fold_op`).
    folded: u64,
    /// The work counters that the Word IR of the run counts into.
    probes: craft_word::Probes,
}

/// The largest sizes that a lowering met, for measuring the limits of the frontend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Peaks {
    /// The most loop iterations that one procedure unrolled.
    pub iterations: u64,
    /// The most subroutine calls that one procedure inlined.
    pub calls: u64,
    /// The most result bits of one cycle of bitwise ops that bit splitting looked at.
    pub split_bits: u64,
}

/// The sort key of a location: file, then byte offsets. Other locations sort last.
fn order(loc: &Location) -> (u8, &str, u64, u64) {
    match loc {
        Location::Span { file, start, end } => (0, file, *start, *end),
        Location::Object { .. } => (1, "", 0, 0),
    }
}

/// The message of the note for `count` unknown values that reach a 2-state conversion.
fn unknown_message(count: u64) -> String {
    format!(
        "an unknown value reaches a 2-state conversion and is treated as don't care ({})",
        times(count)
    )
}

impl Fold {
    /// A run whose Word IR counts its work into `probes`.
    pub(crate) fn with_probes(probes: craft_word::Probes) -> Self {
        Self {
            probes,
            ..Self::default()
        }
    }

    /// The counters of the run.
    pub(crate) fn probes(&self) -> craft_word::Probes {
        self.probes.clone()
    }

    /// Records an op that was built as its value.
    pub(crate) fn note_folded(&mut self) {
        self.folded += 1;
    }

    /// The ops built as their value so far.
    pub(crate) fn folded(&self) -> u64 {
        self.folded
    }

    /// Records the iterations and calls of one procedure run.
    pub(crate) fn peak_run(&mut self, iterations: u64, calls: u64) {
        self.peaks.iterations = self.peaks.iterations.max(iterations);
        self.peaks.calls = self.peaks.calls.max(calls);
    }

    /// Records the result bits of one cycle of bitwise ops.
    pub(crate) fn peak_split(&mut self, bits: u64) {
        self.peaks.split_bits = self.peaks.split_bits.max(bits);
    }

    /// The largest sizes recorded so far.
    pub(crate) fn peaks(&self) -> Peaks {
        self.peaks
    }

    /// Records one use of `c` at `loc`. A supported row is not recorded.
    pub(crate) fn use_construct(&mut self, c: &'static Construct, loc: Location) {
        self.record(c, loc, false);
    }

    /// Records one use of `c` at `loc` where its value is needed. A value cannot be dropped,
    /// so the use is an error whatever the row says. A supported row is not recorded.
    pub(crate) fn use_forced(&mut self, c: &'static Construct, loc: Location) {
        self.record(c, loc, true);
    }

    /// Records one unknown value that reaches a 2-state conversion at `loc`.
    pub(crate) fn use_unknown_two_state(&mut self, loc: Location) {
        Slot::add(&mut self.unknown, loc);
    }

    fn record(&mut self, c: &'static Construct, loc: Location, forced: bool) {
        if c.support == Support::Supported {
            return;
        }
        let e = self.entries.entry((c.context, c.name)).or_insert(Entry {
            construct: c,
            plain: None,
            forced: None,
        });
        if forced && c.support == Support::Ignored {
            Slot::add(&mut e.forced, loc);
        } else {
            Slot::add(&mut e.plain, loc);
        }
    }

    /// The diagnostics, sorted by first location. Per (context, name): an error (`RTL0302`)
    /// for the uses of a row that is not supported, an error at the earliest use that needs
    /// the value of an ignored row, and a note (`RTL0301`) for the other uses of an ignored
    /// row. The payload is `{"count", "context", "construct", "note"}`. The unknown
    /// values that reach a 2-state conversion are one note (`RTL0225`) with the count in the
    /// payload and the earliest location.
    pub(crate) fn finish(self) -> Vec<Diagnostic> {
        let mut out: Vec<(Location, Diagnostic)> = Vec::new();
        for e in self.entries.into_values() {
            let c = e.construct;
            let payload = |count: u64| {
                serde_json::json!({
                    "count": count,
                    "context": c.context,
                    "construct": c.name,
                    "note": c.note,
                })
            };
            if let Some(Slot { first, count }) = e.forced {
                let d = Diagnostic::new(
                    RTL0302,
                    format!(
                        "`{}` in `{}` is not supported where its value is needed ({}): {}",
                        c.name,
                        c.context,
                        times(count),
                        c.note
                    ),
                );
                out.push((first.clone(), d.at(first).with_payload(payload(count))));
            }
            if let Some(Slot { first, count }) = e.plain {
                let d = if c.support == Support::Error {
                    Diagnostic::new(
                        RTL0302,
                        format!(
                            "`{}` in `{}` is not supported ({}): {}",
                            c.name,
                            c.context,
                            times(count),
                            c.note
                        ),
                    )
                } else {
                    let code = if STRING_ONLY.contains(&(c.context, c.name)) {
                        RTL0304
                    } else {
                        RTL0301
                    };
                    Diagnostic::new(code, ignored_message(c.name, c.context, count, c.note))
                };
                out.push((first.clone(), d.at(first).with_payload(payload(count))));
            }
        }
        if let Some(Slot { first, count }) = self.unknown {
            let d = Diagnostic::new(RTL0225, unknown_message(count))
                .at(first.clone())
                .with_payload(serde_json::json!({ "count": count }));
            out.push((first, d));
        }
        out.sort_by(|a, b| order(&a.0).cmp(&order(&b.0)));
        out.into_iter().map(|(_, d)| d).collect()
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::Severity;

    use super::*;
    use crate::codes::{RTL0301, RTL0302};

    fn at(start: u64) -> Location {
        Location::Span {
            file: "a.sv".into(),
            start,
            end: start + 1,
        }
    }

    #[test]
    fn fold_skips_supported_rows() {
        let supported = crate::lookup("expression", "+").unwrap();
        assert_eq!(supported.support, craft_api::coverage::Support::Supported);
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
        assert_eq!(d[0].code(), RTL0302);
        assert_eq!(d[0].severity(), Severity::Error);
        assert_eq!(
            d[0].message,
            format!(
                "`===` in `expression` is not supported (1 time): {}",
                error.note
            )
        );
        assert_eq!(d[0].locations, vec![at(10)]);
        assert_eq!(d[1].code(), RTL0301);
        assert_eq!(d[1].severity(), Severity::Note);
        assert_eq!(
            d[1].message,
            craft_api::coverage::ignored_message("initial", "procedure", 3, ignored.note)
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
        assert_eq!(ignored.support, craft_api::coverage::Support::Ignored);
        // A statement at 20 and a use that needs the value at 30: the statement stays a
        // note, the value is an error at its own place.
        let mut f = Fold::default();
        f.use_construct(ignored, at(20));
        f.use_forced(ignored, at(30));
        f.use_forced(ignored, at(40));
        let d = f.finish();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].code(), RTL0301);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(d[0].locations, vec![at(20)]);
        assert_eq!(d[0].payload["count"], 1);
        assert_eq!(d[1].code(), RTL0302);
        assert_eq!(d[1].severity(), Severity::Error);
        assert_eq!(
            d[1].message,
            format!(
                "`$display` in `system` is not supported where its value is needed (2 times): {}",
                ignored.note
            )
        );
        assert_eq!(d[1].locations, vec![at(30)]);
        assert_eq!(d[1].payload["count"], 2);
    }

    #[test]
    fn unknown_values_fold_into_one_note() {
        let ignored = crate::lookup("procedure", "initial").unwrap();
        let mut f = Fold::default();
        f.use_unknown_two_state(at(70));
        f.use_construct(ignored, at(40));
        f.use_unknown_two_state(at(20));
        f.use_unknown_two_state(at(90));
        let d = f.finish();
        assert_eq!(d.len(), 2);
        // Sorted by first location, like the construct notes.
        assert_eq!(d[0].code(), RTL0225);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(
            d[0].message,
            "an unknown value reaches a 2-state conversion and is treated as don't care (3 times)"
        );
        assert_eq!(d[0].locations, vec![at(20)]);
        assert_eq!(d[0].payload["count"], 3);
        assert_eq!(d[1].code(), RTL0301);
        // Without a use there is no note.
        assert_eq!(Fold::default().finish(), Vec::new());
    }

    #[test]
    fn forced_use_of_an_error_row_counts_with_the_others() {
        let error = crate::lookup("expression", "===").unwrap();
        let mut f = Fold::default();
        f.use_construct(error, at(50));
        f.use_forced(error, at(10));
        let d = f.finish();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(d[0].locations, vec![at(10)]);
    }
}
