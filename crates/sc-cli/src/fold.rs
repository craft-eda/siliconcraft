//! The fold of repeated diagnostics in the display: within one step, the first three diagnostics
//! of each kind are drawn and the later ones are counted. The record keeps every diagnostic. No
//! terminal code here.

use std::collections::HashMap;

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
}
