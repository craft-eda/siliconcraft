//! I/O pin geometry and rules shared by the steps that place pins: the pin geometry (the
//! layers of each edge direction, the boundary, minimum spacing in tracks, corner keep-out)
//! with its published defaults, the slot grid it gives on a boundary, the port rules a person
//! sets (groups, edge intervals, mirrored pairs, excluded intervals, layer rules) and the
//! check of placed pins against both.
//!
//! [`resolve`] turns the request of a step and the library layers into [`PinRules`];
//! [`PinRules::grid`] gives the [`SlotGrid`] of a boundary, which numbers the slots
//! counter-clockwise from the lower-left corner and computes any slot from its index. A step
//! chooses which pin goes to which slot ([`SlotGrid::spread`] is the even spread in pin order).
//! The port rules are stored in the design as the `pin_rules` extension ([`PinRecord`]); a
//! rule file ([`mod@file`]) sets them, [`bind`] ties them to the ports and the boundary of a design, and
//! [`check()`] checks placed pins.

pub mod assign;
pub mod check;
pub mod codes;
pub mod cover;
pub mod file;
#[cfg(test)]
mod fixture;
pub mod io;
pub mod ports;
pub mod record;
pub mod rules;
pub mod slots;
pub mod write;

pub use assign::{Anchor, Assigned, Limit, Method, Outcome, Settings, Want, assign};
pub use check::{Report, check, check_except};
pub use codes::CODES;
pub use cover::{Core, Cover, Covers};
pub use io::{IoRules, SupplyRole};
pub use ports::{Bound, Interval, PinAt, PortRules, bind};
pub use record::{MadeKind, MadePad, PIN_RULES, PinRecord, RingPin, RingRun, record_of};
pub use rules::{
    DEFAULT_CORNER_KEEPOUT_MAX_UM, DEFAULT_CORNER_KEEPOUT_TRACKS, DEFAULT_MIN_SPACING_TRACKS,
    PinBoundary, PinRequest, PinRules, PinTech, resolve,
};
pub use slots::{Edge, EdgeLayer, Slot, SlotGrid, SlotRules, along, edge_of, pin_depth, pin_rect};
