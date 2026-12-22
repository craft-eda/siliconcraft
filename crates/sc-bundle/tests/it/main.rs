//! Integration tests of the placement bundle: round trips of the three parts and one test for
//! each refused case, asserting the code and the details of the message.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::many_single_char_names,
    clippy::semicolon_if_nothing_returned,
    clippy::struct_field_names,
    reason = "test code: short names for the parts and columns of a fixture"
)]

mod fixture;
mod floorplan;
mod measure;
mod netlist;
mod result;
mod sampler;
