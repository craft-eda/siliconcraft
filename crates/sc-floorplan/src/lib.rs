//! The floorplan: die, rows and I/O pins from the cell area, the power grid, and tap cells.
//!
//! [`init()`] reads a snapshot and returns a [`Plan`]; it never changes a design. The command
//! `floorplan.init` in `sc-app` applies the plan in one transaction. The power grid steps
//! ([`pdn`]) and [`tap::tapcells`] work the same way.

pub mod blockage;
pub mod codes;
pub mod finish;
pub mod halo;
pub mod init;
pub mod io_check;
pub mod macro_place;
pub mod pads;
pub mod pdn;
pub mod ring;
pub mod supply_intent;
pub mod tap;
pub mod tap_record;
pub mod tracks;

pub use codes::CODES;
pub use init::{
    InitParams, IoPins, IoPlacement, MacroMode, MacroPlacement, PadPlacement, Plan, RowSpec, init,
    init_flat, init_flat_blocks,
};
pub use pdn::PDN;
pub use tap_record::{TAP, TapRecord};
