//! Native workstation: docking panels, toolbar and preferences around the layout canvas of a
//! served design (tiles over HTTP, see `design/tools-and-ui/native-workstation`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]
mod app;
mod canvas;
mod client;
mod ctree;
mod drc;
#[cfg(not(target_arch = "wasm32"))]
pub mod export;
mod hier;
mod highlight;
pub mod kit;
mod layers;
mod model;
mod netdraw;
mod netview;
mod open;
mod panels;
pub mod preview;
mod routemap;
mod ruler;
mod session;
mod settings;
mod slot;
mod snap;
#[cfg(not(target_arch = "wasm32"))]
pub mod snapshot;
#[cfg(test)]
mod testwait;
mod tiles;
mod timing;
mod toolbar;
pub mod view_style;
mod vruler;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod webfiles;
pub mod webnet;
pub use app::Workstation;
#[cfg(not(target_arch = "wasm32"))]
pub use app::native_options;
pub use model::OpenSpec;
pub use session::{LocalSpec, RemoteSpec, RemoteStart};

#[cfg(test)]
#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();
