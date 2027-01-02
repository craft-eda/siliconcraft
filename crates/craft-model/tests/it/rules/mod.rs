#![allow(
    dead_code,
    reason = "the binary runs every family; the checks are public for the mutation controls"
)]
//! The per-rule tests of the x rules. Each rule has a hand-written test that names its IEEE
//! clause and table; the files are filled by the blasters.

pub mod arith;
pub mod clock_nets;
pub mod fuse;
pub mod logic;
pub mod loops;
pub mod rails;
pub mod seq;
pub mod step;
