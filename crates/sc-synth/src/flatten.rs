//! The flatten of the design as one step: every instance of a module that is no block is
//! expanded into the top module. `design.flatten` and the stage `expand` of `synthesize` call
//! it, so the two do the same work.
//!
//! Power intent: the step keeps it. The hook of the record follows the instance paths, and the
//! step refuses (before it commits) a change that would lose names.
//!
//! Cost: the walks to the sinks behind the pins of the kept scopes run on all threads; the
//! rest is one serial transaction in proportion to the rows moved.

use sc_api::diag::Diagnostic;
use sc_db::{Db, Flattened};
use sc_kernel::Env;

/// Flattens the design of `db` and commits it with the label `design.flatten`. A design with
/// nothing to expand is not changed and commits nothing. The notes of the hooks and the note
/// of the nets that a boundary joined (`DB0033`) go to `env`. A design that the stage `lower` copied
/// with `hier.mode = shared` is recorded in `Tops` as expanded in the same commit whenever the
/// flatten expanded something (`CopyMode::Expanded`), so one undo takes both back and
/// `synth.check` copies the golden side the way the netlist is now.
///
/// # Errors
/// The diagnostic of the flatten (`DB0023`, `DB0024`, ...) or of the power intent check; the
/// design is as it was.
pub fn flatten_design(db: &mut Db, env: &mut Env) -> Result<Flattened, Diagnostic> {
    let before = db.snapshot();
    let mut t = db.begin();
    let f = sc_db::flatten_with(&mut t, &sc_core::work::Probe::off(), &|n, walk| {
        sc_kernel::map_range(n, walk)
    })
    .map_err(Diagnostic::from)?;
    if f.scopes > 0 {
        if let Some(tops) = t
            .design()
            .ext::<crate::Tops>(&crate::TOPS)
            .filter(|tops| tops.copied() == Some(crate::CopyMode::Shared))
        {
            let marked = tops.with_copied(crate::CopyMode::Expanded);
            t.set_extension(std::sync::Arc::new(marked))
                .map_err(Diagnostic::from)?;
        }
        sc_power_intent::check_change(&before.design, t.design())?;
        for n in t.commit("design.flatten").notes {
            env.emit(n);
        }
    }
    if !f.merged.is_empty() {
        env.emit(sc_db::merged_note(&f.merged));
    }
    Ok(f)
}
