//! Session view projections.

pub mod connectivity;
#[cfg(unix)]
pub mod discovery;
pub mod hierarchy;
pub mod history;
pub mod properties;
mod scene;
pub mod search;
mod selection;
#[cfg(unix)]
pub mod server;
#[cfg(unix)]
pub mod serving;
#[cfg(unix)]
mod timing;
#[cfg(unix)]
pub mod timing_config;
pub use scene::{SceneIndex, TileData, TileOutput};

mod publication;
pub use publication::{
    ClientId, Clock, Lease, PublicationKind, PublishOutcome, PublishedView, SystemClock,
    ViewBudget, ViewCatalog, ViewConfig, ViewPublisher, ViewReservation,
};
