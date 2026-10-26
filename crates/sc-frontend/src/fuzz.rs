//! Fuzz entry point of the exchange reader.
//!
//! The `fuzz/` crate (cargo-fuzz) and the bounded proptest runs of the exchange module both
//! call it.

use crate::exchange::{read, write};

/// Reads `data` as an exchange.
///
/// # Panics
/// Panics when the reader panics, or when an exchange that is read does not write back to the
/// same bytes.
pub fn exchange(data: &[u8]) {
    if let Ok(ex) = read(data) {
        assert!(
            write(&ex) == data,
            "a read exchange must write back to the same bytes"
        );
    }
}
