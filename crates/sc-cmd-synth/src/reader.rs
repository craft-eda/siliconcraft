//! What the paths of `elaborate` with a reader in this process have in common: the form of the
//! diagnostics and the end of the run.

use std::collections::BTreeMap;
use std::ops::Range;

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_frontend::lower::Lowered;
use sc_kernel::{Ctx, Job, fail};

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
/// of uses.
pub(super) fn folded(diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let key = |d: &Diagnostic| {
        (d.severity() == Severity::Note).then(|| {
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
    for mut diag in diags {
        if let Some(key) = key(&diag) {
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
