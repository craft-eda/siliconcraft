//! Tests of the checker and of the reader.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test code, over small numbers"
)]

use craft_lrat::proved;

#[macro_use]
mod harness;
mod mutants;
mod reader;
mod suite;

#[test]
fn the_suite_accepts_the_checker() {
    for (name, test) in suite::ALL {
        if let Err(e) = test() {
            panic!("{name}: {e}");
        }
    }
}
