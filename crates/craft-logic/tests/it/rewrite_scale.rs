//! `rewrite` does work in proportion to the gates: the entries the replace cascade pops
//! (`Aux::cascade_pops`) and the entries the open touches (`Aux::open_work`), counted as work, not
//! time, so the bound holds on any machine.
//!
//! The cases are the seeded random AIG of `network_time` (`gen:N`) below the size at which its
//! cascade explodes, and the dense net of `open_cost`. `Abc_AigReplace` has no limit on the
//! replacements that a collapse schedules, and neither does the port (same results node for
//! node): on `gen:150000` ABC's `rewrite` did not finish in 170 s, on `gen:125000` it took 1.3 s.
//! The generator makes such inputs; the two cva6 bodies measured do not (112k and 187k ANDs:
//! 0.7 s and 2.0 s in ABC, 0.5 s and 0.7 s here, the same AND count). The sizes here stay below
//! that size.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::BitIr;
use craft_bit::aiger::aig_to_module;
use craft_bit::flat::Serial;
use craft_logic::net::from_aig;
use craft_logic::prelude::*;
use craft_logic::rwr::{RewriteParams, rewrite_in};
use craft_logic::{BitNet, Faults};

const PLAIN: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: false,
};

/// The work of the open and one `rewrite` of the case and the gates it had.
fn work(ir: &mut BitIr, m: craft_bit::BModuleId, f: Faults) -> u64 {
    let (mut net, _) = BitNet::open_scratch_with(ir, m, &Serial, f).unwrap();
    rewrite_in(&mut net, PLAIN);
    net.aux().cascade_pops() + net.aux().open_work()
}

fn generated(gates: usize) -> (BitIr, craft_bit::BModuleId) {
    let aig = craft_aiger::read(&super::network_time::gen_aag(gates, 7), "gen").unwrap();
    let x = from_aig(&aig).unwrap();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").unwrap();
    (ir, m)
}

/// The most entries for each gate: measured 0.00 to 0.1 (the cascade pops only the entries of
/// collapses; the open touches each gate a few times).
const WORK_PER_GATE: u64 = 10;

fn linear(f: Faults) -> Vec<(usize, u64)> {
    [10_000, 20_000, 40_000, 80_000]
        .iter()
        .map(|&n| {
            let (mut ir, m) = generated(n);
            (n, work(&mut ir, m, f))
        })
        .collect()
}

#[test]
fn rewrite_of_a_random_aig_does_work_in_proportion_to_the_gates() {
    let rows = linear(Faults::default());
    for &(n, w) in &rows {
        assert!(w <= WORK_PER_GATE * n as u64, "{w} entries for {n} gates");
    }
    // doubling the gates at most doubles the work, with slack for the random cascade sizes: a
    // quadratic cost multiplies it by four
    for p in rows.windows(2) {
        assert!(p[1].1 <= 3 * p[0].1.max(p[0].0 as u64), "{p:?}");
    }
}

#[test]
fn rewrite_of_a_dense_net_of_ties_does_work_in_proportion_to_the_gates() {
    for (seed, n, window) in [(1, 3000, 3), (2, 30_000, 16)] {
        let (mut ir, m) = super::open_cost::dense(seed, 12, n, window);
        let w = work(&mut ir, m, Faults::default());
        assert!(w <= WORK_PER_GATE * n as u64, "{w} for {n} gates");
    }
}

#[test]
fn the_cascade_open_fails_the_bound_on_the_dense_net() {
    // the mutation: every merge of the open through the cascade of `replace` (the work is read
    // before the rewrite, which would run on a network that the cascade left)
    let f = Faults {
        open_by_cascade: true,
        ..Faults::default()
    };
    let (mut ir, m) = super::open_cost::dense(7, 12, 2500, 16);
    let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, f).unwrap();
    let w = net.aux().cascade_pops() + net.aux().open_work();
    assert!(w > WORK_PER_GATE * 2500, "{w} entries for 2500 gates");
}
