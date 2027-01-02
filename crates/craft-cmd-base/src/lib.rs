//! Shared items of the command crates and `sc-app`: [`BuildId`], the served model trait
//! ([`ServedModel`], [`BuildError`], [`Lost`]), `--set` parsing ([`parse_set`], [`knob_value`]),
//! shared `APP` codes ([`codes`]), and the one-command test runner (`testing`, behind feature
//! `testing`).

pub mod buildid;
pub mod codes;
pub mod served;
pub mod set;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use buildid::BuildId;
pub use codes::CODES;
pub use served::{BuildError, Lost, ServedModel};
pub use set::{knob_value, parse_set};
