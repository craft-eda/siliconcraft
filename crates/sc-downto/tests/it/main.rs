//! Integration tests of `sc-downto`: elaboration and the exchange through the linked `downto`
//! library.

mod buses;
mod cells;
mod clocked;
mod deep;
mod differential;
mod drivers;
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
mod mixtures;
mod options;
mod pads;
mod render;
mod scaling;
mod sequential;
#[path = "../../../sc-astli/tests/it/sim.rs"]
mod sim;
mod slice;
mod state;
mod strengths;
mod unsupported;
mod wires;
mod word;
