//! Initial values, `initial` and `final` blocks.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps an `initial` or `final` block into `bm`. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the initial value rules exist.
pub fn map_block(_bm: &mut BodyMap<'_>, block: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(block, "an initial or final block"))
}

/// Maps the initial value of a variable declaration into `bm`. Not written yet: always
/// `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the initial value rules exist.
pub fn map_variable_init(_bm: &mut BodyMap<'_>, var: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(var, "the initial value of a variable"))
}
