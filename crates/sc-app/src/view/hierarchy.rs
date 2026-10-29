//! Bounded hierarchy over real table identities.

use super::{ViewCatalog, properties::ViewOutput, selection};
use sc_kernel::Job;
use sc_view::{
    error::ViewError,
    limits::Limits,
    request::HierarchyQuery,
    response::{QueryResult, SelectionObject},
};

/// List the top module, or the live child instances of a module or module instance.
///
/// # Errors
/// Rejects stale leases, invalid parents or cursors, absent top, and exhausted resources.
pub fn query(
    catalog: &ViewCatalog,
    q: &HierarchyQuery,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<Vec<SelectionObject>>>, ViewError> {
    selection::query(catalog, selection::Request::Hierarchy(q), limits, job)
}
