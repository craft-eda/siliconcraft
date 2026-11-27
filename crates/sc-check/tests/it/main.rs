//! The integration tests of `sc-check`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod cone;
mod hints;
mod job_splice;
mod measure_check;
mod measure_gen;
mod simulate;
mod sweep;
