//! The `fuzz_one` entry point of the slang JSON reader.

/// Reads `data` as slang AST JSON and drops the result. Any input is allowed; the reader must
/// return and never panic.
pub fn fuzz_one(data: &[u8]) {
    let _ = crate::json::read(data);
}
