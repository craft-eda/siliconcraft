//! The SAIF reader and model, without the database.
//!
//! [`read()`] reads a backward, library forward or RTL forward SAIF file (IEEE Std 1801-2018,
//! Annex I) into a [`Saif`]. [`names`] gives the full hierarchical name of every entry in the
//! file form and a normalised form, and the bus bit of a name. [`Saif::stats`] counts what the
//! file holds, by construct.

pub mod codes;
mod constructs;
pub mod fuzz;
pub mod model;
pub mod names;
mod read;
mod stats;

pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS};
pub use model::{
    Activity, Attr, Body, CondDirective, CondDirectiveDefault, CondDirectiveItem, CondItem,
    CondToggles, Content, DefaultItem, Edge, Expr, Header, Instance, Kind, Library, Mapping,
    Module, Net, PathDep, PathDirective, PathItem, Port, PortDecl, PortDirective, RtlInstance,
    Saif, StateTiming, TimeUnit, Timescale, TimingDirective, TimingItem, Toggle,
};
pub use names::{BusBit, Entry, EntryKind};
pub use read::{MAX_ERRORS, MAX_EXPR_DEPTH, MAX_INSTANCE_DEPTH, read};
pub use stats::Stats;
