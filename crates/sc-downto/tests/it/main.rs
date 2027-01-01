//! Integration tests of `sc-downto`: elaboration and the exchange through the linked `downto`
//! library.

mod clocked;
mod deep;
mod differential;
mod elaborate;
mod exchange;
mod generated;
mod machine;
mod meaning;
mod options;
mod render;
mod scaling;
#[path = "../../../sc-astli/tests/it/sim.rs"]
mod sim;
mod slice;
mod state;
mod unsupported;
mod word;
