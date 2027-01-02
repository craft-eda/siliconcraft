//! Integration tests of `craft-downto`: elaboration and the Word IR through the linked `downto`
//! library.

mod buses;
mod cells;
mod clocked;
mod concurrent;
mod deep;
mod differential;
mod drivers;
mod elaborate;
mod generated;
mod generics;
mod hierarchy;
mod instances;
mod latches;
#[path = "../../../craft-astli/tests/it/libs.rs"]
mod libs;
mod link;
mod machine;
mod meaning;
mod mixtures;
mod options;
mod pads;
mod scaling;
mod sequential;
mod settled;
#[path = "../../../craft-astli/tests/it/sim.rs"]
mod sim;
mod slice;
mod state;
mod strengths;
mod tables;
mod unsupported;
mod wires;
mod word;
