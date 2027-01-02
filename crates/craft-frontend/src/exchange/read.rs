//! Reading and writing the canonical bytes of an exchange.

use craft_api::diag::Diagnostic;
use serde_json::json;

use super::check::{check, version_error};
use super::model::{Exchange, FORMAT, MAX_EXCHANGE_BYTES, VERSION};
use crate::codes::{EXCHANGE_INVALID, EXCHANGE_NOT_CANONICAL, EXCHANGE_TOO_LARGE};

/// The two members every version has. Other members are ignored here, so that a file of
/// another version is reported as that, whatever else it holds.
#[derive(serde::Deserialize)]
struct Header {
    format: serde_json::Value,
    version: serde_json::Value,
}

/// Reads an exchange from the bytes the worker wrote.
///
/// The bytes must be the canonical form: after parsing, writing the value gives the same
/// bytes. The structural rules of [`check`] hold for a value that is returned.
///
/// # Errors
///
/// `RTL0107` above [`MAX_EXCHANGE_BYTES`], `RTL0101` for bytes that are not JSON of the
/// schema, `RTL0103` for bytes that are not canonical, then the codes of [`check`].
pub fn read(bytes: &[u8]) -> Result<Exchange, Diagnostic> {
    read_limited(bytes, MAX_EXCHANGE_BYTES)
}

/// `RTL0107` for an exchange of `size` bytes, above the limit `max`.
pub(crate) fn too_large(size: u64, max: u64) -> Diagnostic {
    Diagnostic::new(
        EXCHANGE_TOO_LARGE,
        format!("exchange is {size} bytes, above the limit of {max}"),
    )
    .with_payload(json!({"size": size, "limit": max}))
}

/// [`read`] with an explicit size limit.
pub(crate) fn read_limited(bytes: &[u8], max: u64) -> Result<Exchange, Diagnostic> {
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if size > max {
        return Err(too_large(size, max));
    }
    let head: Header = serde_json::from_slice(bytes).map_err(|e| {
        Diagnostic::new(
            EXCHANGE_INVALID,
            format!("exchange has no readable header (`format` and `version` are required): {e}"),
        )
        .with_payload(json!({"line": e.line(), "column": e.column()}))
    })?;
    // Any other format or version is reported as such, whatever its other members look like.
    if head.format != FORMAT || head.version != VERSION {
        return Err(version_error(&head.format, &head.version));
    }
    let ex: Exchange = serde_json::from_slice(bytes).map_err(|e| {
        Diagnostic::new(
            EXCHANGE_INVALID,
            format!("exchange is not valid JSON of the schema: {e}"),
        )
        .with_payload(json!({"line": e.line(), "column": e.column()}))
    })?;
    let canon = write(&ex);
    if canon != bytes {
        let offset = canon
            .iter()
            .zip(bytes)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| canon.len().min(bytes.len()));
        return Err(Diagnostic::new(
            EXCHANGE_NOT_CANONICAL,
            format!("exchange is not canonical: the first byte that differs is at offset {offset}"),
        )
        .with_payload(json!({"offset": offset})));
    }
    check(&ex)?;
    Ok(ex)
}

/// The canonical bytes of an exchange.
#[must_use]
pub fn write(ex: &Exchange) -> Vec<u8> {
    // Plain structs and enums with string keys cannot fail to serialise.
    serde_json::to_vec(ex).unwrap_or_default()
}
