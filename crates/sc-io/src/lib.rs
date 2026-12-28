//! Loaders and writers for external formats that map into the database: the Verilog, DEF,
//! Bookshelf and GDS loaders and writers, plus the SDC database mapper and netlist port helper.
//!
//! The format parsers live in database-free layer-1 crates (`sc-blif`, `sc-bookshelf`, `sc-def`,
//! `sc-gds`, `sc-lef`, `sc-liberty`, `sc-routefmt`, `sc-sdc`, `sc-spef`, `sc-verilog`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod bookshelf;
pub mod codes;
pub mod def;
pub mod gds;
pub mod gzip;
pub mod sdc;
pub mod verilog;

// Crate-private aliases keep the `crate::` paths of the loaders and writers valid.
pub(crate) use sc_format::{Span, coverage, folds};
pub(crate) use sc_text::glob;

pub use codes::CODES;
