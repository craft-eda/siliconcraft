//! The text side of the pass tests: the grammar of one case file, the checker of its `CHECK`
//! lines and the blessing of new ones. See `AGENTS.md`.

mod bless;
mod case;
mod check;

pub use bless::bless;
pub use case::{Case, CaseError};
pub use check::{Check, Kind, matches};
