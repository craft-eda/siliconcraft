//! The run API of formal equivalence: inputs, verdict, certificate and trace outputs, the
//! `EQV` codes, the budgets and the `Runner` trait.
//!
//! The crates `sc-equiv*` are isolated: see `AGENTS.md`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod budget;
pub mod cert;
pub mod clock;
pub mod codes;
mod cone;
pub mod cones;
mod drops;
pub mod facts;
pub mod outputs;
pub mod ric3;
mod roots;
pub mod run;
pub mod runner;
mod sweep_log;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod verdict;

pub use sc_equiv_aig as aig;
pub use sc_equiv_model as model;
pub use sc_equiv_rtl as rtl;
pub use sc_equiv_search as search;
pub use sc_equiv_word as word;

use sc_api::diag::CodeInfo;

/// The code tables of this crate and of `sc-equiv-rtl`, `sc-equiv-word`, `sc-equiv-model` and
/// `sc-equiv-net`, in that order.
pub const ALL_CODES: &[&[CodeInfo]] = &[
    codes::CODES,
    sc_equiv_rtl::codes::CODES,
    sc_equiv_word::codes::CODES,
    sc_equiv_model::codes::CODES,
    sc_equiv_net::codes::CODES,
];
