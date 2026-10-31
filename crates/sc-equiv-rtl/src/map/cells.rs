//! Library cell instances.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::CellLib;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps an instance of a module the compilation does not define (an `UninstantiatedDef`) into
/// `bm`, as an instance of a library cell. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the cell rules exist.
pub fn map_cell_inst(
    _bm: &mut BodyMap<'_>,
    inst: &Node,
    _cells: Option<&CellLib>,
) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(inst, "an instance of a library cell"))
}
