//! I/O pin geometry shared by the steps that place pins: the pin rules (boundary, a layer per
//! edge direction, minimum spacing in tracks, corner keep-out) with their published defaults,
//! and the slot grid they give on a boundary.
//!
//! [`resolve`] turns the request of a step and the library layers into [`PinRules`];
//! [`PinRules::grid`] gives the [`SlotGrid`] of a boundary, which numbers the slots
//! counter-clockwise from the lower-left corner and computes any slot from its index. A step
//! chooses which pin goes to which slot ([`SlotGrid::spread`] is the even spread in pin order).

pub mod codes;
pub mod rules;
pub mod slots;

pub use codes::CODES;
pub use rules::{
    DEFAULT_CORNER_KEEPOUT_MAX_UM, DEFAULT_CORNER_KEEPOUT_TRACKS, DEFAULT_MIN_SPACING_TRACKS,
    PinBoundary, PinLayers, PinRequest, PinRules, layer_pair, resolve,
};
pub use slots::{Edge, EdgeLayer, Slot, SlotGrid, SlotRules, pin_shape};
