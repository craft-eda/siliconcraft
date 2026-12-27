//! The bounds of the agreement tests.
//!
//! A reasonable bound for an estimate that ranks moves is an error of at most 5 ps at the 95th
//! percentile and 15 ps at the worst, and no move whose estimated gain is above 1 ps that loses
//! more than 1 ps. The estimates of today break it; each constant below is the error measured on
//! the fixtures of `fixture.rs` (seeds 0 to 59, two timer settings, `correlate` with no wires and with Steiner wires and the capacitance of the kit's table by net length, the larger of the two),
//! rounded up a little, so the test fails when an estimate gets worse. The errors are in ps; a
//! flip is a move with an estimated gain above 1 ps whose cone trial loses more than 1 ps.
//!
//! The Steiner fixtures run the resistance per segment of the layers: the timer and the cone
//! trial pay the via stacks of each path, so the absolute delays, and with them the errors of
//! the estimates on nets with several sinks, are larger than with a rate per um alone.

use super::kinds::Bound;

/// Resize up.
pub const UP: Bound = Bound {
    p95: 84.0,
    worst: 306.0,
    flips: 360,
};

/// Resize down.
pub const DOWN: Bound = Bound {
    p95: 46.0,
    worst: 83.0,
    flips: 27,
};

/// The size of a flop, by timer setting.
pub fn flop(wire: &str) -> Bound {
    match wire {
        "none" => Bound {
            p95: 6.0,
            worst: 6.0,
            flips: 1,
        },
        "steiner" => Bound {
            p95: 9.0,
            worst: 68.0,
            flips: 5,
        },
        _ => panic!("no flop bound for the wire model `{wire}`"),
    }
}

/// The split of a load.
pub const SPLIT: Bound = Bound {
    p95: 38.0,
    worst: 195.0,
    flips: 2,
};

/// The swap of two input pins.
pub const SWAP: Bound = Bound {
    p95: 15.6,
    worst: 28.5,
    flips: 3,
};

/// An upsize whose side input is on a net that other sinks share.
pub const SIDE_LOAD: Bound = Bound {
    p95: 126.0,
    worst: 195.0,
    flips: 25,
};

/// A resize of a driver whose net has two other sinks or more.
pub const OTHER_SINKS: Bound = Bound {
    p95: 112.0,
    worst: 306.0,
    flips: 160,
};

/// Stages with two resizes or more where the estimate picks a move the timer ranks lower, at
/// the most over the two timer settings.
pub const WRONG_PICKS: usize = 122;

/// The largest slack in ps the timer gains by its own pick over the pick of the estimate.
pub const REGRET_PS: f64 = 94.0;
