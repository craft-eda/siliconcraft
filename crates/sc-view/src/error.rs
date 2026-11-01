//! Typed protocol failures, distinct from registered application diagnostics.

use crate::{SessionId, ViewKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Parse,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    IncompatibleProtocol,
    StaleView,
    StaleCommandState,
    LeaseExpired,
    ResourceExhausted,
    Cancelled,
    ReadOnly,
    Busy,
    Unavailable,
    Internal,
}

impl ErrorKind {
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::Parse => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::IncompatibleProtocol => -32001,
            Self::StaleView => -32002,
            Self::StaleCommandState => -32009,
            Self::LeaseExpired => -32003,
            Self::ResourceExhausted => -32004,
            Self::Cancelled => -32005,
            Self::ReadOnly => -32006,
            Self::Busy => -32007,
            Self::Unavailable => -32008,
            Self::Internal => -32603,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retry {
    pub retryable: bool,
    pub after_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewError {
    pub kind: ErrorKind,
    pub message: String,
    pub session: Option<SessionId>,
    pub key: Option<ViewKey>,
    pub retry: Option<Retry>,
}

impl ViewError {
    #[must_use]
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            session: None,
            key: None,
            retry: None,
        }
    }
    #[must_use]
    pub fn with_key(mut self, key: ViewKey) -> Self {
        self.session = Some(key.session);
        self.key = Some(key);
        self
    }
}

impl std::fmt::Display for ViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ViewError {}
