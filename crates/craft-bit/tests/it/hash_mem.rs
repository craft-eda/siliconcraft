//! The memory of `HashTable::build` (ignored, release, a measurement): the peak resident set above
//! the start of the build, for `SC_HASH_ITEMS` (default 20 million) distinct keys.
//!
//! `cargo nextest run --release -p craft-bit --run-ignored only --no-capture hash_build_peak`

#![allow(
    clippy::print_stdout,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    reason = "a measurement: the item count is below 2^31"
)]

use craft_bit::flat::Serial;
use craft_bit::hash::{HashTable, Key};

/// A field of `/proc/self/status` in kB.
fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

#[test]
#[ignore = "a measurement: release build"]
fn hash_build_peak() {
    let items: usize = std::env::var("SC_HASH_ITEMS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000_000);
    let rss0 = status_kb("VmRSS:");
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let (table, dups) = HashTable::build(&Serial, items, |i| {
        Some((Key::and(2 * i as u32, 2 * i as u32 + 1, 0), i as u32))
    });
    let peak = status_kb("VmHWM:").saturating_sub(rss0);
    let after = status_kb("VmRSS:").saturating_sub(rss0);
    println!(
        "HASH_BUILD items {items} dups {} len {} peak_above_start_kb {peak} table_kb {after}",
        dups.len(),
        table.len()
    );
}
