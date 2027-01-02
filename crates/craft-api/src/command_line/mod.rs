//! Pure command-line parsing, enabled by the optional `command_line` feature.
//!
//! This module has no registry, context, executor, terminal or filesystem dependency.
//! First classify a line against borrowed admitted IDs with [`prepare_line`], then resolve
//! only that command's descriptor and schema. Builders own their clap strings and parsers;
//! the schema, tree and JSON scratch remain caller-owned and are not an allocation bound.
//! The resulting [`Line`] owns its values. No schema defaults are inserted.

mod lex;
mod line;
mod schema;

pub use lex::{Lexed, Word, lex, quote};
pub use line::{
    BUILTINS, Line, LineError, PreparedLine, find_command, parse_registry_line, prepare_line,
};
pub use schema::{
    STATUS_NOTICE, command_root, params_from_matches, registry_branch, registry_leaf, registry_path,
};

/// Borrowed metadata for one resolved command. Builders retain none of these borrows.
#[derive(Clone, Copy)]
pub struct CommandDescriptor<'a> {
    pub id: &'a str,
    pub summary: &'a str,
    pub description: &'a str,
    pub params_schema: &'a serde_json::Value,
    pub inputs: &'a [&'a str],
    pub outputs: &'a [&'a str],
}
