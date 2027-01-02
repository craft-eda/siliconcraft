//! The diagnostic collector of a lib build.

use craft_api::diag::{Code, Diagnostic, Location, Severity};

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
    /// The include files of the Liberty files read, by the path of the main file.
    sources: Vec<(String, Vec<craft_liberty::Include>)>,
}

impl Ctx {
    /// A new, empty collector.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Records the include files of the Liberty file `main`. A span of the model that lies in
    /// an included file is given as a span of `main` (`craft_liberty::Library::includes`); `finish`
    /// moves it to the included file and its own offsets.
    pub(crate) fn sources(&mut self, main: &str, includes: &[craft_liberty::Include]) {
        if !includes.is_empty() {
            self.sources.push((main.to_owned(), includes.to_vec()));
        }
    }

    /// The location with a span of an included file moved into that file.
    fn resolve(&self, loc: &mut Location) {
        let Location::Span { file, start, end } = loc else {
            return;
        };
        let Some((_, includes)) = self.sources.iter().find(|(m, _)| m == file) else {
            return;
        };
        let span = craft_format::Span {
            start: *start,
            end: *end,
        };
        if let Some((inc, local)) = craft_liberty::locate(includes, span) {
            *loc = local.loc(&inc.path);
        }
    }

    /// Adds a diagnostic.
    pub(crate) fn push(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    /// Adds a diagnostic whose severity comes from the code's table, with one optional
    /// location.
    pub(crate) fn emit(&mut self, code: Code, msg: impl Into<String>, at: Option<Location>) {
        let mut d = Diagnostic::new(code, msg.into());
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
        self.diags.iter().any(|d| d.severity() == Severity::Error)
            || self
                .folded
                .iter()
                .any(|f| f.code.severity() == Some(Severity::Error))
    }

    /// The pushed diagnostics in order, then the folded ones in first-seen order.
    pub(crate) fn finish(mut self) -> Vec<Diagnostic> {
        let mut out = std::mem::take(&mut self.diags);
        let folded = std::mem::take(&mut self.folded);
        for f in folded {
            let msg = if f.count == 1 {
                f.msg
            } else {
                format!("{} ({} occurrences)", f.msg, f.count)
            };
            let mut d = Diagnostic::new(f.code, msg);
            d.locations.extend(f.at);
            d.payload = serde_json::json!({ "count": f.count });
            out.push(d);
        }
        for d in &mut out {
            for l in &mut d.locations {
                self.resolve(l);
            }
        }
        out
    }
}
