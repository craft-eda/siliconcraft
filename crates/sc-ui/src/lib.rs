//! Native workstation for local checkpoint inspection and explicit samples.
mod app;
mod console;
mod events;
mod inspection;
mod metrics;
mod model;
mod panels;
mod session;
mod settings;
mod shutdown;
mod startup;
mod toolbar;
pub mod view_style;
pub use app::{Workstation, native_options};
pub use inspection::Browse;
pub use session::{
    LocalExit, LocalExitObserver, LocalMode, LocalOpenOptions, ReviewCounters, ReviewCoverage,
    Session,
};
pub use shutdown::{SessionWorkers, with_local_shutdown};
pub use startup::Startup;

#[cfg(test)]
#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();
