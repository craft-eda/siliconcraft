//! The integration tests of `sc-app`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod adder_truth;
mod analysis_flow;
mod analysis_steps;
mod bit_objects;
mod buffer_blocks;
mod cmd_io_bookshelf;
mod cmd_io_cell_models;
mod cmd_io_def;
mod cmd_io_def_lef_only;
mod cmd_io_library;
mod cmd_io_sdc;
mod cmd_io_verilog;
mod cmd_io_word;
mod cmd_synth_tie_tests;
mod command_history;
mod command_rollback;
mod common;
mod cts_build;
mod def_use;
mod design_block;
mod dft_check;
mod dft_insert;
mod dft_proof;
mod dft_reorder;
mod dft_stil;
mod execute;
mod finish_decap_lef;
mod finish_fillers;
mod finish_io;
mod finish_rows;
mod flatten_sky130;
mod flatten_writeback;
mod floorplan_blockage;
mod floorplan_tracks;
mod frontend_commands;
mod fuse_drift;
mod guard;
mod interactive_session;
mod io_bytes;
mod io_cells;
mod io_die_core;
mod io_gds;
mod io_gds_chunks;
mod io_pin_check;
mod io_rules;
mod io_sdf;
mod io_write_sdc;
mod kit_floorplan;
mod lib_corners;
mod macro_place;
mod nested_params;
mod netlist_stats;
mod occurrence_walk;
mod openroad_pad;
mod opt_buffer;
mod opt_buffer_rows;
mod opt_buffer_trees;
mod opt_design_rules;
mod opt_dont_touch;
mod opt_edit;
mod opt_place_changed;
mod opt_rebuffer;
mod opt_remap_timing;
mod opt_remove;
mod opt_repair;
mod opt_repair_hold;
mod opt_repair_timing;
mod opt_signoff;
mod opt_stores;
mod opt_trial_def;
mod parasitics_commands;
mod pdn_ring;
mod pdn_sky130;
mod phases;
mod pin_demand;
mod pin_role_users;
mod place_congestion;
mod place_global_rows;
mod place_macros;
mod place_macros_re2map;
mod place_pads;
mod place_pins_macros;
mod place_resume;
mod place_routability;
mod place_sky130;
mod place_split_ties;
mod power_scenario;
mod query_steps;
mod route_antenna;
mod route_antenna_repair;
mod route_check;
mod route_detailed;
mod route_detailed_blocked;
pub(crate) mod route_diodes;
mod route_eco;
mod route_estimate;
mod route_generated_vias;
mod route_global;
mod route_map;
mod route_must_join;
mod route_pin_access;
mod route_read_guides;
mod route_repair_antennas;
mod route_repair_setup;
mod route_rows;
mod route_supply;
mod route_via_in_pin;
mod rtl_library_cell;
mod runner;
mod scoped_round_digest;
mod script;
mod sink_rtl;
mod stream;
mod synth_array_reg;
mod synth_blocks;
mod synth_check;
mod synth_clock_gate;
mod synth_datapath;
mod synth_expand_array_get;
mod synth_golden_new_ops;
mod synth_logic_opt;
mod synth_lower;
mod synth_map;
mod synth_remove_unread;
mod synth_remove_unread_flow;
mod synth_seq_sweep;
mod timing_blocks;
mod timing_driven;
mod timing_scenarios;
mod timing_sync;
mod trial_blocks;
mod trial_placement;
mod upf;
mod verilog_def;
mod wire_ratio;
mod wire_table_callers;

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
