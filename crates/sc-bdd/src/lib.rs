//! A port of the BDD core of CUDD 3.0.0.
//!
//! Copyright (c) 1995-2004, Regents of the University of Colorado. This crate is a port of CUDD
//! 3.0.0 under its BSD-3-Clause licence, see `LICENSE-CUDD`.
//!
//! The port follows CUDD function by function. A `Bdd` is a handle into the node arena of a
//! `Manager`: the arena index shifted left by four, with the complement bit in bit 0. The
//! shift keeps bits 1 to 3 free, as the 16-byte alignment of a `DdNode` does in CUDD, so the
//! operator tags of the computed table work as in `cuddCache.c`.
//!
//! Ported: `cuddInit.c` (`Cudd_Init`), `cuddTable.c` (unique table, garbage collection,
//! rehashing, `ddResizeTable`), `cuddCache.c`, `cuddRef.c`, `cuddBddIte.c` (`ite`, `and`, `or`,
//! `xor`, `xnor`, `leq` and the limit variants), `cuddBddAbs.c` (existential and universal
//! abstraction), `cuddGenCof.c` (`restrict`, `constrain`), `cuddCof.c` (`cofactor`),
//! `cuddCompose.c` (`compose`), `cuddReorder.c` with `cuddInteract.c` (sifting, `shuffle_heap`),
//! and the BDD parts of `cuddUtil.c` and `cuddAPI.c`.
//!
//! Differences from CUDD, all without effect on the results of the operations:
//!
//! - There is no automatic reordering, no death row (`Cudd_DelayedDerefBdd` is not ported, so
//!   the death row is always empty), no hooks, no timeout and no termination callback.
//! - Memory is a `Vec` arena. The node arena grows in chunks of `DD_MEM_CHUNK` nodes as in
//!   `cuddAllocNode`. An allocation fails only when the handle space (2^28 nodes) is used up,
//!   which gives `Error::MemoryOut`. The soft data limit that `Cudd_Init` reads with
//!   `getSoftDataLimit` is the constant default of CUDD, 256 MiB, unless `Params::max_memory`
//!   is set.
//! - The moves of sifting are a `Vec` and not nodes taken from the free list.
//! - `Cudd_SupportIndices`, `Cudd_DagSize` and `Cudd_CountMinterm` take `&self`: they use a
//!   manager-owned stamp array (epoch-cleared, so a call costs the function, not the arena) and a local table instead of the flag bits and the constant nodes that
//!   CUDD uses. `count_minterm` therefore creates no constant nodes.
//! - `with_limit` adds the limit to the live count with saturation, so `u32::MAX` means no
//!   limit (the C addition wraps).
//! - A failed `ddResizeTable` also takes the freed projection nodes out of `keys` and `dead`
//!   (CUDD leaves them counted).
//! - Hash functions work on handles and not on addresses, so slot positions and the order of
//!   chains differ from a C build. The set of nodes and the keys of the subtables do not.
//! - A precondition that CUDD reports as `CUDD_INVALID_ARG` (a cube that is not a positive
//!   cube, a restriction of `cofactor` that is not a cube, a variable index of `compose` out
//!   of range) panics after the operation has unwound, because `Error` has two variants only.

// A faithful port keeps the shape of the C code: integer casts between `int`, `unsigned` and
// indices, one-letter names (`f`, `g`, `h`, `t`, `e`) and index loops as in CUDD.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::struct_excessive_bools,
    clippy::needless_range_loop,
    clippy::if_not_else,
    clippy::needless_late_init,
    clippy::collapsible_if
)]

mod abs;
mod cache;
mod cof;
mod compose;
mod interact;
mod ite;
mod manager;
mod qsort;
mod refs;
mod reorder;
mod table;
mod util;

pub use manager::{Manager, Params};

/// The errors of an operation: `CUDD_TOO_MANY_NODES` and `CUDD_MEMORY_OUT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// More live nodes than `maxLive` allows (`CUDD_TOO_MANY_NODES`).
    TooManyNodes,
    /// The node arena cannot grow (`CUDD_MEMORY_OUT`).
    MemoryOut,
}

/// A `DdNode *`: an index into the node arena of a `Manager`, with the complement bit in bit 0.
///
/// A handle is only meaningful for the manager that made it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Bdd(pub(crate) u32);

impl Bdd {
    /// `Cudd_IsComplement`.
    #[must_use]
    pub fn is_complement(self) -> bool {
        self.0 & 1 != 0
    }

    /// `Cudd_Regular`.
    #[must_use]
    pub fn regular(self) -> Bdd {
        Bdd(self.0 & !1)
    }

    /// `Cudd_Not`.
    pub(crate) fn inv(self) -> Bdd {
        Bdd(self.0 ^ 1)
    }

    /// `Cudd_NotCond`.
    pub(crate) fn not_cond(self, c: bool) -> Bdd {
        Bdd(self.0 ^ u32::from(c))
    }

    /// The arena index of the node (the complement bit and the tag bits are dropped).
    pub(crate) fn id(self) -> usize {
        (self.0 >> 4) as usize
    }

    /// The handle of the arena index `id`.
    pub(crate) fn of_id(id: usize) -> Bdd {
        Bdd((id as u32) << 4)
    }
}
