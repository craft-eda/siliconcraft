//! Interfaces, modports and interface ports.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps an interface port, a modport or a virtual interface member into `bm`. Not written yet:
/// always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the interface rules exist.
pub fn map_member(_bm: &mut BodyMap<'_>, member: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(member, "an interface construct"))
}
