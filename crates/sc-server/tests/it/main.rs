#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    clippy::disallowed_methods,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod api;
mod cmd;
mod demo;
mod drc;
mod fixture;
mod hier;
mod live;
mod route_map;
mod session;
mod timing;
