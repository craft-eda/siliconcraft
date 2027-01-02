//! Folded notes and warnings of the LEF and DEF readers.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};

use crate::Span;
use crate::coverage::times;

/// Folded notes and warnings, one diagnostic per (code, context, name).
#[derive(Default)]
pub struct Folds {
    rows: BTreeMap<(String, String, String), Fold>,
}

struct Fold {
    code: Code,
    first: Span,
    count: u64,
    msg: String,
}

impl Folds {
    /// Records one occurrence of `(code, context, name)` at `span`.
    pub fn add(
        &mut self,
        code: Code,
        context: &str,
        name: &str,
        span: Span,
        msg: impl FnOnce() -> String,
    ) {
        let key = (
            code.as_str().to_owned(),
            context.to_owned(),
            name.to_owned(),
        );
        self.rows
            .entry(key)
            .and_modify(|f| f.count += 1)
            .or_insert_with(|| Fold {
                code,
                first: span,
                count: 1,
                msg: msg(),
            });
    }

    /// Adds the occurrences of `other`, folded from other text: counts add up, and the first
    /// occurrence is the one with the earlier span.
    pub fn absorb(&mut self, other: Folds) {
        for (key, f) in other.rows {
            match self.rows.entry(key) {
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(f);
                }
                std::collections::btree_map::Entry::Occupied(mut o) => {
                    let o = o.get_mut();
                    let count = o.count + f.count;
                    if (f.first.start, f.first.end) < (o.first.start, o.first.end) {
                        *o = f;
                    }
                    o.count = count;
                }
            }
        }
    }

    /// Emits one diagnostic per distinct `(code, context, name)`, ordered by first span.
    #[must_use]
    pub fn finish(self, file: &str) -> Vec<Diagnostic> {
        let mut rows: Vec<_> = self.rows.into_iter().collect();
        rows.sort_by_key(|(_, f)| (f.first.start, f.first.end));
        rows.into_iter()
            .map(|((_, context, name), f)| {
                let msg = format!("{} ({})", f.msg, times(f.count));
                Diagnostic::new(f.code, msg)
                    .at(f.first.loc(file))
                    .with_payload(serde_json::json!({
                        "count": f.count,
                        "context": context,
                        "construct": name,
                    }))
            })
            .collect()
    }
}
