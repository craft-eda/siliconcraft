//! Values between Tcl text and Rust that need no database or call table.

use molt_forked::Value;

/// The shortest text that reads back to the bits of `f`. Rust's `Debug` form of a float is the
/// shortest round-trip text and keeps a `.0` or an exponent.
#[must_use]
pub fn float_text(f: f64) -> String {
    format!("{f:?}")
}

/// An integer that does not fit an `i64`: its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutOfRange(pub String);

/// The integer of `v`: `Ok(None)` if it is not an integer.
///
/// # Errors
/// An integer outside the range of `i64` (the interpreter's integers have arbitrary precision).
pub fn int_of(v: &Value) -> Result<Option<i64>, OutOfRange> {
    if let Ok(i) = v.as_int() {
        return Ok(Some(i));
    }
    if v.as_bignum().is_ok() {
        return Err(OutOfRange(v.as_str().trim().to_owned()));
    }
    Ok(None)
}
