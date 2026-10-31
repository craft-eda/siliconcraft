//! The Word IR side of the equivalence checker: the mapping of the Word IR onto the equivalence
//! model. The IR is read with the text reader of the Word IR crate; the mapping, the register
//! names and the bit-level cycle rules of the format page are this crate's own code.

pub mod codes;
mod cycles;
mod read;
mod to_model;

pub use read::read_text;
pub use sc_equiv_model as model;
pub use to_model::{Verified, to_model, to_model_with};
