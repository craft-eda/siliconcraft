//! Per-rule tests of registers, resets and clocks (filled with the sequential rules).
//! The `check_*` functions of the sequential rules (filled by Task 18). Planned tests for the
//! control order of a register (asynchronous reset over synchronous reset over enable):
//!
//! - `reg_async_reset_beats_sync_reset_and_enable`
//! - `reg_sync_reset_beats_enable`
//! - `reg_sync_reset_loads_at_the_next_step_with_enable_low`
//! - `reg_enable_low_holds_without_reset`
//! - `reg_async_reset_x_merges_reset_value_with_held_or_next`
//! - `reg_unreset_dual_starts_x_two_valued_starts_free`
