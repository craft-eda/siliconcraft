//! The integration tests of `sc-synth`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod aig_estimate;
mod bit_objects;
mod booth_prove;
mod budget;
mod canonicalize;
mod canonicalize_compare;
mod check;
mod check_clock_gating;
mod check_scorr;
mod check_seq_constprop;
mod check_units;
mod clock_gating;
mod clock_gating_check;
mod clock_gating_rows;
mod clock_gating_share;
mod common;
mod cover;
mod cover_optimal;
mod csa_exact;
mod cuts;
mod datapath;
mod dce;
mod delay;
mod equiv_record;
mod exact;
mod expand_array_get;
mod expand_shiftx;
mod ff_extract;
mod flat_sweep;
mod flatten_array_reg;
mod golden_word;
mod gvn;
mod holds_kinds;
mod host;
mod import;
mod insert_ties;
mod keep;
mod keep_mark;
mod legalize_booth;
mod legalize_booth_choice;
mod legalize_booth_map;
mod legalize_dff;
mod logic_command;
mod logic_command_time;
mod lower;
mod lower_arith;
mod lower_macc;
mod lower_measure;
mod lower_mul;
mod lower_stage;
mod lower_tree;
mod lut;
mod macc_equiv;
mod map;
mod matchlib;
mod matchlib_multi;
mod memory_map;
mod multi_cover;
mod multi_delay;
mod multi_pairs;
mod net_region;
mod netlist;
mod pass_names;
mod pins;
mod prefix;
mod prefix_enum;
mod prefix_min;
mod prefix_profile;
mod prefix_published;
mod prefix_scan;
mod refactor_host;
mod repeater;
mod resource_share;
mod resub_host;
mod retype_array_reg;
mod rewrite_bit;
mod rewrite_bit_graph;
mod rewrite_host;
mod scan_check;
mod scan_map;
mod scope;
mod scorr;
mod seq;
mod seq_constprop;
mod seq_relations;
mod specialise;
mod sroa;
mod stored;
mod strash;
mod tdm;
mod tree_arrival;
mod tree_replay;
mod width_reduce;
mod width_reduce_facts;
mod width_reduce_rules;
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
