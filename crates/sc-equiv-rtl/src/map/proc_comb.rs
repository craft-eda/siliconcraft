//! Combinational procedural blocks.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps a combinational `always_comb` or `always_latch` block into `bm`. Not written yet: always
/// `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the procedural rules exist.
pub fn map_block(_bm: &mut BodyMap<'_>, block: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(block, "a combinational procedural block"))
}
