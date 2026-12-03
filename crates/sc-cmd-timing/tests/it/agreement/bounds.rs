//! The bounds of the agreement tests.
//!
//! A reasonable bound for an estimate that ranks moves is an error of at most 5 ps at the 95th
//! percentile and 15 ps at the worst, and no move whose estimated gain is above 1 ps that loses
//! more than 1 ps. The estimates of today break it; each constant below is the error measured on
//! the fixtures of `fixture.rs` (seeds 0 to 59, three timer settings, the largest of the three),
//! rounded up a little, so the test fails when an estimate gets worse. The errors are in ps; a
//! flip is a move with an estimated gain above 1 ps whose cone trial loses more than 1 ps.

use super::kinds::Bound;

/// Resize up.
pub const UP: Bound = Bound {
    p95: 60.0,
    worst: 285.0,
    flips: 885,
};

/// Resize down.
pub const DOWN: Bound = Bound {
    p95: 43.0,
    worst: 99.0,
    flips: 50,
};

/// The size of a flop, by timer setting. With `timing.delay_calc = correlate` the median error of
/// an upsize is 68 ps.
pub fn flop(wire: &str) -> Bound {
    match wire {
        "none" => Bound {
            p95: 18.0,
            worst: 39.0,
            flips: 22,
        },
        "steiner" => Bound {
            p95: 16.0,
            worst: 19.0,
            flips: 25,
        },
        _ => Bound {
            p95: 110.0,
            worst: 122.0,
            flips: 32,
        },
    }
}

/// The split of a load.
pub const SPLIT: Bound = Bound {
    p95: 20.0,
    worst: 94.0,
    flips: 3,
};

/// The swap of two input pins.
pub const SWAP: Bound = Bound {
    p95: 15.0,
    worst: 28.0,
    flips: 3,
};

/// An upsize whose side input is on a net that other sinks share.
pub const SIDE_LOAD: Bound = Bound {
    p95: 92.0,
    worst: 178.0,
    flips: 30,
};

/// A resize of a driver whose net has two other sinks or more.
pub const OTHER_SINKS: Bound = Bound {
    p95: 74.0,
    worst: 285.0,
    flips: 240,
};

/// Stages with two resizes or more where the estimate picks a move the timer ranks lower, at
/// the most over the three timer settings.
pub const WRONG_PICKS: usize = 122;

/// The largest slack in ps the timer gains by its own pick over the pick of the estimate.
pub const REGRET_PS: f64 = 115.0;
