//! The rebuild in place itself: the copy of `aig_dup_dfs` on a session keeps the function, the
//! XOR rows and the roles; its cost is linear in the outputs; and a sweep that stops half way
//! leaves the session as it was.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::BitIr;
use craft_bit::flat::Serial;
use craft_kernel::Job;
use craft_logic::fraig::{FraigParams, fraig_in};
use craft_logic::inc::IncAig;
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, Kind, OutSlot, Reader, StrashKey, SweepError};

use super::rewrite_session::{committed_ir_is_valid, ensure, kept, net, roles_of};

/// `aig_dup_dfs` on random modules with XOR rows, two regions and roles: the function, the roles
/// and the order are kept, and the XOR rows are copied, not read as free inputs.
#[test]
fn a_copy_in_the_order_of_a_walk_keeps_the_function_the_xor_rows_and_the_roles() {
    let mut xors = 0;
    for seed in 1..=40_u64 {
        let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
        let mut ir = n.ir.clone();
        let done = {
            let (mut s, _) = BitNet::open(&mut ir, n.m, &Serial).unwrap();
            s.aig_dup_dfs();
            s.commit().unwrap().1
        };
        kept(&n.ir, &ir, n.m).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(done.roles_dropped, 0, "seed {seed}");
        assert_eq!(roles_of(&ir, n.m).len(), n.roles, "seed {seed}");
        xors += ir
            .nodes_of(n.m)
            .iter()
            .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == craft_bit::NodeKind::Xor)
            .count();
    }
    assert!(xors > 50, "{xors} XOR rows");
}

/// One output after each gate of a chain: the copy puts each output after the gates made before
/// it, with one prefix count, so the cost is linear in the outputs (a count of the nodes for each
/// output would be 10^10 steps here and never end).
#[test]
fn the_positions_of_the_outputs_are_made_in_linear_time() {
    const N: u32 = 100_000;
    let mut a = IncAig::new(2);
    let (x, y) = (a.input(0), a.input(1));
    let mut g = a.and(x, y);
    let mut slots = Vec::new();
    for k in 0..N {
        slots.push(a.push_output(g));
        g = a.and(g, if k % 2 == 0 { x.not() } else { y });
    }
    a.aig_dup_dfs();
    // output k is made after the k + 1 gates that its cone has: ABC's number of the last gate
    // counts the outputs made before it
    let last = a.num_ids() - 1;
    assert_eq!(a.abc_id(last), last + (N - 1), "{} ids", a.num_ids());
}

/// A sweep that stops at its first proof (a job with no budget) leaves the session as it was: the
/// gates are the old ones, the table finds each of them, the outputs and roles are in place, and
/// the function is kept.
#[test]
fn a_sweep_that_stops_half_way_leaves_the_session_as_it_was() {
    let mut stopped = 0;
    for seed in 1..=30_u64 {
        let n = net(seed * 6007, 6, 120, 6, true);
        let mut ir = n.ir.clone();
        {
            let (mut s, _) = BitNet::open(&mut ir, n.m, &Serial).unwrap();
            s.cleanup();
            if !s.aux().topo() {
                s.renumber();
            }
            let before: Vec<_> = (0..s.num_ids()).map(|i| s.gate_of(i)).collect();
            let outs: Vec<_> = (0..s.num_outputs()).map(|k| s.output(k)).collect();
            let job = Job::new(Some(0));
            match fraig_in(&mut s, &FraigParams::default(), &job) {
                Err(SweepError::Job(d)) => assert_eq!(d.code().as_str(), "KRN0002"),
                Ok(_) => continue,
                Err(e) => panic!("{e}"),
            }
            stopped += 1;
            // `cleanup` ran first, so only the gates the session had are compared
            for (id, g) in before.iter().enumerate() {
                let id = id as u32;
                assert_eq!(s.gate_of(id), *g, "seed {seed} node {id}");
                if let Some(g) = g {
                    let key = match g.kind {
                        Kind::And => StrashKey::and(g.fanins[0], g.fanins[1], g.tag),
                        Kind::Xor => StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0,
                    };
                    assert!(s.hash_lookup(&key).is_some(), "seed {seed}: no key of {id}");
                }
            }
            for (k, o) in outs.iter().enumerate() {
                assert_eq!(s.output(k as u32), *o, "seed {seed} output {k}");
                assert!(
                    s.fanouts(o.node())
                        .to_vec()
                        .contains(&Reader::Out(OutSlot(k as u32))),
                    "seed {seed}: output {k} is not a reader of its driver"
                );
            }
            // the session is usable: another command runs on it and the commit is valid
            craft_logic::balance::balance_in(&mut s, craft_logic::BalanceParams::default());
            let done = s.commit().unwrap().1;
            assert_eq!(done.roles_dropped, 0, "seed {seed}");
        }
        committed_ir_is_valid(&ir, n.m).unwrap();
        ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost").unwrap();
        kept(&n.ir, &ir, n.m).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    }
    assert!(stopped >= 10, "{stopped} sweeps stopped");
    let _ = (BitIr::new(), Faults::default());
}
