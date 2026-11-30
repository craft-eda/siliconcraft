//! DEF: the loader into the database, the annotator, the route loader and the writer. The
//! scanner, the parse model, the wiring and scan-chain readers, the reader and the construct
//! table are the crate `sc-def`.

mod annotate;
pub mod load;
mod load_route;
pub mod write;

// Crate-private aliases keep the `crate::def::` paths of the loader and the writer valid.
#[cfg(test)]
pub(crate) use sc_def::read;
pub(crate) use sc_def::{Version, constructs, model};

pub use load::{DefSummary, LoadOptions, Mode, load};
pub use write::{
    RingNet, SpecialViaForm, SupplyNet, SupplyUse, WRITTEN, WriteOptions, Written, write,
    write_opts, write_ring, write_with,
};
