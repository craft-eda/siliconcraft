//! The fold of repeated diagnostics in the display: within one step, the first three diagnostics
//! of each kind are drawn and the later ones are counted. The record keeps every diagnostic. No
//! terminal code here.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use sc_api::diag::{Diagnostic, Severity};

/// How many diagnostics of one kind a step shows in full. Later ones are counted in one
/// summary row. Errors are never folded.
pub const SHOWN_PER_KIND: usize = 3;

/// The most kinds a step tracks. A diagnostic of a further kind is drawn (and a flood of them
/// is bounded by the history cap), so the memory of the fold does not grow with the record.
const MAX_KINDS: usize = 1_000;

/// The kinds of one step.
#[derive(Debug, Default)]
pub(crate) struct Fold {
    /// The code, the slang name if the payload has one, and how many were seen, in the order
    /// of the first one.
    kinds: Vec<(String, Option<String>, u64)>,
    /// The place in `kinds` of each kind, by code and slang name.
    index: HashMap<(String, Option<String>), usize>,
}

impl Fold {
    /// Whether `d` is drawn in full. Counts it. An error is always drawn.
    pub(crate) fn admit(&mut self, d: &Diagnostic) -> bool {
        if d.severity() == Severity::Error {
            return true;
        }
        let code = d.code().as_str();
        let slang = d.payload.get("slang").and_then(serde_json::Value::as_str);
        let key = (code.to_owned(), slang.map(str::to_owned));
        let at = if let Some(&at) = self.index.get(&key) {
            at
        } else if self.kinds.len() < MAX_KINDS {
            self.kinds.push((key.0.clone(), key.1.clone(), 0));
            self.index.insert(key, self.kinds.len() - 1);
            self.kinds.len() - 1
        } else {
            return true;
        };
        self.kinds[at].2 += 1;
        self.kinds[at].2 <= SHOWN_PER_KIND as u64
    }

    /// The kinds with folded diagnostics: code, slang name and how many were not drawn, in the
    /// order of the first appearance.
    pub(crate) fn folded(&self) -> Vec<(String, Option<String>, u64)> {
        self.kinds
            .iter()
            .filter(|(_, _, n)| *n > SHOWN_PER_KIND as u64)
            .map(|(c, s, n)| (c.clone(), s.clone(), n - SHOWN_PER_KIND as u64))
            .collect()
    }
}

/// The most keys the run remembers. Past it a diagnostic is drawn as without the memory.
const MAX_SEEN: usize = 4_096;

/// The diagnostics already drawn in the run, by key: a diagnostic whose key a step before it
/// drew (or counted in its fold) is not drawn again. The record keeps it.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// The hash of the key and the hash of the step that first had it.
    keys: HashMap<u64, u64>,
    /// How many diagnostics were not drawn because of it.
    repeated: u64,
}

/// `text` with every run of digits, with the `.`, `,`, `-`, `\u{2212}` and spaces between its
/// digits and a sign in front, replaced by one `#`.
fn normalise(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        let sign = matches!(c[i], '-' | '\u{2212}') && digit(i + 1);
        if digit(i) || sign {
            i += 1;
            loop {
                while digit(i) {
                    i += 1;
                }
                if matches!(c.get(i), Some('.' | ',' | '-' | '\u{2212}' | ' ')) && digit(i + 1) {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push('#');
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

fn hash_of(parts: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    parts(&mut h);
    h.finish()
}

impl Seen {
    /// Whether `d`, raised in `step`, repeats one of an earlier step of the run. A warning or
    /// note is the same problem with the same code, the same places and the same text (a
    /// note: the same text with its numbers replaced). An error never repeats. Remembers `d`.
    pub(crate) fn repeats(&mut self, step: &str, d: &Diagnostic) -> bool {
        if d.severity() == Severity::Error {
            return false;
        }
        let key = hash_of(|h| {
            d.code().as_str().hash(h);
            serde_json::to_string(&d.locations)
                .unwrap_or_default()
                .hash(h);
            if d.severity() == Severity::Note {
                normalise(&d.message).hash(h);
            } else {
                d.message.hash(h);
            }
        });
        let step = hash_of(|h| step.hash(h));
        match self.keys.get(&key) {
            Some(&first) if first != step => {
                self.repeated += 1;
                true
            }
            Some(_) => false,
            None => {
                if self.keys.len() < MAX_SEEN {
                    self.keys.insert(key, step);
                }
                false
            }
        }
    }

    /// How many diagnostics were not drawn, once. Zero afterwards.
    pub(crate) fn take_repeated(&mut self) -> u64 {
        std::mem::take(&mut self.repeated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Code;
    use serde_json::json;

    fn warn(slang: Option<&str>) -> Diagnostic {
        let d = Diagnostic::new(Code::warning("RTL0402"), "w");
        match slang {
            Some(s) => d.with_payload(json!({ "slang": s })),
            None => d,
        }
    }

    #[test]
    fn the_first_three_of_each_kind_are_drawn_and_the_rest_counted_in_order() {
        let mut f = Fold::default();
        let e = Diagnostic::new(Code::error("RTL0001"), "e");
        let mut seq = vec![warn(Some("UnnamedGenerate")), warn(Some("CaseDefault"))];
        seq.extend((0..4).map(|_| warn(Some("UnnamedGenerate"))));
        seq.push(e.clone());
        seq.extend([warn(None), warn(None), e]);
        let drawn: Vec<bool> = seq.iter().map(|d| f.admit(d)).collect();
        assert_eq!(
            drawn,
            [true, true, true, true, false, false, true, true, true, true],
            "SHOWN_PER_KIND is {SHOWN_PER_KIND}"
        );
        assert_eq!(
            f.folded(),
            [("RTL0402".to_owned(), Some("UnnamedGenerate".to_owned()), 2)]
        );
    }

    #[test]
    fn five_of_a_kind_fold_two_and_two_of_a_kind_fold_none() {
        let mut f = Fold::default();
        let five: Vec<bool> = (0..5).map(|_| f.admit(&warn(Some("A")))).collect();
        assert_eq!(five, [true, true, true, false, false]);
        let two: Vec<bool> = (0..2).map(|_| f.admit(&warn(Some("B")))).collect();
        assert_eq!(two, [true, true]);
        assert_eq!(
            f.folded(),
            [("RTL0402".to_owned(), Some("A".to_owned()), 2)]
        );
    }

    #[test]
    fn numbers_with_their_separators_become_one_placeholder() {
        assert_eq!(normalise("a 1.5 ns, 12 345 pins"), "a # ns, # pins");
        assert_eq!(normalise("x -3 and \u{2212}4,5 e"), "x # and # e");
        assert_eq!(normalise("TIM0304 at 7."), "TIM# at #.");
        assert_eq!(normalise("a - b, c"), "a - b, c");
    }

    #[test]
    fn seen_keeps_a_bounded_number_of_keys_and_counts_repeats() {
        let note = |m: &str| Diagnostic::new(Code::note("TIM0207"), m);
        let warn_text = |m: &str| Diagnostic::new(Code::warning("TIM0110"), m);
        let mut s = Seen::default();
        assert!(!s.repeats("a", &note("x")));
        assert!(!s.repeats("a", &note("x")), "the same step is the fold's");
        assert!(s.repeats("b", &note("x")));
        for i in 0..2 * MAX_SEEN {
            // A warning keeps its digits in the key.
            s.repeats("a", &warn_text(&format!("m{i}")));
        }
        assert_eq!(s.keys.len(), MAX_SEEN);
        assert_eq!(s.take_repeated(), 1);
        assert_eq!(s.take_repeated(), 0);
    }
}
