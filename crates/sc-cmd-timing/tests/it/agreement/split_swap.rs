//! The split of a load and the swap of two input pins.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use super::bounds::{SPLIT, SWAP};
use super::kinds::{WIRES, check, splits, swaps};

#[test]
fn split_agrees_with_the_cone_trial() {
    for w in WIRES {
        check(&format!("split {w}"), &splits(w), SPLIT);
    }
}

/// The trial of the cone takes no pin swap, so the swap is committed and the timer built again.
#[test]
fn pin_swap_agrees_with_a_commit() {
    for w in WIRES {
        check(&format!("swap {w}"), &swaps(w), SWAP);
    }
}
