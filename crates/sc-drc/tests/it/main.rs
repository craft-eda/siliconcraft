//! Integration tests of `sc-drc`.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::similar_names,
    reason = "test code with small hand-made numbers"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod adjacent;
mod antenna;
mod area;
mod cells;
mod common;
mod cut_layers;
mod engine;
mod eol_enclosure;
mod eol_keepout;
mod index;
mod lef58;
mod masks;
mod measure;
mod right_way;
mod rules;
mod spacing_tables;
mod store;
mod store_edit;
