//! The STIL test protocol: its model and its writer, without the database.
//!
//! [`model::Protocol`] holds the signals, the scan chains, the timing and the procedures of a
//! test protocol; [`write()`] writes it as STIL (IEEE Std 1450-1999 with the design statements of
//! IEEE Std 1450.1-2005). See [`mod@write`] for the standard each block follows. The parser of the
//! written subset is behind the feature `testing`.

pub mod model;
#[cfg(feature = "testing")]
pub mod testing;
pub mod write;

pub use model::{Assign, Block, Dir, Protocol, ScanCell, ScanChain, Signal, Timing, Value, Vector};
pub use write::{groups, write};
