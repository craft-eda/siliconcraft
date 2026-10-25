//! The diagnostic collector of a lib build.

use sc_api::diag::{Code, Diagnostic, Location, Severity};

use crate::codes::severity;

struct Folded {
    code: Code,
    key: String,
    msg: String,
    at: Option<Location>,
    count: u64,
}

/// Collects diagnostics: pushed ones in order, repeated ones folded per `(code, key)`.
#[derive(Default)]
pub(crate) struct Ctx {
    diags: Vec<Diagnostic>,
    folded: Vec<Folded>,
}

impl Ctx {
    /// A new, empty collector.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Adds a diagnostic.
    pub(crate) fn push(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    /// Adds an error with one optional location.
    pub(crate) fn error(&mut self, code: Code, msg: impl Into<String>, at: Option<Location>) {
        let mut d = Diagnostic::error(code, msg);
        d.locations.extend(at);
        self.push(d);
    }

    /// Counts one occurrence of `(code, key)`. The first call keeps `msg` and `at`.
    pub(crate) fn fold(&mut self, code: Code, key: &str, msg: &str, at: Option<Location>) {
        if let Some(f) = self
            .folded
            .iter_mut()
            .find(|f| f.code == code && f.key == key)
        {
            f.count += 1;
        } else {
            self.folded.push(Folded {
                code,
                key: key.to_owned(),
                msg: msg.to_owned(),
                at,
                count: 1,
            });
        }
    }

    /// Whether an error was pushed.
    pub(crate) fn has_errors(&self) -> bool {
        self.diags.iter().any(|d| d.severity == Severity::Error)
            || self
                .folded
                .iter()
                .any(|f| severity(&f.code) == Severity::Error)
    }

    /// The pushed diagnostics in order, then the folded ones in first-seen order.
    pub(crate) fn finish(self) -> Vec<Diagnostic> {
        let mut out = self.diags;
        for f in self.folded {
            let msg = format!("{} ({} times)", f.msg, f.count);
            let mut d = match severity(&f.code) {
                Severity::Error => Diagnostic::error(f.code, msg),
                Severity::Warning => Diagnostic::warning(f.code, msg),
                Severity::Note => Diagnostic::note(f.code, msg),
            };
            d.locations.extend(f.at);
            d.payload = serde_json::json!({ "count": f.count });
            out.push(d);
        }
        out
    }
}
