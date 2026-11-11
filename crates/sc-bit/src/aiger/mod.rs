//! AIGER 1.9 in the Bit IR: conversion of AIGs to and from modules, and the export and splice
//! of optimisation jobs.
//!
//! The format, its reader and its writer are the crate `sc-aiger`; this module re-exports
//! them, so `sc_bit::aiger::read` and the model types keep their path. The conversions use
//! `BIT0302` and `BIT0303`, the jobs `BIT04xx`.

mod convert;
mod sidecar;

#[cfg(test)]
mod splice_index_tests;
#[cfg(test)]
mod tests;

pub use convert::{aig_to_module, module_to_aig};
pub use sc_aiger::{
    Aig, AigAnd, AigLatch, CONSTRUCTS, Format, INVENTORY, Reset, SymKind, Symbol, VERSIONS, WRITES,
    read, write,
};
pub use sidecar::{
    JobSpec, Prepared, SpliceStats, export_job, module_job, prepare_splice, splice_job,
    splice_job_lits, splice_job_scoped, splice_prepared, tracked_nodes,
};
