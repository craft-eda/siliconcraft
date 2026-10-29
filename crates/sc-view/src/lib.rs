//! Bounded session view wire types.

pub mod error;
pub mod identity;
pub mod limits;
pub mod request;
pub mod response;
pub use identity::{LeaseId, ObjectId, ObjectKind, ObjectRef, RequestId, SessionId, ViewKey};

use error::{ErrorKind, ViewError};
use serde::de::DeserializeOwned;

/// Explicit semantic validation after structural decoding.
pub trait Validate {
    /// Checks the bounds of a typed wire value.
    ///
    /// # Errors
    /// Returns a typed error naming an invalid field.
    fn validate(&self) -> Result<(), ViewError>;
    /// Checks this value against the resolved application policy.
    ///
    /// # Errors
    /// Returns a typed error naming an invalid field.
    fn validate_with_limits(&self, _limits: &limits::Limits) -> Result<(), ViewError> {
        self.validate()
    }
}

/// Decodes parameters against the resolved application policy.
///
/// # Errors
/// Returns `InvalidParams` for malformed or invalid fields, or a version error.
pub fn decode_params<T: DeserializeOwned + Validate>(
    json: &str,
    limits: &limits::Limits,
) -> Result<T, ViewError> {
    if u64::try_from(json.len()).unwrap_or(u64::MAX) > limits.json_bytes {
        return Err(invalid("JSON parameters exceed json_bytes"));
    }
    let value: T = serde_json::from_str(json).map_err(|error| invalid(error.to_string()))?;
    value.validate_with_limits(limits)?;
    Ok(value)
}

pub(crate) fn invalid(message: impl Into<String>) -> ViewError {
    ViewError::new(ErrorKind::InvalidParams, message)
}
impl Validate for ViewKey {
    fn validate(&self) -> Result<(), ViewError> {
        Ok(())
    }
}
impl Validate for ObjectId {
    fn validate(&self) -> Result<(), ViewError> {
        Ok(())
    }
}
