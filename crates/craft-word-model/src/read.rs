//! Reading the text form with the reader of the Word IR.

use craft_api::diag::Diagnostic;
use craft_word::WordIr;
use craft_word::text::{Detached, parse_with};

/// Reads a Word IR text with the text reader of the Word IR crate.
///
/// The `dp_region` lines of the text go to a sink that keeps no database, and the tags of the
/// ops are ids the mapping ignores.
///
/// Returns the IR and the notes and warnings of the reader.
///
/// # Errors
///
/// Every error of the reader (`WRD0201` to `WRD0207` and the rules of its verifier).
pub fn read_text(text: &str, file: &str) -> Result<(WordIr, Vec<Diagnostic>), Vec<Diagnostic>> {
    parse_with(text, file, &mut Detached::default())
}
