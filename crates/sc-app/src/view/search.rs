//! Case-sensitive substring search over instance and net names and unique paths.

use super::{ViewCatalog, properties::ViewOutput, selection};
use sc_kernel::Job;
use sc_view::{
    error::ViewError,
    limits::Limits,
    request::SearchQuery,
    response::{QueryResult, SelectionObject},
};

/// Search live instances, then live nets, in creation order.
///
/// # Errors
/// Rejects stale leases, invalid cursors, and exhausted work, string or byte limits.
pub fn query(
    catalog: &ViewCatalog,
    q: &SearchQuery,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<Vec<SelectionObject>>>, ViewError> {
    selection::query(catalog, selection::Request::Search(q), limits, job)
}
