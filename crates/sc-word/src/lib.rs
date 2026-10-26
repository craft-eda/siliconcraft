//! The Word IR: word-level circuits for synthesis.
//!
//! A [`WordIr`] holds modules of word-level ops over values of a fixed bit width. It is
//! stored in a design as the extension [`ext::WORD`] and as its frozen copy
//! [`ext::WORD_GOLDEN`], and read and written through checkpoint sections. [`verify()`] checks
//! the invariants of a value.

pub mod bits;
pub mod codes;
pub mod ext;
pub mod ids;
pub mod ir;
pub mod knobs;
pub mod op;
pub mod verify;

pub use bits::Bits;
pub use codes::CODES;
pub use ext::{WORD, WORD_GOLDEN};
pub use ids::{MAX_WIDTH, NONE, OpId, StrId, ValueId, WModuleId};
pub use ir::{Role, WordIr};
pub use knobs::WordKnobs;
pub use op::{OpKind, OpSpec, Pred, Reset, ResetKind, SrcSpan};
pub use verify::{OneHot, OneHotProver, Report, StructuralProver, VerifyOptions, verify};

#[cfg(test)]
mod tests;
