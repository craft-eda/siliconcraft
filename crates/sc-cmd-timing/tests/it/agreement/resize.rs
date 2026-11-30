//! Resize up and down, and the flop sizing of `size_sequential`.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use sc_opt::setup::Dir;

use super::bounds::{DOWN, UP, flop};
use super::kinds::{WIRES, check, resizes};

#[test]
fn resize_up_agrees_with_the_cone_trial() {
    for w in WIRES {
        check(&format!("up {w}"), &resizes(w, Dir::Up, false), UP);
    }
}

#[test]
fn resize_down_agrees_with_the_cone_trial() {
    for w in WIRES {
        check(&format!("down {w}"), &resizes(w, Dir::Down, false), DOWN);
    }
}

#[test]
fn flop_output_sizing_agrees_with_the_cone_trial() {
    for w in WIRES {
        check(&format!("flop up {w}"), &resizes(w, Dir::Up, true), flop(w));
        check(
            &format!("flop down {w}"),
            &resizes(w, Dir::Down, true),
            flop(w),
        );
    }
}
