//! Reading the text form with the reader of the Word IR.

use sc_api::diag::Diagnostic;
use sc_db::Db;
use sc_word::WordIr;

/// Reads a Word IR text with the text reader of the Word IR crate.
///
/// The reader takes a database transaction for one purpose: the `dp_region` lines of the text
/// become rows of the database, and the op tags are the ids of these rows. The mapping ignores
/// the tags, so the transaction belongs to a database made for this call and is dropped without
/// a commit.
///
/// Returns the IR and the notes and warnings of the reader.
///
/// # Errors
///
/// Every error of the reader (`WRD0201` to `WRD0207` and the rules of its verifier).
pub fn read_text(text: &str, file: &str) -> Result<(WordIr, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut txn = db.begin();
    sc_word::text::parse(text, file, &mut txn)
}
