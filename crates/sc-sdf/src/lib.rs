//! The Standard Delay Format: the model of a file and its writer, without the database.
//!
//! [`model::Sdf`] holds the header, the cells, the delays and the timing checks of an SDF 3.0
//! file (IEEE Std 1497-2001); [`write()`] writes it. See [`mod@write`] for the constructs written
//! and their clauses. The parser of the written subset is behind the feature `testing`.

pub mod codes;
pub mod model;
mod num;
#[cfg(feature = "testing")]
pub mod testing;
pub mod write;

pub use model::{
    Cell, CheckKind, Divider, Edge, Entry, Header, Instance, PortSpec, PortTchk, RValue,
    ScaleNumber, ScaleUnit, Sdf, TimeScale, TimingCheck,
};
pub use write::{
    WriteError, Writer, check, check_condition_ok, escape_name, path_condition_ok, write,
};
