//! The and-inverter graph of the equivalence checker: the builder, the name tables, the AIGER
//! writer and the trace evaluation.

pub mod aig;
pub mod names;
pub mod trace;
pub mod vcd;
pub mod write;

pub use aig::{Aig, AigBuilder, AigError, Init, LatchId, Lit};
pub use names::{NameTable, RailMap, Side};
