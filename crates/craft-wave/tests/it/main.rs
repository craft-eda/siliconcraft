#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_is_multiple_of,
    clippy::collapsible_if,
    clippy::map_unwrap_or,
    clippy::too_many_lines,
    clippy::format_push_string,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::type_complexity,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::semicolon_if_nothing_returned,
    clippy::assertions_on_result_states,
    clippy::too_many_arguments,
    clippy::format_collect,
    reason = "test helpers unwrap, the oracle and the generators are long, and the measure tests print floats"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod activity;
mod common;
mod constructs;
mod fst_build;
mod fst_chains;
mod fst_malformed;
mod fst_sections;
mod fuzz;
mod generated;
mod malformed;
mod measure;
mod names;
mod sample;
mod semantics;
mod vcd_fst;
