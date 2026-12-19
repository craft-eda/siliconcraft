//! Export of a Word IR to Lean 4: a shallow embedding. See `AGENTS.md`.

mod clock;
pub mod codes;
mod emit;
mod layout;
mod names;

use sc_api::diag::Diagnostic;
use sc_word::WordIr;
use sc_word::text::{Detached, parse_with};

pub use layout::{Layout, PortField, RegLeaf, layout};
pub use emit::{Field, Interface, export, export_with_interface};

/// Reads a Word IR text with the text reader of the Word IR crate and exports it, with `top` as
/// the root module.
///
/// # Errors
///
/// Every error of the reader, and every error of [`export`].
pub fn export_text(text: &str, file: &str, top: &str) -> Result<String, Vec<Diagnostic>> {
    let (ir, _): (WordIr, _) = parse_with(text, file, &mut Detached::default())?;
    export(&ir, top)
}
