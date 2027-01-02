//! Integration tests of the craft-bit crate: one binary, one module per area.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod digest;
mod flat;
mod hash_mem;
mod order;
