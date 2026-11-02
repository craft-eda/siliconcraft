//! The integration tests of `sc-app`: one binary, one module per former test file.

mod common;
mod execute;
mod flatten_sky130;
mod flatten_writeback;
mod frontend_commands;
mod live;
mod nested_params;
mod place_resume;
mod place_sky130;
mod query_steps;
mod rtl_library_cell;
mod runner;
mod synth_check;
mod synth_logic_opt;
mod synth_lower;
mod synth_map;
mod synth_remove_unread;
mod synth_remove_unread_flow;
mod timing_driven;
mod verilog_def;
