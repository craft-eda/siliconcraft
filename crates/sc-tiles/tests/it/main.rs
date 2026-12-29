#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    clippy::disallowed_methods,
    reason = "test code"
)]

mod build;
mod container;
mod content_id;
mod ctree_tile;
mod drc_tile;
mod fuzz;
mod grid;
mod layers;
mod lazy_group;
mod on_demand;
mod raster_area;
mod report;
mod roundtrip;
mod route_bytes;
mod variants;
