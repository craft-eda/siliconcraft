//! Logic synthesis facilities and ports of published algorithms: the one copy of the XAG, its
//! structural hashing, truth tables, NPN classes and the parity harness against recorded
//! reference outputs.
//!
//! - [`lit`], [`strash`], [`net`]: the XAG with complemented edges, hashed on creation, with
//!   `cleanup_dangling`, XOR recovery, AIGER in and out and simulation.
//! - [`tt`], [`npn`]: truth tables of any size, and NPN classes of up to 6 variables with the
//!   transform that gives the canonical form.
//! - [`parity`]: runs a port on recorded inputs and compares it with the output of the
//!   published tool that was recorded for it.
//!
//! The crate depends on `sc-aiger` and `sc-api` only. It has no solver and no simulator of its
//! own beyond exhaustive truth tables of small inputs.

#![allow(
    clippy::many_single_char_names,
    reason = "literals, networks and tables read best as a, b, c, f, g, n, x, y"
)]

pub mod fixtures;
pub mod lit;
pub mod net;
pub mod npn;
pub mod parity;
pub mod strash;
pub mod tt;

pub use lit::Lit;
pub use net::{Gate, Kind, NetError, Prices, Xag, from_aig, isomorphic};
pub use strash::{
    AndFanins, Fold, StrashKey, StrashTable, XorShape, fold_and, fold_and_two_level, fold_xor,
    xor_shape,
};
pub use tt::Tt;
