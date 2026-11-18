//! Integration tests of `sc-extract`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test code with hand-made numbers"
)]

mod common;
mod connect;
mod context;
mod diagnostics;
mod extract;
