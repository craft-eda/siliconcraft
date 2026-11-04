//! Bounded session view wire types.

#[cfg(unix)]
pub mod cache;
#[cfg(unix)]
pub mod client;

pub mod error;
pub mod identity;
pub mod limits;
pub mod observation;
#[cfg(test)]
mod observation_contract_tests {
    use super::*;
    #[test]
    fn observation_query_session_scope_and_raw_credit() {
        let limits = limits::Limits::default();
        let request = crate::observation::ObservationsQuery {
            session: SessionId([1; 16]),
            after: 0,
            limit: 1,
        };
        assert!(request.validate(&limits).is_ok());
        let invalid = crate::observation::ObservationsQuery {
            limit: 0,
            ..request
        };
        let error = invalid.validate(&limits).unwrap_err();
        assert_eq!(error.kind, error::ErrorKind::InvalidParams);
        assert_eq!(
            error.message,
            "limit exceeds the configured or protocol limit"
        );
        assert_eq!(crate::request::Version::CURRENT.minor, 10);
        let old = crate::request::Version { major: 1, minor: 4 }
            .validate(&limits)
            .unwrap_err();
        assert_eq!(old.kind, error::ErrorKind::IncompatibleProtocol);
        assert_eq!(old.message, "version 1.4 is unsupported; expected 1.10");
        let header = crate::frame::FrameHeader {
            kind: crate::frame::FrameKind::Json,
            request_id: 1,
            payload_bytes: 0,
        }
        .encode(&limits)
        .unwrap();
        assert_eq!(&header[4..8], &[1, 0, 0, 0]);
    }
}
pub mod request;
pub mod response;
pub mod rpc;
pub mod timing;
#[cfg(unix)]
pub mod transport;
pub use identity::CommandStateKey;
pub use identity::{LeaseId, ObjectId, ObjectKind, ObjectRef, RequestId, SessionId, ViewKey};

use error::{ErrorKind, ViewError};
use serde::de::DeserializeOwned;

/// Explicit semantic validation after structural decoding.
pub trait Validate {
    /// Checks the bounds of a typed wire value.
    ///
    /// # Errors
    /// Returns a typed error naming an invalid field.
    fn validate(&self, limits: &limits::Limits) -> Result<(), ViewError>;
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
    value.validate(limits)?;
    Ok(value)
}

pub(crate) fn invalid(message: impl Into<String>) -> ViewError {
    ViewError::new(ErrorKind::InvalidParams, message)
}
impl Validate for ViewKey {
    fn validate(&self, _limits: &limits::Limits) -> Result<(), ViewError> {
        Ok(())
    }
}
impl Validate for ObjectId {
    fn validate(&self, _limits: &limits::Limits) -> Result<(), ViewError> {
        Ok(())
    }
}

pub mod frame;
pub mod tile;
