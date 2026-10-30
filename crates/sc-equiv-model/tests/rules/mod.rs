#![allow(
    dead_code,
    reason = "each test binary uses the checks of its own rule family"
)]
//! The per-rule tests of the x rules. Each rule has a hand-written test that names its IEEE
//! clause and table; the files are filled by the blasters.

pub mod arith;
pub mod logic;
pub mod seq;
