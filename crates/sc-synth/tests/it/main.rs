//! The integration tests of `sc-synth`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod answer;
mod budget;
mod canon_compare;
mod canonicalise;
mod check;
mod check_clock_gate;
mod check_hold;
mod check_regcorr;
mod check_units;
mod clock_gate;
mod clock_gate_check;
mod clock_gate_rows;
mod clock_gate_share;
mod common;
mod controls;
mod cover;
mod cover_optimal;
mod cuts;
mod datapath;
mod delay;
mod dump;
mod equiv_record;
mod exact;
mod flat_sweep;
mod hold;
mod host;
mod import;
mod keep;
mod logic_opt;
mod lower;
mod lower_arith;
mod lower_measure;
mod lower_mul;
mod lower_scan;
mod lower_tree;
mod lut;
mod map;
mod matchlib;
mod matchlib_multi;
mod multi_cover;
mod multi_delay;
mod multi_pairs;
mod narrow;
mod narrow_facts;
mod narrow_rules;
mod net_region;
mod prefix;
mod regcorr;
mod repeater;
mod reuse;
mod rewrite_bit;
mod scan_check;
mod scan_map;
mod scope;
mod seq;
mod seq_relations;
mod share_exclusive;
mod specialise;
mod stored;
mod strash;
mod sweep;
mod value_numbering;
mod windows;
mod wires;
mod word;

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
