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

fn diagnostic(code: Code, msg: String) -> Diagnostic {
    match severity(&code) {
        Severity::Error => Diagnostic::error(code, msg),
        Severity::Warning => Diagnostic::warning(code, msg),
        Severity::Note => Diagnostic::note(code, msg),
    }
}

/// Collects diagnostics: pushed ones in order, repeated ones folded per `(code, key)`.
#[derive(Default)]
pub(crate) struct Ctx {
    diags: Vec<Diagnostic>,
    folded: Vec<Folded>,
    /// The scale advice of the Bookshelf conversions.
    pub(crate) scale_advice: sc_io::bookshelf::AdviceCache,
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

    /// Adds a diagnostic whose severity comes from the code's table, with one optional
    /// location.
    pub(crate) fn emit(&mut self, code: Code, msg: impl Into<String>, at: Option<Location>) {
        let mut d = diagnostic(code, msg.into());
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
            let msg = if f.count == 1 {
                f.msg
            } else {
                format!("{} ({} occurrences)", f.msg, f.count)
            };
            let mut d = diagnostic(f.code, msg);
            d.locations.extend(f.at);
            d.payload = serde_json::json!({ "count": f.count });
            out.push(d);
        }
        out
    }
}
