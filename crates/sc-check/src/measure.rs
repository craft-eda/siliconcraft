//! The cost of the graph of the simulation of a cut, built and run apart (ignored: a measurement,
//! Linux only). Run each case in a process of its own, for its peak memory:
//! `SC_CHECK_CASE=broad16 SC_CHECK_THREADS=16 cargo nextest run --release -p sc-check --lib
//! --run-ignored only --no-capture measure_graph`. The first simulation as the checks call it
//! (graph and values) is `measure_simulate` in `tests/it/measure_check.rs`, which runs on any
//! checkout. The modules and cases are in `tests/it/measure_gen.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::sync::Arc;

use craft_kernel::run_at;

use crate::cut::comb_cut;
use crate::index::LocalIndex;
use crate::patterns::patterns;
use crate::sim::{SimGraph, check_cut};

#[path = "../tests/it/measure_gen.rs"]
mod shared;

#[test]
#[ignore = "a measurement"]
fn measure_graph() {
    let threads = shared::threads();
    for case in shared::chosen() {
        let (ir, m) = shared::module(case.shape);
        let cut = comb_cut(&ir, m);
        let pats = patterns(1, u32::try_from(cut.inputs.len()).unwrap(), case.words);
        let nodes = ir.nodes_of(m).len();
        let ix = Arc::new(LocalIndex::new(&ir, m));
        let topo = check_cut(&ir, &ix, &cut, &pats).unwrap();
        let (cpu0, hwm0) = shared::usage();
        let load = shared::load();
        // The build: one graph per call, as the first simulation of a check builds it.
        let (wall, graph) = run_at(threads, || {
            let t = std::time::Instant::now();
            let mut last = None;
            for _ in 0..case.calls {
                last = Some(SimGraph::new(&ix, &ir, &topo, &cut).unwrap());
            }
            (t.elapsed().as_secs_f64(), last.unwrap())
        })
        .unwrap();
        let (cpu1, hwm1) = shared::usage();
        println!(
            "{} build nodes {nodes} threads {threads}: wall {:.3} ms/call, cpu {:.3} s total, \
             peak RSS before {hwm0:.0} MiB after {hwm1:.0} MiB, load before {load}",
            case.name,
            1e3 * wall / case.calls as f64,
            cpu1 - cpu0,
        );
        // The run on that graph: what a replay of counterexamples costs.
        let load = shared::load();
        let (wall, v) = run_at(threads, || {
            let t = std::time::Instant::now();
            let mut last = None;
            for _ in 0..case.calls {
                last = Some(graph.run(&pats).unwrap());
            }
            (t.elapsed().as_secs_f64(), last.unwrap())
        })
        .unwrap();
        let (cpu2, hwm2) = shared::usage();
        let mut sum = 0u64;
        for (i, n) in ir.nodes_of(m).iter().enumerate() {
            if let Some(r) = v.node(*n) {
                sum = sum.rotate_left(5) ^ r.iter().fold(i as u64, |a, &x| a.wrapping_mul(31) ^ x);
            }
        }
        println!(
            "{} run nodes {nodes} words {} threads {threads}: wall {:.3} ms/call, cpu {:.3} s total, \
             peak RSS after {hwm2:.0} MiB, check {sum:016x}, load before {load}",
            case.name,
            case.words,
            1e3 * wall / case.calls as f64,
            cpu2 - cpu1,
        );
    }
}
