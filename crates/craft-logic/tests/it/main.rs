//! Integration tests of the craft-logic crate: one binary, one module per area.
#![allow(
    clippy::many_single_char_names,
    reason = "literals, networks and tables read best as a, b, c, f, g, n, x, y"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod aig_mffc;
mod apply;
mod area_extract;
mod balance;
mod balance_session;
mod bitnet;
mod bitnet_function;
mod bitnet_read;
mod bitnet_tags;
mod body_strash;
mod body_strash_xor;
mod build;
mod compact_time;
mod cpml;
mod cut;
mod dar;
mod dar_rules;
mod dar_session;
mod dc2_units;
mod evaluate;
mod expand_xor;
mod factor;
mod fanin_view;
mod fraig_session;
mod frozen;
mod isop;
mod mockturtle;

mod net;
mod network;
mod network_time;
mod odd_xor;
mod open_cost;
mod par_sweep;
mod parallel_scans;
mod parity;
mod pins;
mod plain;
mod ports_roles;
mod proc_stat;
mod rebuild_session;
mod recipe;
mod recipe_time;
mod refactor;
mod refactor_session;
mod reopen_parity;
mod resub;
mod reverse_scan;
mod rewrite_scale;
mod rewrite_session;
mod rwr;
mod rwr_bank;
mod script_parity;
mod script_session;
mod session_inputs;
mod sop_balance;
mod strash;
mod strash_time;
mod sweep;
mod sweep_cert;
mod topo;
mod tt;
mod xor_readers;
