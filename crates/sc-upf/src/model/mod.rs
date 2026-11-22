//! The file-level model: every command the file ran, in order, with its place.
//!
//! A command is recorded when it has checked everything and cannot fail any more (atomic).
//! The model has no knowledge of the design beyond the scope a command ran in. The families of
//! commands add their kinds to [`CommandKind`] as they are read.

use std::path::PathBuf;

use sc_core::hier_name::HierPath;

/// What the file recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    /// The files that ran, in the order they were first opened; [`Recorded::file`] indexes it.
    pub files: Vec<PathBuf>,
    /// The commands, in the order they ran.
    pub commands: Vec<Recorded>,
}

/// One command that ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    /// The index into [`Model::files`] of the file whose top-level command ran it.
    pub file: u32,
    /// The line of that top-level command (from 1); a command run by a procedure or a loop
    /// carries the line of the top-level command that ran it.
    pub line: u32,
    /// The current scope when the command ran, from the top of the design.
    pub scope: HierPath,
    /// The command.
    pub kind: CommandKind,
}

/// The commands of the model.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one record per command, not in a hot path"
)]
pub enum CommandKind {
    /// `upf_version` with an argument (6.58): the version the following commands are for.
    UpfVersion {
        /// The version as written.
        version: String,
    },
    /// `set_design_top` (6.42): the module the file was written for.
    SetDesignTop {
        /// The module name.
        module: String,
    },
    /// `set_scope` (6.52).
    SetScope {
        /// The new current scope, from the top of the design.
        to: HierPath,
    },
    /// `load_upf` (6.33).
    LoadUpf {
        /// The index into [`Model::files`] of the loaded file.
        file: u32,
        /// The instances of `-scope`, from the top of the design; empty without `-scope`.
        scopes: Vec<HierPath>,
        /// The `-parameters` as `(name, value)`.
        parameters: Vec<(String, String)>,
    },
}
