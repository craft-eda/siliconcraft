//! Logic synthesis facilities and ports of published algorithms: the one copy of the XAG, its
//! structural hashing, truth tables, NPN classes and the parity harness against recorded
//! reference outputs.
//!
//! - [`network`]: the literal of a network and the traits to read, hash and build one.
//! - [`storage`], [`algo`]: the `Storage` of a mutable AIG and the algorithms over it (replace,
//!   delete, levels, MFFC, renumbering, the Aig package), written once.
//! - [`strash`], [`net`]: the XAG with complemented edges, hashed on creation, with
//!   `cleanup_dangling`, XOR recovery, AIGER in and out and simulation.
//! - [`tt`], [`npn`]: truth tables of any size, and NPN classes of up to 6 variables with the
//!   transform that gives the canonical form.
//! - [`mod@balance`]: arrival-driven balancing of AND and XOR supergates (ports of ABC `balance`
//!   and mockturtle `xag_balance`).
//! - [`dar`]: ABC `&dc2` (rewriting, refactoring and balancing of the `dar` package) on the
//!   Aig-package operations of [`inc::IncAig`].
//! - [`window`], [`resub`]: windows of the node passes (reconvergence cut, MFFC, divisors) and
//!   the port of ABC `resub`.
//! - [`parity`]: runs a port on recorded inputs and compares it with the output of the
//!   published tool that was recorded for it.
//!
//! The crate depends on `sc-aiger` and `sc-api` only. It has no solver and no simulator of its
//! own beyond exhaustive truth tables of small inputs.

#![allow(
    clippy::many_single_char_names,
    reason = "literals, networks and tables read best as a, b, c, f, g, n, x, y"
)]

pub mod algo;
pub mod balance;
pub mod bitnet;
pub mod body_strash;
pub mod cut;
pub mod dar;
mod dar_balance;
mod dar_cut;
mod dar_data;
pub mod dar_lib;
mod dar_refactor;
pub mod dec;
pub mod exact;
pub mod factor;
pub mod fixtures;
pub mod fraig;
pub mod functional_reduction;
pub mod inc;
pub mod isop;
pub mod net;
pub mod network;
pub mod npn;
pub mod par_sweep;
pub mod parity;
pub mod plain;
pub mod recipe;
pub mod refactor;
pub mod resub;
pub mod rwr;
mod rwr_data;
pub mod script_cases;
pub mod storage;
pub mod strash;
pub mod sweep;
pub mod tt;
pub mod window;

pub use algo::aigpkg::AigPackage;
pub use algo::{AigOps, Edit};
pub use balance::{BalanceParams, balance, depth, levels};
pub use bitnet::{BitNet, OpenReport};
#[cfg(feature = "testing")]
pub use body_strash::hooks::{strash_pass1_held, strash_pass1_with, strash_pass2_with};
pub use body_strash::{
    KernelPar, Pass1Report, Pass2Report, StrashFaults, StrashOpts, StrashRun, strash_module,
    strash_module_with,
};
pub use fraig::{FraigParams, fraig};
pub use functional_reduction::{FrParams, FrStats, functional_reduction};
pub use net::{Gate, Kind, NetError, Prices, Xag, from_aig, isomorphic};
pub use network::{
    Build, Fanouts, Hashed, LocalLit, Network, OutSlot, Reader, Readers, ReadersIter,
};
pub use par_sweep::{ParParams, ParStats, par_fraig};
pub use storage::{Aux, Faults, Obj, Prov, Special, Storage};
pub use strash::{
    AndFanins, Fold, StrashKey, XorShape, fold_and, fold_and_two_level, fold_xor, xor_shape,
};
pub use sweep::{Sweep, SweepError, SweepStats};
pub use tt::Tt;

/// The traits of a network in one import: what the ports of the node passes call on an
/// [`inc::IncAig`] (reads, hashed creation, replace, MFFC, the Aig package).
pub mod prelude {
    pub use crate::algo::aigpkg::AigPackage;
    pub use crate::algo::{AigOps, Edit};
    pub use crate::network::{Build, Fanouts, Hashed, Network};
    pub use crate::storage::Storage;
}
