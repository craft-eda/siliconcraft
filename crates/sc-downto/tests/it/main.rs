//! Integration tests of `sc-downto`: elaboration and the exchange through the linked `downto`
//! library.

mod cells;
mod deep;
mod differential;
mod elaborate;
mod exchange;
mod flat;
mod generated;
mod generics;
mod hierarchy;
mod instances;
#[path = "../../../sc-astli/tests/it/libs.rs"]
mod libs;
mod meaning;
mod options;
mod render;
mod scaling;
#[path = "../../../sc-astli/tests/it/sim.rs"]
mod sim;
mod unsupported;
mod word;
