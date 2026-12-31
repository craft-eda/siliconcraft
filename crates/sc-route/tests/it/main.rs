//! The integration tests of `sc-route`: one binary, one module per area.

#![allow(
    clippy::unwrap_used,
    clippy::doc_markdown,
    clippy::many_single_char_names,
    clippy::range_plus_one,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod access;
mod analysis;
mod antenna;
mod common;
mod detailed;
mod diodes;
mod eco;
mod edges;
mod estimator;
mod held;
mod instantgr;
mod loops;
mod maze;
mod nthu;
mod nthu_assign;
mod obs;
mod pattern;
mod reserve;
mod route_rows;
mod router;
mod row0;
mod ta;
mod topology;
mod wire_geom;
mod wire_model;
