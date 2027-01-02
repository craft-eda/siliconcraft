//! Export of a Word IR to Lean 4: a shallow embedding. See `AGENTS.md`.

mod clock;
pub mod codes;
mod emit;
mod names;

use craft_api::diag::Diagnostic;
use craft_word::WordIr;
use craft_word::text::{Detached, parse_with};

pub use emit::{Field, Interface, export, export_with_interface};

/// Reads a Word IR text with the text reader of the Word IR crate (which runs the verifier) and
/// exports it, with `top` as the root module. Returns the Lean text and the notes and warnings
/// of the reader and verifier.
///
/// # Errors
///
/// Every error of the reader, and every error of [`export`].
pub fn export_text(
    text: &str,
    file: &str,
    top: &str,
) -> Result<(String, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (ir, notes): (WordIr, _) = parse_with(text, file, &mut Detached::default())?;
    export(&ir, top).map(|lean| (lean, notes))
}
