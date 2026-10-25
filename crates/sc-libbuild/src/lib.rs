//! Lib build: turns Liberty and LEF files into a compiled library.

pub mod codes;
#[allow(dead_code, reason = "used by the later build steps")]
mod ctx;
#[allow(dead_code, reason = "used by the build pipeline")]
mod electrical;
#[allow(dead_code, reason = "used by the build pipeline")]
mod family;
#[allow(dead_code, reason = "used by the build pipeline")]
mod fit;
#[allow(dead_code, reason = "used by the build pipeline")]
mod function;
#[allow(dead_code, reason = "used by the later build steps")]
mod merge;
#[allow(dead_code, reason = "used by the later build steps")]
mod physical;
#[allow(dead_code, reason = "used by the build pipeline")]
mod units;
