//! The SPEF model, reader and writer, without the database.
//!
//! [`Spef`] holds a header and the parasitics of the nets in fF, kOhm and um;
//! [`write_spef_string`] and [`write_spef`] write them as SPEF. See [`mod@write`] for the
//! provenance of the syntax and the rules for names and numbers.

pub mod codes;
mod constructs;
pub mod fuzz;
pub mod model;
mod read;
pub mod write;

pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, WRITES};
pub use model::{Spef, SpefCap, SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, SpefPartner};
pub use read::{MAX_ERRORS, ReadEach, SpefText, read, read_each};
pub use write::{NetWriter, WRITTEN, write_spef, write_spef_string};
