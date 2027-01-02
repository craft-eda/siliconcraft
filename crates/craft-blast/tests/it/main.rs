//! Tests of the bit-blaster: all operand values at small widths and random ones at large widths, by
//! the clauses of the gates and by a solver.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_sign_loss,
    clippy::unnecessary_wraps,
    reason = "test code, over small numbers"
)]

use craft_blast::proved;

#[macro_use]
#[path = "../../../craft-lrat/tests/it/harness.rs"]
mod harness;
mod mutants;
mod solver;
mod suite;

#[test]
fn the_suite_accepts_the_crate() {
    for (name, test) in suite::ALL {
        if let Err(e) = test() {
            panic!("{name}: {e}");
        }
    }
}
