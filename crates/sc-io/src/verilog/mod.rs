//! The structural Verilog reader: a construct table, with the scanner, model and reader to
//! follow.

pub mod constructs;

pub use crate::codes::{VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006};
pub use constructs::CONSTRUCTS;
