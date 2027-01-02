//! Integration tests of `sc-downto`: elaboration and the exchange through the linked `downto`
//! library.

mod cells;
mod clocked;
mod deep;
mod differential;
mod elaborate;
mod exchange;
mod generated;
mod generics;
mod hierarchy;
mod instances;
#[path = "../../../sc-astli/tests/it/libs.rs"]
mod libs;
mod machine;
mod meaning;
mod options;
mod render;
mod scaling;
mod sequential;
#[path = "../../../sc-astli/tests/it/sim.rs"]
mod sim;
mod slice;
mod state;
mod tables;
mod unsupported;
mod word;
