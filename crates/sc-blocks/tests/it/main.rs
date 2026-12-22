//! Integration tests of `sc-blocks`: the reader, the checks of the model and resolve, each code
//! with its message, over small made-up bundles.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test code: short names and small made-up values of a fixture"
)]

mod arrays;
mod file;
mod fixture;
mod measure;
mod model;
mod resolve;
