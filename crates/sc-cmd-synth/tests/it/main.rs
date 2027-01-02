//! Integration tests of `sc-cmd-synth` that are Rust, not cases: the codes of the pass test host.

#![allow(
    dead_code,
    reason = "the checks are shared with the case binary of `sc-synth`"
)]

#[path = "../../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;

mod clock_gate_report;
mod collect;
mod downto;
mod host_codes;
#[path = "../../../craft-astli/tests/it/libs.rs"]
mod libs;
mod pass_cases;
mod uniquify_check;
