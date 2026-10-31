//! Loops of procedural code.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps a loop statement into `bm`. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the loop rules exist.
pub fn map_loop(_bm: &mut BodyMap<'_>, stmt: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(stmt, "a loop"))
}
