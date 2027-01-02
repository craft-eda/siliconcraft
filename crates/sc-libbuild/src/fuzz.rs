//! Fuzz entry points of the lib build, and the tests that run the seeds through them.

use crate::bus::{self, MAX_CELL_PINS, MAX_MEMBERS};
use crate::ctx::Ctx;

/// Reads `data` as Liberty and expands its buses and bundles.
///
/// # Panics
///
/// When the expansion panics, makes more pins than the limit allows, or keeps a bus order with
/// more members than the limit.
pub fn bus_expansion(data: &[u8]) {
    let Ok((lib, _)) = craft_liberty::read(data, "fuzz.lib") else {
        return;
    };
    let mut ctx = Ctx::new();
    let (out, orders) = bus::expand(&lib, "fuzz.lib", &mut ctx);
    let _ = ctx.finish();
    for (before, after) in lib.cells.iter().zip(&out.cells) {
        assert!(after.pins.len() <= before.pins.len() + MAX_CELL_PINS);
    }
    for o in &orders {
        assert!(o.members.len() <= MAX_MEMBERS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Liberty seeds of `sc-io`, whole and cut at every 5th byte, and with one byte of
    /// every 11th position changed: a fixed set, no randomness.
    #[test]
    fn the_seeds_and_their_edits_do_not_break_the_expansion() {
        for seed in craft_liberty::fuzz::SEEDS_LIBERTY {
            let b = seed.as_bytes();
            bus_expansion(b);
            for cut in (0..b.len()).step_by(5) {
                bus_expansion(&b[..cut]);
            }
            for at in (0..b.len()).step_by(11) {
                for &byte in b"09-[:}" {
                    let mut c = b.to_vec();
                    c[at] = byte;
                    bus_expansion(&c);
                }
            }
        }
    }

    #[test]
    fn huge_and_extreme_numbers_are_refused_not_followed() {
        for text in [
            "library (l) { type (t) { bit_width : 99999999999; bit_from : 0; } cell (c) { bus (d) { bus_type : t; } } }",
            "library (l) { type (t) { bit_from : 9223372036854775807; bit_to : 0; } cell (c) { bus (d) { bus_type : t; } } }",
            "library (l) { type (t) { bit_width : 2; bit_from : 1; } cell (c) { bus (d) { bus_type : t; pin (d[-9223372036854775808:9223372036854775807]) { } } } }",
        ] {
            bus_expansion(text.as_bytes());
        }
    }
}
