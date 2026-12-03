//! Integration tests of the sc-bit crate: one binary, one module per area.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod digest;
mod flat;
mod hash_mem;
mod merge;
mod order;
