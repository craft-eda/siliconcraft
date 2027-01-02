//! What the paths of `elaborate` with a reader in this process have in common: the form of the
//! diagnostics and the end of the run.

use std::collections::BTreeMap;
use std::ops::Range;

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_frontend::lower::Lowered;
use craft_kernel::{Ctx, Job, fail};

use super::elaborate::{Elaborated, finish_word};

/// Finishes a run with what a reader gives: the Word IR for the passes, or the reasons that there
/// is none, which leave the design as it is. `bundle` is the recorded request.
pub(super) fn finish(
    ctx: &mut Ctx,
    read: Result<Lowered, Vec<Diagnostic>>,
    bundle: &[u8],
    job: &Job,
) -> Result<Elaborated, Diagnostic> {
    match read {
        Ok(lowered) => finish_word(ctx, lowered, bundle, &|| job.check()),
        Err(diags) => Err(fail(ctx, diags, "elaborating")),
    }
}

/// The diagnostics `diags` in their order, with equal notes as one: the first one, with the number
/// of uses. One with a true beside it is of the object at its place and stays alone.
pub(super) fn folded(diags: Vec<(Diagnostic, bool)>) -> Vec<Diagnostic> {
    let key = |(d, is_of_object): &(Diagnostic, bool)| {
        (d.severity() == Severity::Note && !is_of_object).then(|| {
            (
                d.code().as_str().to_owned(),
                d.payload.to_string(),
                d.message.clone(),
            )
        })
    };
    let mut uses: BTreeMap<_, usize> = BTreeMap::new();
    for key in diags.iter().filter_map(key) {
        *uses.entry(key).or_default() += 1;
    }
    let mut out = Vec::new();
    for of in diags {
        let key = key(&of);
        let (mut diag, _) = of;
        if let Some(key) = key {
            match uses.remove(&key) {
                Some(1) => {}
                Some(n) => diag.message = format!("{} ({n} uses)", diag.message),
                // A later use of a message that is out.
                None => continue,
            }
        }
        out.push(diag);
    }
    out
}

/// The `bytes` of the source `path`.
pub(super) fn span(path: impl Into<String>, bytes: Range<usize>) -> Location {
    Location::Span {
        file: path.into(),
        start: bytes.start as u64,
        end: bytes.end as u64,
    }
}

#[cfg(test)]
mod tests {
    use craft_api::knob::Knobs as _;
    use craft_db::Db;
    use craft_frontend::lower::Peaks;
    use craft_word::{WordIr, WordKnobs};

    use super::*;

    /// A cancel that comes while the reader runs is seen after it.
    #[test]
    fn a_cancel_during_the_reading_commits_nothing() {
        let mut c = Ctx::new(Db::new());
        for d in WordKnobs::defs() {
            c.env.knobs.insert(d.name, d.default);
        }
        let mut ir = WordIr::new();
        let top = ir.add_module("top").unwrap();
        let lowered = Lowered {
            ir,
            tops: vec![top],
            parameter_sets: Vec::new(),
            diags: Vec::new(),
            peaks: Peaks::default(),
        };
        let job = Job::new(None);
        job.cancel();
        let error = finish(&mut c, Ok(lowered), b"request", &job).unwrap_err();
        assert_eq!(error.code().as_str(), "KRN0003");
        assert!(c.db.undo().is_err(), "the cancelled run has a commit");
    }
}
