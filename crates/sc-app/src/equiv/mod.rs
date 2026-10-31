//! The equivalence commands and the implementations of the `sc-equiv` traits: the process
//! `Runner` and the job `Meter`. The commands are not registered yet.

#[allow(
    dead_code,
    reason = "used by the equivalence commands, which come later"
)]
pub mod meter;
#[allow(
    dead_code,
    reason = "used by the equivalence commands, which come later"
)]
pub mod runner;
#[allow(
    dead_code,
    reason = "used by the equivalence commands, which come later"
)]
pub mod slang;

#[cfg(test)]
mod cert_real;
