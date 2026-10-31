//! The mapping rules from the typed AST into the equivalence model, one module per area.
//! Each module lists the slang kinds it maps in `SUPPORTED`.

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::CellLib;
use sc_equiv_model::ir::Model;
use sc_equiv_model::rules::Rules;

use crate::ast::Ast;

pub mod array;
pub mod cells;
pub mod constant;
pub mod expr;
pub mod hier;
pub mod iface;
pub mod init;
pub mod proc_comb;
pub mod proc_ff;
pub mod proc_loop;
pub mod stream;
pub mod subprog;
pub mod tristate;

/// Maps the design below the top instance `top` of `ast` into a model: one model module for each
/// distinct elaborated body, ports, continuous assignments, instances and references to the
/// generate and block scopes of the same body. See [`hier`].
///
/// `cells` is the library data for instances of modules the compilation does not define, and
/// `rules` carries the mapping-level rule set.
///
/// # Errors
///
/// The diagnostics of the first body that cannot be mapped (`EQV0101`, `EQV0111`, `EQV0112`,
/// `EQV0113`, `EQV0141` and the codes of the expression rules).
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature of the entry is fixed"
)]
pub fn map(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: &Rules,
) -> Result<Model, Vec<Diagnostic>> {
    hier::map_design(ast, top, cells, *rules)
}
