//! Session view projections.

#[cfg(unix)]
pub(crate) mod commands;
pub mod connectivity;
#[cfg(unix)]
pub mod discovery;
pub mod hierarchy;
pub mod history;
pub mod metadata;
#[cfg(unix)]
mod peer;
pub mod properties;
mod scene;
pub mod search;
mod selection;
#[cfg(unix)]
pub mod server;
#[cfg(unix)]
pub mod serving;
pub(crate) mod telemetry;
#[cfg(unix)]
mod timing;
pub mod timing_config;
pub use metadata::MetadataRefusal;
pub use scene::{SceneIndex, TileData, TileOutput};

mod publication;
pub use publication::{
    ClientId, Clock, Lease, PublicationKind, PublishOutcome, PublishedView, SystemClock,
    ViewBudget, ViewCatalog, ViewConfig, ViewPublisher, ViewReservation,
};

#[cfg(unix)]
pub(crate) fn command_synchronization_bytes() -> Option<usize> {
    publication::synchronization_bytes(1)
}

/// Map a typed view error to its registered application diagnostic.
#[must_use]
pub fn service_diagnostic(error: &sc_view::error::ViewError) -> sc_api::diag::Diagnostic {
    use crate::codes;
    use sc_view::error::ErrorKind;
    let code = match error.kind {
        ErrorKind::Parse => codes::VIEW_PARSE,
        ErrorKind::InvalidRequest => codes::VIEW_INVALID_REQUEST,
        ErrorKind::MethodNotFound => codes::VIEW_METHOD,
        ErrorKind::InvalidParams => codes::VIEW_PARAMS,
        ErrorKind::IncompatibleProtocol => codes::VIEW_PROTOCOL,
        ErrorKind::StaleView => codes::VIEW_STALE,
        ErrorKind::StaleCommandState => codes::ACTION_STATE_STALE,
        ErrorKind::LeaseExpired => codes::VIEW_LEASE,
        ErrorKind::ResourceExhausted => codes::VIEW_RESOURCE,
        ErrorKind::Cancelled => codes::VIEW_CANCELLED,
        ErrorKind::ReadOnly => codes::VIEW_READ_ONLY,
        ErrorKind::Busy => codes::VIEW_BUSY,
        ErrorKind::Unavailable => codes::VIEW_UNAVAILABLE,
        ErrorKind::Internal => codes::VIEW_INTERNAL,
    };
    let mut diagnostic = sc_api::diag::Diagnostic::new(code, error.message.clone());
    diagnostic.payload = serde_json::json!({"code":error.kind.code(), "error":error});
    diagnostic
}
