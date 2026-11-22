//! Integration tests of `sc-drc`.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::similar_names,
    reason = "test code with small hand-made numbers"
)]

mod antenna;
mod common;
mod engine;
mod index;
mod lef58;
mod measure;
mod right_way;
mod rules;
mod store;
mod store_edit;
