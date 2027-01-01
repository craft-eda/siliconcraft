//! Integration tests of `sc-downto`: elaboration and the exchange through the linked `downto`
//! library.

mod deep;
mod differential;
mod elaborate;
mod exchange;
mod generated;
mod meaning;
mod options;
mod render;
mod scaling;
#[path = "../../../sc-astli/tests/it/sim.rs"]
mod sim;
mod unsupported;
mod word;
