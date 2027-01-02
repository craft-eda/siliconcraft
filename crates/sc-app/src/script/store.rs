//! The step store of a script session: it keeps no checkpoint.

use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_db::Db;
use craft_db::checkpoint::CheckpointHash;

use crate::codes;
use crate::flow::StepPath;
use crate::store::{Loaded, StepStore};

/// A store that writes nothing: a script call does not save its output, so the calls of a
/// script run on the design in memory with no checkpoint between them. `checkpoint.save`
/// writes through a [`crate::store::CheckpointStore`] of its own.
#[derive(Debug, Default)]
pub(crate) struct ScriptStore;

impl StepStore for ScriptStore {
    fn save(
        &mut self,
        _step: &StepPath,
        _hash: CheckpointHash,
        _facts: FactSet,
        _db: &Db,
    ) -> Result<(), Diagnostic> {
        Ok(())
    }

    fn load(&self, step: &StepPath, _hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        Err(Diagnostic::new(
            codes::STORE_MISSING,
            format!(
                "no stored checkpoint for step `{}`: a flow script keeps none between its calls",
                step.as_str()
            ),
        )
        .with_step(Some(step.as_str().to_owned())))
    }
}
