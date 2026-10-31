//! Functions and tasks.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps a subroutine declared in the body into `bm`. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the subroutine rules exist.
pub fn map_subroutine(_bm: &mut BodyMap<'_>, sub: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(sub, "a function or task"))
}
