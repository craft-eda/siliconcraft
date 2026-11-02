//! The floorplan: die, rows and I/O pins from the cell area.
//!
//! [`init()`] reads a snapshot and returns a [`Plan`]; it never changes a design. The command
//! `floorplan.init` in `sc-app` applies the plan in one transaction.

pub mod codes;
pub mod init;
pub mod io_pins;

pub use codes::CODES;
pub use init::{InitParams, IoPlacement, MacroMode, MacroPlacement, Plan, RowSpec, init};
