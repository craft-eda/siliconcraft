//! The flatten of the design as one step: every instance of a module that is no block is
//! expanded into the top module. `design.flatten` calls it.
//!
//! Power intent: the step keeps it. The hook of the record follows the instance paths, and the
//! step refuses (before it commits) a change that would lose names.
//!
//! Cost: the walks to the sinks behind the pins of the kept scopes run on all threads; the
//! rest is one serial transaction in proportion to the rows moved.

use craft_api::diag::Diagnostic;
use craft_db::{Db, Flattened};
use craft_kernel::Env;

/// Flattens the design of `db` and commits it with the label `design.flatten`. A design with
/// nothing to expand is not changed and commits nothing. The notes of the hooks and the note
/// of the nets that a boundary joined (`DB0033`) go to `env`.
///
/// # Errors
/// The diagnostic of the flatten (`DB0023`, `DB0047`, ...) or of the power intent check; the
/// design is as it was.
pub fn flatten_design(db: &mut Db, env: &mut Env) -> Result<Flattened, Diagnostic> {
    let before = db.snapshot();
    let mut t = db.begin();
    let f = craft_db::flatten_with(&mut t, &craft_core::work::Probe::off(), &|n, walk| {
        craft_kernel::map_range(n, walk)
    })
    .map_err(Diagnostic::from)?;
    if f.scopes > 0 {
        sc_power_intent::check_change(&before.design, t.design())?;
        for n in t.commit("design.flatten").notes {
            env.emit(n);
        }
    }
    if !f.merged.is_empty() {
        env.emit(craft_db::merged_note(&f.merged));
    }
    Ok(f)
}
