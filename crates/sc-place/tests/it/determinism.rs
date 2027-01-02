//! Bit identity of global placement across thread counts and repeated runs.

#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    reason = "tests; `assert_eq!` on bit vectors would print megabytes"
)]

use crate::common;

use common::{design, model, synthetic, synthetic_at};
use craft_kernel::{Env, run_at};
use sc_place::gp::{GpResult, Init, global};
use sc_place::knobs::GlobalKnobs;
use sc_place::{GpState, PlaceModel};

/// The bits of every position, the iteration count, the overflow, the backtracks and every
/// metric of a run.
fn bits(m: &PlaceModel, threads: usize) -> (Vec<u64>, usize) {
    bits_with(m, threads, &GlobalKnobs::default())
}

/// [`bits`] with the knobs `k`.
fn bits_with(m: &PlaceModel, threads: usize, k: &GlobalKnobs) -> (Vec<u64>, usize) {
    run_at(threads, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        let r: GpResult = global(m, Init::Center, k, None, &mut env).unwrap();
        let (_, met) = env.events.take_sorted();
        let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
        out.push(r.tau.to_bits());
        out.extend(r.backtracks.iter().map(|&b| u64::from(b)));
        out.extend(met.iter().map(|x| x.value.to_bits()));
        (out, r.iters)
    })
    .unwrap()
}

fn design_20k() -> PlaceModel {
    model(&design(&synthetic(20_000, 5))).0
}

#[test]
fn global_bits_1_8_16() {
    let m = design_20k();
    assert_eq!(GpState::new(&m, 0).movable.len(), 20_000);
    let one = bits(&m, 1);
    assert!(one.1 > 10, "{}", one.1);
    assert!(one == bits(&m, 8), "8 threads");
    assert!(one == bits(&m, 16), "16 threads");
}

#[test]
fn repeat_runs_equal() {
    let m = design_20k();
    let a = bits(&m, 4);
    assert!(a == bits(&m, 4));
}

#[test]
fn global_bits_below_target_one() {
    // The overflow of the blocks (target density below 1) is summed per column of blocks on
    // the pool; its bits do not depend on the thread count either.
    let m = model(&design(&synthetic_at(3000, 5, 40))).0;
    let k = GlobalKnobs {
        target_density: 0.6,
        ..GlobalKnobs::default()
    };
    let one = bits_with(&m, 1, &k);
    assert!(one.1 > 10, "{}", one.1);
    assert!(one == bits_with(&m, 8, &k), "8 threads");
    assert!(one == bits_with(&m, 16, &k), "16 threads");
}
