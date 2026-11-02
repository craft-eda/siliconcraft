//! Streaming concatenation mapping.

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::SigId;

use crate::ast::Node;
use crate::codes::EQV0101;
use crate::map::expr::ExprCtx;

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
/// Filled by the mapping task.
pub const SUPPORTED: &[Construct] = &[];

/// Maps a streaming concatenation. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the streaming rules exist.
pub fn map_stream(_ctx: &mut ExprCtx<'_>, e: &Node) -> Result<SigId, Vec<Diagnostic>> {
    Err(vec![Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping",
            e.context, e.kind
        ),
    )])
}

/// Maps a streaming concatenation as an assignment target. Not written yet: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`, until the streaming rules exist.
pub fn stream_target(
    _ctx: &mut ExprCtx<'_>,
    e: &Node,
) -> Result<crate::map::proc_comb::Target, Vec<Diagnostic>> {
    Err(vec![Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping",
            e.context, e.kind
        ),
    )])
}
