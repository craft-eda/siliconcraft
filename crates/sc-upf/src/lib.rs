//! The UPF reader for IEEE Std 1801-2018, without the database.
//!
//! [`read()`] runs UPF files as Tcl in the sandbox of `craft-tclcore`, with each UPF command a Tcl
//! command that records into a [`Model`]. The reader keeps the [`Scope`] (`set_scope`,
//! `load_upf -scope`), splits the file into top-level commands ([`split`]) so every record has
//! its file and line, and fails the read on any error, also on one the file caught.

#![allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "one function per UPF command reads its option table; the plural of a name is a list of it"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod cmd;
pub mod codes;
mod constructs;
pub mod expr;
mod find;
pub mod intent;
mod interp;
mod load;
pub mod model;
mod resolve;
pub mod scope;
pub mod split;
pub mod view;
mod write;

pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, WRITES};
pub use intent::{Intent, Place, Placed};
pub use interp::MAX_DIAGS;
pub use load::{FileError, Files, MAX_LOAD_DEPTH, ReadOpts, read};
pub use model::{CommandKind, Model, Recorded};
pub use resolve::{resolve, strategies_of};
pub use scope::Scope;
pub use view::{DesignView, EmptyView, LibAttr, Name, ObjectKind, ScopeId, SupplyPin, walk_scopes};
pub use write::{Unwritable, write};

/// The names of the commands the reader registers: the commands of the standard and the
/// commands of earlier UPF versions it refuses with a code of their own.
pub fn command_names() -> impl Iterator<Item = &'static str> {
    cmd::COMMANDS
        .iter()
        .map(|c| c.name)
        .filter(|n| *n != interp::RUN)
}
