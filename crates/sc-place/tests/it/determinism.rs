//! Bit identity of global placement across thread counts and repeated runs.

#![allow(
    clippy::unwrap_used,
    clippy::manual_assert_eq,
    reason = "tests; `assert_eq!` on bit vectors would print megabytes"
)]

use crate::common;

use common::{design, model, synthetic};
use sc_kernel::{Env, run_at};
use sc_place::gp::{GpResult, Init, global};
use sc_place::knobs::GlobalKnobs;
use sc_place::{GpState, PlaceModel};

/// The bits of every position, the iteration count, the overflow, the backtracks and every
/// metric of a run.
fn bits(m: &PlaceModel, threads: usize) -> (Vec<u64>, usize) {
    run_at(threads, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        let r: GpResult = global(m, Init::Center, &GlobalKnobs::default(), None, &mut env).unwrap();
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
