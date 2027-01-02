//! The interconnect model file in this tool: its faults as diagnostics, one corner ready for questions, the
//! metals of a design in it, and the means that are wanted before a route is known.
//!
//! The file and the rule that answers for it are `sc_rcmodel`, which knows nothing of this tool.
//!
//! - [`Corner::read`] reads a file and makes one corner of it ready.
//! - [`Rule`] answers for the sizes of a design, also where the process shrinks them.
//! - [`metals::metals`] finds the metals of a design in it.
//! - [`expected`] has the mean resistance and capacitance of wires, and [`vias`] the capacitance of via
//!   stacks, from how full the tracks are.
//!
//! Lengths are um as the design has them, capacitances fF, resistances kOhm. The same question has the same
//! answer on every thread.

pub mod codes;
mod constructs;
mod corner;
pub mod expected;
pub mod metals;
mod rule;
#[cfg(feature = "testing")]
pub mod testing;
pub mod vias;

pub use codes::CODES;
pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, WRITES};
pub use corner::{Corner, Pads};
pub use rule::Rule;
