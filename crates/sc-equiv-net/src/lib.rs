//! The implementation side of the netlist sign-off: a gate-level Verilog netlist, read by
//! `sc_io::verilog::read` into its parse model, mapped onto the equivalence model.
//!
//! The mapping is this crate's own code (the loader of `sc-io` joins nets and ties constants
//! by its own rules and is not used). The rules are on the design page `Netlist mapping` of
//! the equivalence check; the entry points are [`map_netlist`] and [`map_netlist_with`].

pub mod codes;
pub mod deps;
mod map;

pub use deps::CellDeps;
pub use map::{map_netlist, map_netlist_with};
