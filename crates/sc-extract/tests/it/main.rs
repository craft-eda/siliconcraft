//! Integration tests of `sc-extract`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "test code with hand-made numbers and nets named a, b and c"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod cells;
mod common;
mod connect;
mod context;
mod diagnostics;
mod extract;
mod file_model;
mod model;
mod unanswered;
