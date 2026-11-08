//! The mapping rules from the typed AST into the equivalence model, one module per area.
//! Each module lists the slang kinds it maps in `SUPPORTED`.

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::CellLib;
use sc_equiv_model::facts::Facts;
use sc_equiv_model::ir::Model;
use sc_equiv_model::rules::Rules;

use crate::ast::Ast;

pub mod array;
pub mod cells;
pub mod constant;
pub mod expr;
pub mod facts;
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
/// `EQV0113`, `EQV0141` and the codes of the expression rules); when every body maps, the
/// `EQV0114` of each two-state conversion whose operand a source that the model does not
/// carry can reach, in the order the bodies were mapped. The conversions that only modelled
/// sources reach are in `Model::x_obligations` of the result; a caller without a search calls
/// `Model::refuse_open`.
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
    map_with(ast, top, cells, rules, &MapOptions::default())
}

/// Limits of the mapping that the caller sets. The equivalence crates cannot read the knobs of
/// the application, so the caller passes the value it wants here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MapOptions {
    /// The most loop iterations one procedural block unrolls, the iterations of nested loops
    /// included; one more is `EQV0127`. Default [`proc_loop::UNROLL_CAP`].
    pub unroll_cap: u32,
    /// The threads of the x reachability that proves the deferred two-state conversions
    /// (`sc_equiv_model::xreach`); the result does not depend on it. Default 1.
    pub threads: usize,
}

impl Default for MapOptions {
    fn default() -> MapOptions {
        MapOptions {
            unroll_cap: proc_loop::UNROLL_CAP,
            threads: 1,
        }
    }
}

/// As [`map`], with the limits `opts`.
///
/// # Errors
///
/// As [`map`], and `EQV0127` for a block that unrolls more than `opts.unroll_cap` iterations.
pub fn map_with(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: &Rules,
    opts: &MapOptions,
) -> Result<Model, Vec<Diagnostic>> {
    hier::map_design(ast, top, cells, *rules, *opts).map(|(model, _, _)| model)
}

/// As [`map_with`], and the notes of the mapping too: the blocks, assertions, delays and system
/// tasks it ignored (`EQV0128`, `EQV0129`, `EQV0130`, `EQV0136`), one note for each construct, in
/// the order of the bodies and of the source.
///
/// # Errors
///
/// As [`map_with`].
pub fn map_noted(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: &Rules,
    opts: &MapOptions,
) -> Result<(Model, Vec<Diagnostic>), Vec<Diagnostic>> {
    hier::map_design(ast, top, cells, *rules, *opts).map(|(model, notes, _)| (model, notes))
}

/// As [`map_noted`], and the facts read off the source for the search
/// ([`facts`], `sc_equiv_model::facts`): proposals, never rules of the model.
///
/// # Errors
///
/// As [`map_with`].
pub fn map_proposing(
    ast: &Ast,
    top: &str,
    cells: Option<&CellLib>,
    rules: &Rules,
    opts: &MapOptions,
) -> Result<(Model, Vec<Diagnostic>, Facts), Vec<Diagnostic>> {
    hier::map_design(ast, top, cells, *rules, *opts)
}
