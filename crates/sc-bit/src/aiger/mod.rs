//! AIGER 1.9: read and write And-Inverter Graphs, and convert them to and from Bit IR
//! modules.
//!
//! The format is defined by A. Biere, "The AIGER And-Inverter Graph (AIG) Format, Version
//! 20071012", FMV Technical Report 07/1, JKU Linz, 2007, and by A. Biere, K. Heljanko and
//! S. Wieringa, "AIGER 1.9 and Beyond", FMV Technical Report 11/2, JKU Linz, 2011. The
//! reader is strict: it checks every rule of the two reports that a file can break and gives
//! the first broken one as a diagnostic with a span (`BIT02xx`). The writer and the
//! conversions use `BIT03xx`. The construct table is [`CONSTRUCTS`].

mod constructs;
mod convert;
mod model;
mod read;
mod sidecar;
mod write;

#[cfg(test)]
mod tests;

pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS, WRITES};
pub use convert::{aig_to_module, module_to_aig};
pub use model::{Aig, AigAnd, AigLatch, Format, Reset, SymKind, Symbol};
pub use read::read;
pub use sidecar::{JobSpec, SpliceStats, export_job, splice_job};
pub use write::write;
