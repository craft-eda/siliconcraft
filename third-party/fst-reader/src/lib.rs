// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
//! Reader of the FST waveform format.
//!
//! This is a pinned copy of fst-reader 0.17.1 with a read path that never panics and never
//! allocates by a number read from the file (see `UPSTREAM.md` for the list of changes). The
//! file is described by [`FstMeta`], read once; the reads of the values ([`SectionIndex`],
//! [`Chains`]) take it by reference, so many readers of one file can run in parallel, each with
//! its own input.

mod error;
mod fastlz;
mod io;
mod meta;
mod section;
mod types;

pub use error::{ReadSignalsError, ReaderError};
pub use meta::{FstMeta, FstSignalValue};
pub use section::{Chains, SectionIndex};
#[doc(hidden)]
pub use section::{ReadGroup, group_reads};
pub use types::{Blackout, FstHeader, FstHierarchyEntry, FstVarKind};
