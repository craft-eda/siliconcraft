//! AIGER 1.9 in the Bit IR: conversion of AIGs to and from modules, and the export
//! of optimisation jobs.
//!
//! The format, its reader and its writer are the crate `craft-aiger`; this module re-exports
//! them, so `craft_bit::aiger::read` and the model types keep their path. The conversions use
//! `BIT0302` and `BIT0303`, the jobs `BIT04xx`.

mod convert;
mod sidecar;

#[cfg(test)]
mod tests;

pub use convert::{aig_to_module, module_to_aig};
pub use craft_aiger::{
    Aig, AigAnd, AigLatch, CONSTRUCTS, Format, INVENTORY, Reset, SymKind, Symbol, VERSIONS, WRITES,
    read, write,
};
pub use sidecar::{JobSpec, export_job, module_job};
