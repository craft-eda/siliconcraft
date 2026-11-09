//! Native workstation: docking panels, toolbar and preferences around the layout canvas of a
//! served design (tiles over HTTP, see `design/tools-and-ui/native-workstation`).
mod app;
mod canvas;
mod client;
mod highlight;
mod model;
mod open;
mod panels;
pub mod preview;
mod session;
mod settings;
mod tiles;
mod toolbar;
pub mod view_style;
pub use app::{Workstation, native_options};
pub use model::OpenSpec;
pub use session::{LocalSpec, RemoteSpec, RemoteStart};

#[cfg(test)]
#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();
