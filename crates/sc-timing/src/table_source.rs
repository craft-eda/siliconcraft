//! The source of the wire estimate from the extraction tables for `timing.wire = table`.
//!
//! The estimate needs the design, its placement and a global route (stored or made by the
//! pattern router), which a layer below the timer cannot build. The command that runs sets a
//! [`TableSources`] on its job (`Job::set_source`); the timer builders read it where they take
//! the knobs, so one function (`Timer::new_scoped_packed`) serves every caller and a caller
//! with an estimator of its own keeps the table it has.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::Snapshot;
use craft_kernel::Job;

use crate::knobs::TimingKnobs;
use crate::para::TableWire;

/// What builds the table of a design.
pub trait TableSource: Send + Sync {
    /// The table of the committed placement of `snap` under the knobs `timing.table_*`.
    ///
    /// # Errors
    /// A diagnostic that says why there is none: no tables in the library, no grid inputs, a
    /// router error.
    fn table(
        &self,
        snap: &Snapshot,
        knobs: &TimingKnobs,
        job: &Job,
    ) -> Result<Arc<TableWire>, Diagnostic>;
}

/// The value that a job carries (`Job::set_source`): a type of its own so that the job can hand
/// it back by type.
#[derive(Clone)]
pub struct TableSources(pub Arc<dyn TableSource>);

impl std::fmt::Debug for TableSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TableSources")
    }
}

/// The table for `timing.wire = table`, given to the estimator `para` when it has none: the one
/// place a timer takes it. A design with a cell that has no place is left to `TIM0404` of the
/// build.
///
/// # Errors
/// `TIM0460` when the job has no source; the source's own diagnostic.
pub(crate) fn attach(
    snap: &Snapshot,
    para: &mut crate::para::Estimator,
    knobs: &TimingKnobs,
    placed: bool,
    job: &Job,
) -> Result<(), Diagnostic> {
    if para.table().is_some() || !placed {
        return Ok(());
    }
    let src = job.source::<TableSources>().ok_or_else(|| {
        Diagnostic::new(
            crate::codes::TABLE_NO_SOURCE,
            "`timing.wire = table` and the command gives the timer no source of the tables",
        )
    })?;
    para.set_table(Some(src.0.table(snap, knobs, job)?));
    Ok(())
}
