//! Checkpoints: canonical, hashed, versioned serialisation of the design database.

const _: () = assert!(
    cfg!(target_endian = "little"),
    "checkpoints assume a little-endian host"
);

pub mod error;
pub mod format;
pub mod hash;
pub mod migrate;
pub mod reader;
pub mod sections;
pub mod writer;

#[cfg(test)]
mod resume_tests;

pub use error::CheckpointError;
pub use format::{
    ALIGN, CHUNK_ROWS, ElemKind, FieldDoc, HEADER_FIELDS, HEADER_LEN, Header, MAGIC,
    MANIFEST_FIELDS, Manifest, SCHEMA_VERSION, SECTION_FIELDS, SectionEntry,
};
pub use hash::{CheckpointHash, Digest, StepKey};
pub use migrate::{Migration, migrate};
pub use reader::{Reader, read, read_owned};
pub use sections::{
    CORNER_SECTIONS, MODE_SECTIONS, OPTIONAL_GROUPS, PARASITICS_SECTIONS, RawSection,
    SCENARIO_SECTIONS, SECTIONS, SectionDoc, TRACK_MASK_SECTIONS,
};
pub use writer::{FirstWriteError, OwnedCheckpoint, Written, state_seed, write, write_noclobber};
