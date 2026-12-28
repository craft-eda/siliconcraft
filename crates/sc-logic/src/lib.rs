//! Logic synthesis facilities and ports of published algorithms: the one network (the stored Bit
//! IR, read and edited through the traits), its structural hashing, truth tables, NPN classes and
//! the parity harness against recorded reference outputs.
//!
//! - [`network`]: the literal of a network and the traits to read, hash and build one.
//! - [`storage`], [`algo`]: the `Storage` of a mutable AIG and the algorithms over it (replace,
//!   delete, levels, MFFC, renumbering, the Aig package), written once.
//! - [`strash`], [`net`]: the key and the folds of a hashed gate, the isomorphism check and the
//!   simulation of a network.
//! - [`tt`], [`npn`]: truth tables of any size, and NPN classes of up to 6 variables with the
//!   transform that gives the canonical form.
//! - [`mod@balance`]: arrival-driven balancing of AND supergates (port of ABC `balance`).
//! - [`sop_balance`]: delay optimisation by SOP balancing over cuts, with arrival levels.
//! - [`dar`]: ABC `&dc2` (rewriting, refactoring and balancing of the `dar` package) on the
//!   Aig-package operations.
//! - [`window`], [`resub`]: windows of the node passes (reconvergence cut, MFFC, divisors) and
//!   the port of ABC `resub`.
//! - `parity` (feature `testing`): runs a port on recorded inputs and compares it with the output of the
//!   published tool that was recorded for it.
//!
//! The `IncAig` (feature `testing`) is the mutable network that the tests read the ports against.

#![allow(
    clippy::many_single_char_names,
    reason = "literals, networks and tables read best as a, b, c, f, g, n, x, y"
)]

pub mod algo;
pub(crate) mod area_cover;
pub mod area_extract;
pub mod balance;
pub mod bitnet;
pub mod body_strash;
pub mod cofactor;
pub mod cpml;
pub mod cut;
pub mod cut_bank;
pub mod dar;
mod dar_balance;
pub mod dar_cut;
mod dar_data;
pub mod dar_lib;
pub mod dar_refactor;
pub mod dc2_units;
pub mod dc_resub;
pub mod dec;
pub mod exact;
pub mod expand_xor;
pub mod factor;
#[cfg(any(test, feature = "testing"))]
pub mod fixtures;
pub mod fraig;
pub mod frozen;
pub mod functional_reduction;
pub(crate) mod fx;
#[cfg(any(test, feature = "testing"))]
pub mod inc;
pub mod isop;
pub mod late_cofactor;
pub mod net;
pub mod network;
pub mod npn;
pub mod par_sweep;
#[cfg(any(test, feature = "testing"))]
pub mod parity;
pub mod plain;
pub mod recipe;
pub mod refactor;
pub mod resub;
pub mod rwr;
mod rwr_data;
#[cfg(any(test, feature = "testing"))]
pub mod script_cases;
pub mod sop_balance;
pub mod sparse;
pub mod storage;
pub mod strash;
pub mod sweep;
pub mod tt;
pub mod window;

pub use algo::aigpkg::AigPackage;
pub use algo::{AigOps, Edit};
pub use balance::{BalanceParams, balance_in, depth, levels};
pub use bitnet::{BitNet, BitView, OpenReport};
#[cfg(feature = "testing")]
pub use body_strash::hooks::{strash_pass1_held, strash_pass1_with, strash_pass2_with};
pub use body_strash::{
    KernelPar, Pass1Report, Pass2Report, StrashFaults, StrashOpts, StrashRun, strash_module,
    strash_module_with,
};
pub use cofactor::{CANDIDATES, CofactorParams, CofactorStats, cofactor_in};
pub use expand_xor::expand_xor_in;
pub use fraig::{FraigParams, fraig_in};
pub use functional_reduction::{FrParams, FrStats, functional_reduction_in};
pub use late_cofactor::{
    LateError, LateParams, LateRoot, LateStats, SelectCharge, late_cofactor_in,
};
#[cfg(any(test, feature = "testing"))]
pub use net::from_aig;
pub use net::{Gate, Kind, NetError, Prices, isomorphic, reachable_gates, simulate};
pub use network::{
    Build, Fanouts, Hashed, LocalLit, Network, OutSlot, Reader, Readers, ReadersIter,
};
pub use par_sweep::{ParParams, ParStats, par_fraig_in};
pub use sop_balance::{SOP_CUTS, SOP_LEAVES, SopBalanceParams, SopBalanceStats, sop_balance_in};
pub use storage::{Aux, FaninView, Faults, Obj, Prov, Special, Storage};
pub use strash::{
    AndFanins, Fold, StrashKey, XorShape, fold_and, fold_and_two_level, fold_xor, xor_shape,
};
pub use sweep::{SweepError, SweepStats};
pub use tt::Tt;

/// The traits of a network in one import: what the ports of the node passes call on an
/// `IncAig` (reads, hashed creation, replace, MFFC, the Aig package).
pub mod prelude {
    pub use crate::algo::aigpkg::AigPackage;
    pub use crate::algo::{AigOps, Edit};
    pub use crate::network::{Build, Fanouts, Hashed, Network};
    pub use crate::storage::Storage;
}
