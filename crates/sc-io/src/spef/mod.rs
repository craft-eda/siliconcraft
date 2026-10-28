//! A writer for SPEF parasitics (there is no reader, see `write`).

mod write;

pub use write::{
    SpefConn, SpefDir, SpefHeader, SpefNet, SpefNode, WRITTEN, write_spef, write_spef_string,
};

#[cfg(test)]
mod tests;
