//! Three-state drivers.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps an `inout` port into `bm`. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the three-state rules exist.
pub fn map_inout_port(_bm: &mut BodyMap<'_>, port: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(port, "an inout port"))
}
