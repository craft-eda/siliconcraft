//! Unpacked arrays and instance arrays.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::SigId;

use crate::ast::Node;
use crate::codes::EQV0101;
use crate::map::expr::ExprCtx;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps an element read or a slice of an unpacked array, a `ElementSelect` or `RangeSelect`
/// whose value is an unpacked array. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the array rules exist.
pub fn map_select(_ctx: &mut ExprCtx<'_>, e: &Node) -> Result<SigId, Vec<Diagnostic>> {
    Err(vec![Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` on an unpacked array is not supported by the equivalence RTL mapping",
            e.context, e.kind
        ),
    )])
}
