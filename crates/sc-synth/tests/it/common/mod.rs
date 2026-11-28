//! Helpers shared by the integration tests.
#![allow(
    clippy::many_single_char_names,
    reason = "short names for nodes and cells in the netlist simulation, as in the tests that use it"
)]

pub mod fixture;
pub mod netlist_sim;
pub mod word_oracle;
