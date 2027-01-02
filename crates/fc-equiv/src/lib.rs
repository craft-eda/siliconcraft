//! The run API of formal equivalence: inputs, verdict, certificate and trace outputs, the
//! `EQV` codes, the budgets and the `Runner` trait.
//!
//! The equivalence crates are isolated: see `AGENTS.md`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod budget;
pub mod cert;
pub mod clock;
pub mod codes;
pub mod cones;
pub mod outputs;
mod physical;
pub mod run;
pub mod runner;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod verdict;

pub use craft_model as model;
pub use craft_model_aig as aig;
pub use craft_word_model as word;
pub use fc_rtl as rtl;
pub use fc_search as search;

use craft_api::diag::CodeInfo;

/// The code tables of this crate and of `fc-rtl`, `craft-word-model`, `craft-model` and
/// `fc-netlist`, in that order.
pub const ALL_CODES: &[&[CodeInfo]] = &[
    codes::CODES,
    fc_rtl::codes::CODES,
    craft_word_model::codes::CODES,
    craft_model::codes::CODES,
    fc_netlist::codes::CODES,
];
