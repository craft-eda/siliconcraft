//! Exact synthesis for the window bench. The engine (the XAG circuits, the encoding and the
//! search) is `craft_logic::exact`, the one copy; this module re-exports it and holds the windows
//! of the Bit IR that the bench analyses ([`windows`]).

#![allow(
    clippy::cast_possible_truncation,
    reason = "a window has at most six leaves and the counts of the bench fit u32"
)]

pub mod windows;

pub use craft_logic::exact::*;
