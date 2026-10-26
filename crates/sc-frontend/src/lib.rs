//! The RTL frontend: `SystemVerilog` to the Word IR.
//!
//! This crate owns the `rtl` checkpoint extension, the slang exchange, the construct table
//! and the lowering to the Word IR. Its diagnostic codes use the prefix `RTL`, listed in
//! [`CODES`].

pub mod codes;

pub use codes::CODES;
