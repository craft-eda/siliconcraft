//! The structural hashing of a module with its second pass (`craft_logic::strash_module`): three-AND XOR
//! shapes become XOR gates, priced by the sharing of the inner ANDs; the readers of what the
//! recovery changed are hashed again, to a fixed point, in rounds; roles of arithmetic regions
//! follow the replacements. Every rule has a fault that fails a test; the result is the same at 1,
//! 8 and 16 threads; the function is checked by `craft-sim` and an `craft-sat` miter.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; literals read best as a, b, c; sizes are small"
)]

use craft_bit::aiger::module_to_aig;
use craft_bit::{ApplyFaults, BModuleId, BitBody, BitIr, Committed, Lit, NodeKind};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::run_at;
use craft_logic::inc::IncAig;
use craft_logic::{KernelPar, StrashFaults, StrashOpts, StrashRun, from_aig, strash_module_with};

use super::apply::Rng;
use super::body_strash::{
    Spec, counts, equal_by_miter, extend, extend_prefix, faulty, layered_net, module, module_of,
    random_net, table_holds,
};

/// The network of a module through the AIGER conversion and `from_aig`: the reference of the
/// tests does not go through `BitNet`.
fn xag_of(ir: &mut BitIr, m: BModuleId) -> IncAig {
    from_aig(&module_to_aig(ir, m).unwrap()).unwrap()
}

/// The function of the module before and after is the same, by `craft-sim` over fixed random
/// patterns.
fn same_function(before: &BitIr, after: &BitIr, m: BModuleId) -> bool {
    let rows = |ir: &BitIr| {
        let x = xag_of(&mut ir.clone(), m);
        let mut s = 0x9E37_79B9_7F4A_7C15_u64;
        let patterns: Vec<Vec<u64>> = (0..x.num_inputs())
            .map(|_| {
                (0..4)
                    .map(|_| {
                        s ^= s << 13;
                        s ^= s >> 7;
                        s ^= s << 17;
                        s
                    })
                    .collect()
            })
            .collect();
        x.simulate(&patterns)
    };
    rows(before) == rows(after)
}

fn opts() -> StrashOpts {
    StrashOpts::default()
}

/// Both passes on a copy, then commit.
fn run_with(
    ir: &BitIr,
    m: BModuleId,
    o: StrashOpts,
    faults: StrashFaults,
) -> (BitIr, StrashRun, Committed) {
    let mut c = ir.clone();
    let (rep, done) = {
        let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
        let r = strash_module_with(&mut body, &KernelPar, o, faults).unwrap();
        if !faulted(faults) {
            table_holds(&body).unwrap();
        }
        let (_, done) = body.commit_with(&KernelPar).unwrap();
        (r, done)
    };
    (c, rep, done)
}

/// Whether a fault is on (the table of a faulty run is not the table of the rules).
fn faulted(f: StrashFaults) -> bool {
    let a = f.apply;
    f.max_id_wins
        || f.wrong_constant
        || f.two_level_off
        || f.fold_across_tags
        || f.merge_across_tags
        || f.side_map_unread
        || f.drop_self_flip
        || f.xor_polarity_lost
        || f.skip_regions
        || f.recover_with_roles
        || f.pins_not_moved
        || f.price_ignores_sharing
        || f.recover_shared
        || f.no_rehash
        || f.single_recovery_round
        || f.made_always_remade
        || a.sweep_ignores_roles
        || a.stale_key_kept
        || a.no_sweep
        || a.slots_untranslated
        || a.no_loop_check
        || a.roles_not_moved
}

fn run(ir: &BitIr, m: BModuleId) -> (BitIr, StrashRun) {
    let (c, r, _) = run_with(ir, m, opts(), StrashFaults::default());
    (c, r)
}

/// The three ANDs of an XOR shape over `x` and `y`: `p = x & y`, `q = !x & !y`, and the top
/// `!p & !q`, which is `x ^ y`.
fn shape(ir: &mut BitIr, m: BModuleId, x: Lit, y: Lit) -> [Lit; 3] {
    let p = ir.and(m, x, y, None).unwrap();
    let q = ir.and(m, x.not(), y.not(), None).unwrap();
    let t = ir.and(m, p.not(), q.not(), None).unwrap();
    [p, q, t]
}

/// Nothing is left to do: a second run changes nothing.
fn is_fixed_point(ir: &BitIr, m: BModuleId) -> bool {
    let (again, r) = run(ir, m);
    let (p1, p2) = (r.pass1, r.pass2);
    let quiet = (p1.folded, p1.merged, p1.substituted, p1.flipped) == (0, 0, 0, 0)
        && (p2.recovered, p2.merged, p2.folded, p2.made, p2.swept) == (0, 0, 0, 0, 0);
    assert!(quiet && again.content_eq(ir), "{r:?}");
    true
}

fn with(f: impl Fn(&mut StrashFaults)) -> StrashFaults {
    faulty(f)
}

// ---- the shape ----

#[test]
fn a_three_and_xor_shape_becomes_one_xor() {
    let (ir, m) = module(2, |ir, m, i| {
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        vec![t]
    });
    assert_eq!(counts(&ir, m), (3, 0));
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 1));
    assert_eq!(rep.pass2.recovered, 1);
    assert_eq!(rep.pass2.made, 1);
    assert_eq!(rep.pass2.swept, 2, "the two inner ANDs leave with it");
    assert!(same_function(&ir, &after, m));
    assert!(is_fixed_point(&after, m));
}

#[test]
fn the_polarity_of_the_shape_is_kept_and_a_fault_that_drops_it_changes_the_function() {
    // x = !a, y = b: the top is `a xnor b`
    let (ir, m) = module(2, |ir, m, i| {
        let [_, _, t] = shape(ir, m, i[0].not(), i[1]);
        vec![t]
    });
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 1));
    assert!(same_function(&ir, &after, m));
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.xor_polarity_lost = true));
    assert_eq!(counts(&bad, m), (0, 1));
    assert!(!same_function(&ir, &bad, m));
}

#[test]
fn a_shape_with_one_shared_inner_and_is_recovered_and_keeps_that_and() {
    let (ir, m) = module(2, |ir, m, i| {
        let [p, _, t] = shape(ir, m, i[0], i[1]);
        vec![t, p]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (1, 1));
    assert_eq!(rep.pass2.recovered, 1);
    assert!(same_function(&ir, &after, m));
    // the fault that takes the shared AND for part of the shape replaces it by the XOR too
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.recover_shared = true));
    assert!(!same_function(&ir, &bad, m));
}

#[test]
fn a_shape_with_both_inner_ands_read_elsewhere_stays_and_the_fault_prices_it_as_private() {
    let (ir, m) = module(2, |ir, m, i| {
        let [p, q, t] = shape(ir, m, i[0], i[1]);
        vec![t, p, q]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (3, 0));
    assert_eq!(rep.pass2.recovered, 0);
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.price_ignores_sharing = true));
    assert_eq!(counts(&bad, m), (2, 1));
    // another price: an XOR that costs two ANDs is not worth one private inner AND
    let dear = StrashOpts {
        prices: craft_logic::Prices {
            and2: 1.0,
            xor2: 2.0,
        },
        ..opts()
    };
    let (ir1, m1) = module(2, |ir, m, i| {
        let [p, _, t] = shape(ir, m, i[0], i[1]);
        vec![t, p]
    });
    let (stays, _, _) = run_with(&ir1, m1, dear, StrashFaults::default());
    assert_eq!(counts(&stays, m1), (3, 0));
}

#[test]
fn a_shape_is_found_only_inside_one_region() {
    let (ir, m) = {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let (r0, r1) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
        let p = ir.and(m, a, b, r0).unwrap();
        let q = ir.and(m, a.not(), b.not(), r0).unwrap();
        let t = ir.and(m, p.not(), q.not(), r1).unwrap();
        ir.add_output(m, "o", 0, t).unwrap();
        (ir, m)
    };
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (3, 0), "the top is in another region");
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.fold_across_tags = true));
    assert_eq!(counts(&bad, m), (0, 1));
}

/// An array-read region (`RData` role on a gate of region 0, a `Row` role on an input): the twins
/// inside the region merge and the role follows, the twin in region 1 stays.
#[test]
fn twins_in_an_array_read_region_merge_with_their_role_and_the_twin_in_another_region_stays() {
    let r0 = DpRegionId::new(0);
    let (mut ir, m) = {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 1).unwrap();
        let (g0, g1) = (Some(r0), Some(DpRegionId::new(1)));
        let first = ir.and(m, a, b, g0).unwrap();
        let twin = ir.and(m, a, b, g0).unwrap();
        let other = ir.and(m, a, b, g1).unwrap();
        for (k, l) in [first, twin, other].into_iter().enumerate() {
            ir.add_output(m, "o", k as u32, l).unwrap();
        }
        (ir, m)
    };
    let nodes = ir.nodes_of(m);
    let (a, twin) = (Lit::new(nodes[0], false), Lit::new(nodes[3], false));
    ir.set_arith_ports(m, r0, vec![(Role::Row(0, 0), a), (Role::RData(0), twin)]);
    assert_eq!(counts(&ir, m), (3, 0));
    let (after, rep, _) = run_with(&ir, m, opts(), StrashFaults::default());
    assert_eq!(counts(&after, m), (2, 0), "{rep:?}");
    assert_eq!(rep.pass1.merged, 1);
    let ports = after.arith_ports(m, r0);
    assert_eq!(ports.len(), 2, "both roles are kept");
    let data = ports.iter().find(|(r, _)| *r == Role::RData(0)).unwrap().1;
    assert!(
        after.is_alive(data.node()),
        "the data role holds a live node"
    );
    assert_eq!(data.node(), nodes[2], "it moved to the twin that stays");
    assert!(same_function(&ir, &after, m));
    // the pass that left array regions alone merges nothing
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.skip_regions = true));
    assert_eq!(counts(&bad, m), (3, 0));
    // the pass that hashes across regions merges the twin of the other region too
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.merge_across_tags = true));
    assert_eq!(counts(&bad, m), (1, 0));
}

// ---- the rehash ----

/// `t` is the shape over `(a, b)`, `x` is `a ^ b` already; `t & c` and `x & c` are two gates
/// until `t` is replaced by `x`.
fn readers_of_a_recovered_xor() -> (BitIr, BModuleId) {
    module(3, |ir, m, i| {
        let x = ir.xor(m, i[0], i[1], None).unwrap();
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        let r1 = ir.and(m, t, i[2], None).unwrap();
        let r2 = ir.and(m, x, i[2], None).unwrap();
        vec![r1, r2]
    })
}

#[test]
fn the_readers_of_a_replaced_gate_merge_and_the_fault_leaves_them_apart() {
    let (ir, m) = readers_of_a_recovered_xor();
    assert_eq!(counts(&ir, m), (5, 1));
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (1, 1));
    assert_eq!(rep.pass2.merged, 1, "the readers");
    assert!(same_function(&ir, &after, m));
    assert!(is_fixed_point(&after, m));
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.no_rehash = true));
    assert_eq!(counts(&bad, m), (2, 1));
    assert!(same_function(&ir, &bad, m));
}

/// `S2` is a shape that exists only after `t` is replaced by `x`: `r2 = x & c` is its first
/// inner AND and `q2 = !t & !c` its second, so the recovery of `t` makes a second one possible.
/// With `dup`, `t & c` is also a gate (read by nothing): it is `r2` once `t` is replaced, so it
/// merges into it. Returns the module and `[t & c, r2]` (the first is `r2` without `dup`).
fn a_shape_made_by_a_merge(dup: bool) -> (BitIr, BModuleId, [Lit; 2]) {
    let mut keep = [Lit::from_raw(0); 2];
    let (ir, m) = module(3, |ir, m, i| {
        let x = ir.xor(m, i[0], i[1], None).unwrap();
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        let r2 = ir.and(m, x, i[2], None).unwrap();
        let q2 = ir.and(m, t.not(), i[2].not(), None).unwrap();
        let top2 = ir.and(m, r2.not(), q2.not(), None).unwrap();
        let d = if dup {
            ir.and(m, t, i[2], None).unwrap()
        } else {
            r2
        };
        keep = [d, r2];
        vec![top2]
    });
    (ir, m, keep)
}

#[test]
fn a_shape_that_a_merge_makes_is_recovered_in_a_later_round() {
    let (ir, m, _) = a_shape_made_by_a_merge(false);
    assert_eq!(counts(&ir, m), (6, 1));
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 2));
    assert_eq!(rep.pass2.rounds, 2);
    assert!(same_function(&ir, &after, m));
    assert!(is_fixed_point(&after, m));
    let (bad, rep2, _) = run_with(&ir, m, opts(), with(|f| f.single_recovery_round = true));
    assert_eq!(rep2.pass2.rounds, 1);
    assert_eq!(counts(&bad, m), (3, 1));
    assert!(same_function(&ir, &bad, m));
}

#[test]
fn a_two_level_fold_after_a_merge_is_found_and_the_fault_leaves_it() {
    // `d1 = t & c` becomes `x & c` when `t` is replaced by `x`, and `x & c` contradicts
    // `!x & c` one level below
    let (ir, m) = module(3, |ir, m, i| {
        let x = ir.xor(m, i[0], i[1], None).unwrap();
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        let d1 = ir.and(m, t, i[2], None).unwrap();
        let g = ir.and(m, x.not(), i[2], None).unwrap();
        vec![ir.and(m, d1, g, None).unwrap()]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 0), "{:?}", rep.pass2);
    assert!(same_function(&ir, &after, m));
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.two_level_off = true));
    assert_eq!(counts(&bad, m), (3, 1));
    assert!(same_function(&ir, &bad, m));
}

#[test]
fn nested_shapes_are_recovered_together() {
    // the top of one shape is an inner AND of the next
    let (ir, m) = module(2, |ir, m, i| {
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        let q = ir.and(m, t.not(), i[0].not(), None).unwrap();
        let p = ir.and(m, t, i[0], None).unwrap();
        let top = ir.and(m, p.not(), q.not(), None).unwrap();
        vec![top]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 2));
    // both recoveries make their XOR once: the second reads the replaced top and stays, as its
    // operand has a lower id than its own
    assert_eq!(
        (rep.pass2.recovered, rep.pass2.made),
        (2, 2),
        "{:?}",
        rep.pass2
    );
    assert_eq!(rep.pass2.rounds, 1);
    assert!(same_function(&ir, &after, m));
    assert!(is_fixed_point(&after, m));
    // a gate that is made again for each change would make a third one
    let (bad, rep2, _) = run_with(&ir, m, opts(), with(|f| f.made_always_remade = true));
    assert_eq!(rep2.pass2.made, 3, "the second XOR is made twice");
    assert_eq!(counts(&bad, m), (0, 2));
    assert!(same_function(&ir, &bad, m));
}

/// A module whose first row (local id 1) is a gate that the pass edits: the top of a shape over
/// `(a, !b)` (so its XOR is complemented), or with `inner` its first inner AND (so it is swept).
/// A second shape reads the top over `(top, c)`, so the XOR it makes reads an operand that a
/// complemented literal replaces and is made again.
fn gate_first(inner: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let g1 = ir.and(m, Lit::FALSE, Lit::TRUE, None).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 1).unwrap();
    let c = ir.add_input(m, "c", 2).unwrap();
    let t = if inner {
        // p = g1 = a & !b
        // (the operands are sorted after each call: the larger, the TRUE, goes first)
        ir.set_fanin(g1.node(), 1, b.not()).unwrap();
        ir.set_fanin(g1.node(), 0, a).unwrap();
        let q = ir.and(m, a.not(), b, None).unwrap();
        ir.and(m, g1.not(), q.not(), None).unwrap()
    } else {
        let p = ir.and(m, a, b.not(), None).unwrap();
        let q = ir.and(m, a.not(), b, None).unwrap();
        ir.set_fanin(g1.node(), 1, q.not()).unwrap();
        ir.set_fanin(g1.node(), 0, p.not()).unwrap();
        g1
    };
    let [_, _, top2] = shape(&mut ir, m, t, c);
    ir.add_output(m, "o", 0, top2).unwrap();
    (ir, m)
}

#[test]
fn a_made_gate_that_is_remade_leaves_no_placeholder_that_reads_an_edited_first_row() {
    for inner in [false, true] {
        let (ir, m) = gate_first(inner);
        let first = ir.nodes_of(m)[0];
        assert_eq!(ir.node_kind(first), NodeKind::And, "local id 1 is a gate");
        let (after, rep, _) = run_with(&ir, m, opts(), StrashFaults::default());
        // local id 1 is replaced (the top) or removed (the inner AND), and the XOR of the second
        // shape is made again over the complemented replacement of the first top
        assert!(!after.is_alive(first), "inner {inner}: local id 1 is gone");
        assert_eq!(counts(&after, m), (0, 2), "inner {inner}");
        assert_eq!(
            (rep.pass2.recovered, rep.pass2.made),
            (2, 3),
            "inner {inner}: {:?}",
            rep.pass2
        );
        assert!(same_function(&ir, &after, m), "inner {inner}");
    }
}

/// The nested tops of a shape whose inner ANDs read the inner ANDs of another: `t2` is the top
/// over `(a, b)`, `t1 = !t2 & !q1` the top over the complements of its inner ANDs, with
/// `q1 = p2 & q2`. `t2` is read only by `t1`, so when `t1` is replaced the XOR that replaces
/// `t2` has no reader left.
fn unread_replacement() -> (BitIr, BModuleId) {
    module(2, |ir, m, i| {
        let p2 = ir.and(m, i[0], i[1], None).unwrap();
        let q2 = ir.and(m, i[0].not(), i[1].not(), None).unwrap();
        let t2 = ir.and(m, p2.not(), q2.not(), None).unwrap();
        let q1 = ir.and(m, p2, q2, None).unwrap();
        let t1 = ir.and(m, t2.not(), q1.not(), None).unwrap();
        vec![t1]
    })
}

#[test]
fn a_made_replacement_that_nothing_reads_is_swept_and_the_counts_agree() {
    let (ir, m) = unread_replacement();
    let o = StrashOpts {
        two_level: false,
        prices: craft_logic::Prices {
            and2: 2.0,
            xor2: 1.0,
        },
        ..opts()
    };
    let (after, rep, _) = run_with(&ir, m, o, StrashFaults::default());
    assert!(same_function(&ir, &after, m), "{:?}", rep.pass2);
    // nothing the swept XOR read is kept for it: the inner ANDs of the first shape are read by
    // the XOR of the second and by nothing else
    assert_eq!(counts(&after, m), (2, 1), "{:?}", rep.pass2);
    assert!(rep.pass2.swept >= 1, "{:?}", rep.pass2);
    let (bad, _, _) = run_with(&ir, m, o, with(|f| f.apply.no_sweep = true));
    assert!(counts(&bad, m).0 > 2 || counts(&bad, m).1 > 1);
}

// ---- roles ----

fn role(ir: &mut BitIr, m: BModuleId, holder: Lit) -> DpRegionId {
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), holder)]);
    r
}

/// The literal of the role of the region after the pass, when its node is alive.
fn role_of(ir: &BitIr, m: BModuleId, r: DpRegionId) -> Lit {
    let ports = ir.arith_ports(m, r);
    assert_eq!(ports.len(), 1, "the role is kept");
    assert!(ir.is_alive(ports[0].1.node()), "the role holds a live node");
    ports[0].1
}

#[test]
fn a_role_on_the_top_moves_to_the_xor() {
    let mut tops = Vec::new();
    let (mut ir, m) = module(2, |ir, m, i| {
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        tops.push(t);
        vec![]
    });
    let r = role(&mut ir, m, tops[0]);
    let (after, rep, done) = run_with(&ir, m, opts(), StrashFaults::default());
    assert_eq!(rep.pass2.recovered, 1);
    assert_eq!(done.roles_dropped, 0);
    let l = role_of(&after, m, r);
    assert_eq!(after.node_kind(l.node()), NodeKind::Xor);
    assert!(!l.is_compl());
    let bad = with(|f| {
        f.apply = ApplyFaults {
            roles_not_moved: true,
            ..ApplyFaults::default()
        }
    });
    let (b, _, _) = run_with(&ir, m, opts(), bad);
    assert!(
        b.arith_ports(m, r).is_empty() || !b.is_alive(b.arith_ports(m, r)[0].1.node()),
        "the role stays on the dead top"
    );
}

#[test]
fn a_role_on_an_inner_and_leaves_the_shape_alone() {
    let mut ids = Vec::new();
    let (mut ir, m) = module(2, |ir, m, i| {
        let [p, _, t] = shape(ir, m, i[0], i[1]);
        ids = vec![p];
        vec![t]
    });
    let r = role(&mut ir, m, ids[0]);
    let (after, rep, done) = run_with(&ir, m, opts(), StrashFaults::default());
    assert_eq!(counts(&after, m), (3, 0));
    assert_eq!(rep.pass2.recovered, 0);
    assert_eq!(done.roles_dropped, 0);
    assert_eq!(role_of(&after, m, r), ids[0]);
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.recover_with_roles = true));
    assert_eq!(
        counts(&bad, m),
        (1, 1),
        "the shape is recovered under the role"
    );
}

#[test]
fn a_role_that_an_earlier_merge_moved_to_an_inner_and_leaves_the_shape_alone() {
    let (mut ir, m, keep) = a_shape_made_by_a_merge(true);
    // the role is on `t & c`, which is read by nothing: it merges into `r2` in the first round
    // and the role goes with it; the second shape has `r2` as an inner AND
    let r = role(&mut ir, m, keep[0]);
    let (after, rep, done) = run_with(&ir, m, opts(), StrashFaults::default());
    assert_eq!(rep.pass2.rounds, 1, "the second shape is refused");
    assert_eq!(done.roles_dropped, 0);
    assert_eq!(counts(&after, m), (3, 1));
    let l = role_of(&after, m, r);
    assert_eq!(after.node_kind(l.node()), NodeKind::And);
    assert!(same_function(&ir, &after, m));
    let (bad, _, _) = run_with(&ir, m, opts(), with(|f| f.pins_not_moved = true));
    assert_eq!(
        counts(&bad, m),
        (1, 2),
        "the shape is recovered over the role"
    );
}

#[test]
fn a_role_on_a_self_flipped_xor_resolves_to_its_complement() {
    // `xor(!a, b)` is a row with an odd parity: the open writes it as `a ^ b` with its readers
    // complemented, and the role follows
    let mut ids = Vec::new();
    let (mut ir, m) = module(2, |ir, m, i| {
        let g = ir.xor(m, i[0].not(), i[1], None).unwrap();
        let [_, _, t] = shape(ir, m, i[0], i[1]);
        ids = vec![g];
        vec![t]
    });
    let r = role(&mut ir, m, ids[0]);
    let (after, _, done) = run_with(&ir, m, opts(), StrashFaults::default());
    assert_eq!(done.roles_dropped, 0);
    let l = role_of(&after, m, r);
    assert_eq!(after.node_kind(l.node()), NodeKind::Xor);
    assert!(l.is_compl(), "the role names the complement of the row");
    assert!(same_function(&ir, &after, m));
    // nothing reads the XOR but the role: a sweep that ignores the role removes it
    let bad = with(|f| {
        f.apply = ApplyFaults {
            sweep_ignores_roles: true,
            ..ApplyFaults::default()
        }
    });
    let (b, _, _) = run_with(&ir, m, opts(), bad);
    assert!(
        b.arith_ports(m, r).is_empty() || !b.is_alive(b.arith_ports(m, r)[0].1.node()),
        "the sweep took the node of the role"
    );
}

// ---- function and fixed point ----

/// `gates` gates over a window of earlier signals; a third are XOR shapes (three ANDs, or an
/// XOR of the same operands made as a gate), so shapes, duplicates and merges after a recovery
/// are common.
fn shape_net(seed: u64, inputs: u32, gates: usize, outputs: usize) -> (BitIr, BModuleId) {
    module(inputs, |ir, m, ins| {
        let mut rng = Rng(seed | 1);
        let mut sig: Vec<Lit> = ins.to_vec();
        for _ in 0..gates {
            let lo = sig.len().saturating_sub(16);
            let pick = |rng: &mut Rng, sig: &[Lit]| {
                let l = sig[lo + rng.below(sig.len() - lo)];
                Lit::from_raw(l.raw() ^ rng.below(2) as u32)
            };
            let (a, b) = (pick(&mut rng, &sig), pick(&mut rng, &sig));
            let g = match rng.below(6) {
                0 | 1 if a.node() != b.node() => shape(ir, m, a, b)[2],
                2 => ir.xor(m, a, b, None).unwrap(),
                _ => ir.and(m, a, b, None).unwrap(),
            };
            sig.push(g);
        }
        (0..outputs)
            .map(|_| sig[ins.len() + rng.below(gates)])
            .collect()
    })
}

#[test]
fn random_networks_keep_their_function_by_a_miter_and_a_second_run_changes_nothing() {
    let mut recovered = 0;
    for seed in 1..=150_u64 {
        let (ir, m) = shape_net(seed * 6007, 6, 160, 10);
        let (after, rep) = run(&ir, m);
        recovered += rep.pass2.recovered;
        let (xa, xb) = (xag_of(&mut ir.clone(), m), xag_of(&mut after.clone(), m));
        assert!(equal_by_miter(&xa, &xb), "seed {seed}");
        assert!(same_function(&ir, &after, m), "seed {seed}");
        assert!(is_fixed_point(&after, m), "seed {seed}: not a fixed point");
        let (ir, m) = random_net(seed * 31, 6, 160, 10);
        let (after, _) = run(&ir, m);
        assert!(same_function(&ir, &after, m), "plain seed {seed}");
        assert!(is_fixed_point(&after, m), "plain seed {seed}");
    }
    assert!(
        recovered > 200,
        "{recovered} recoveries: the nets are too tame"
    );
}

#[test]
fn every_xag_of_up_to_four_gates_on_three_inputs_keeps_its_function_and_is_a_fixed_point() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let (cases, recovered) = (AtomicU64::new(0), AtomicU64::new(0));
    for gates in 1..=4_usize {
        let mut prefixes: Vec<Spec> = Vec::new();
        let depth = gates.min(2);
        let mut start = Spec::new();
        let mut collect = |s: &Spec| prefixes.push(s.clone());
        extend_prefix(depth, &mut start, &mut collect);
        let _ = craft_kernel::map_range(prefixes.len(), |p| {
            let mut spec = prefixes[p].clone();
            extend(gates, &mut spec, &mut |spec| {
                let (ir, m) = module_of(spec);
                let (after, rep) = run(&ir, m);
                cases.fetch_add(1, Ordering::Relaxed);
                recovered.fetch_add(u64::from(rep.pass2.recovered), Ordering::Relaxed);
                assert!(same_function(&ir, &after, m), "{spec:?}");
                assert!(is_fixed_point(&after, m), "{spec:?}: not a fixed point");
            });
        });
    }
    assert!(cases.into_inner() > 200_000);
    assert!(recovered.into_inner() > 50);
}

/// `n` shapes over pairs of 400 inputs, half of them next to an XOR of the same pair, each read
/// by a gate: the recoveries are many, the keys are shared and the rounds split into tasks.
fn wide_shapes(seed: u64, n: usize) -> (BitIr, BModuleId) {
    module(400, |ir, m, ins| {
        let mut rng = Rng(seed | 1);
        let mut outs = Vec::new();
        for k in 0..n {
            let a = ins[rng.below(ins.len())];
            let b = ins[rng.below(ins.len())];
            if a.node() == b.node() {
                continue;
            }
            let c = ins[k % ins.len()];
            let [p, _, t] = shape(ir, m, a, b);
            if rng.below(4) == 0 {
                outs.push(p);
            }
            outs.push(ir.and(m, t, c, None).unwrap());
            // an XOR that exists already: the readers of `t` and of it are equal gates once `t`
            // is replaced
            if rng.below(2) == 0 {
                let x = ir.xor(m, a, b, None).unwrap();
                outs.push(ir.and(m, x, c, None).unwrap());
            }
        }
        outs
    })
}

#[test]
fn the_rounds_split_into_tasks_and_the_result_is_the_same_at_1_8_and_16_threads() {
    let (ir, m) = wide_shapes(7, 6000);
    let want = run_at(1, || run(&ir, m)).unwrap();
    assert!(want.1.pass2.recovered > 3000, "{:?}", want.1.pass2);
    assert!(want.1.pass2.merged > 1000, "{:?}", want.1.pass2);
    for n in [8, 16] {
        let got = run_at(n, || run(&ir, m)).unwrap();
        assert!(got.0.content_eq(&want.0), "{n} threads: the IR");
        assert_eq!(got.1, want.1, "{n} threads: the report");
    }
    assert!(same_function(&ir, &want.0, m));
    assert!(is_fixed_point(&want.0, m));
    // a layered net with XORs and ANDs: the result does not depend on the thread count either
    let (ir, m) = layered_net(41, 10, 3000, 30);
    let want = run_at(1, || run(&ir, m)).unwrap();
    for n in [8, 16] {
        let got = run_at(n, || run(&ir, m)).unwrap();
        assert!(got.0.content_eq(&want.0), "{n} threads: the layered IR");
        assert_eq!(got.1, want.1, "{n} threads: the layered report");
    }
}

// ---- every three-AND shape whose operands are shared with other gates ----

/// An operand of a shape: an input literal, or an AND of two input literals (up to five gates
/// with the shape).
#[derive(Clone, Copy, Debug)]
enum Opd {
    In {
        i: u32,
        neg: bool,
    },
    And {
        i: u32,
        j: u32,
        pi: bool,
        pj: bool,
        neg: bool,
    },
}

impl Opd {
    /// The node of the operand, one number for each gate and input.
    fn node(self, n: u32) -> u32 {
        match self {
            Opd::In { i, .. } => i,
            Opd::And { i, j, pi, pj, .. } => {
                n + (i * n + j) * 4 + u32::from(pi) * 2 + u32::from(pj)
            }
        }
    }

    /// The inputs the operand reads, with the polarity of each.
    fn reads(self) -> Vec<(u32, bool)> {
        match self {
            Opd::In { i, neg } => vec![(i, !neg)],
            Opd::And { i, j, pi, pj, .. } => vec![(i, pi), (j, pj)],
        }
    }

    fn build(self, ir: &mut BitIr, m: BModuleId, ins: &[Lit]) -> Lit {
        let lit = |i: u32, neg: bool| {
            let l = ins[i as usize];
            if neg { l.not() } else { l }
        };
        match self {
            Opd::In { i, neg } => lit(i, neg),
            Opd::And { i, j, pi, pj, neg } => {
                let g = ir.and(m, lit(i, !pi), lit(j, !pj), None).unwrap();
                if neg { g.not() } else { g }
            }
        }
    }
}

fn operands(n: u32) -> Vec<Opd> {
    let mut v = Vec::new();
    for i in 0..n {
        for neg in [false, true] {
            v.push(Opd::In { i, neg });
        }
    }
    for i in 0..n {
        for j in i + 1..n {
            for pi in [false, true] {
                for pj in [false, true] {
                    for neg in [false, true] {
                        v.push(Opd::And { i, j, pi, pj, neg });
                    }
                }
            }
        }
    }
    v
}

/// Whether the two operands of the shape keep it: two different nodes, neither inside the
/// other, and no input read in both polarities (that inner AND would be 0).
fn shape_stays(x: Opd, y: Opd, n: u32) -> bool {
    if x.node(n) == y.node(n) {
        return false;
    }
    let (rx, ry) = (x.reads(), y.reads());
    let inside =
        |a: Opd, b: Opd| matches!(b, Opd::In { i, .. } if a.reads().iter().any(|r| r.0 == i));
    if (matches!(x, Opd::And { .. }) && inside(x, y))
        || (matches!(y, Opd::And { .. }) && inside(y, x))
    {
        return false;
    }
    !rx.iter()
        .any(|a| ry.iter().any(|b| a.0 == b.0 && a.1 != b.1))
}

/// A gate beside the shape: `read & input`, where `read` is an operand, an inner AND, either
/// polarity, of the shape.
#[derive(Clone, Copy, Debug)]
struct Extra {
    read: u32,
    neg: bool,
    i: u32,
    ineg: bool,
}

fn shape_module(n: u32, x: Opd, y: Opd, e: Option<Extra>) -> (BitIr, BModuleId) {
    module(n, |ir, m, ins| {
        let (x, y) = (x.build(ir, m, ins), y.build(ir, m, ins));
        let [p, q, t] = shape(ir, m, x, y);
        let mut outs = vec![t];
        if let Some(e) = e {
            let r = [x, y, p, q][e.read as usize];
            let r = if e.neg { r.not() } else { r };
            let i = ins[e.i as usize];
            let i = if e.ineg { i.not() } else { i };
            outs.push(ir.and(m, r, i, None).unwrap());
        }
        outs
    })
}

/// The function of every output over all the input rows (up to four inputs, one word).
fn truth_rows(ir: &BitIr, m: BModuleId, n: u32) -> Vec<Vec<u64>> {
    let x = xag_of(&mut ir.clone(), m);
    let patterns: Vec<Vec<u64>> = (0..n)
        .map(|i| {
            vec![
                (0..1u64 << n)
                    .filter(|k| k >> i & 1 == 1)
                    .fold(0, |w, k| w | 1 << k),
            ]
        })
        .collect();
    x.simulate(&patterns)
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|w| w & ((1u128 << (1u32 << n)) - 1) as u64)
                .collect()
        })
        .collect()
}

/// A second run changes nothing (the check of `is_fixed_point`, as a value).
fn is_quiet(ir: &BitIr, m: BModuleId) -> bool {
    let (again, r) = run(ir, m);
    let (p1, p2) = (r.pass1, r.pass2);
    (p1.folded, p1.merged, p1.substituted, p1.flipped) == (0, 0, 0, 0)
        && (p2.recovered, p2.merged, p2.folded, p2.made, p2.swept) == (0, 0, 0, 0, 0)
        && again.content_eq(ir)
}

/// What a shape case does under `faults`: the function is kept, a second run changes nothing, and
/// an XOR is made when the shape stays.
fn shape_case(
    n: u32,
    x: Opd,
    y: Opd,
    e: Option<Extra>,
    faults: StrashFaults,
) -> Result<(), String> {
    let (ir, m) = shape_module(n, x, y, e);
    let (after, _, _) = run_with(&ir, m, opts(), faults);
    if truth_rows(&ir, m, n) != truth_rows(&after, m, n) {
        return Err("the function changed".into());
    }
    if !is_quiet(&after, m) {
        return Err("not a fixed point".into());
    }
    if shape_stays(x, y, n) && counts(&after, m).1 == 0 {
        return Err("no XOR".into());
    }
    Ok(())
}

/// Every case of `n` inputs: the failures under `faults`, as text.
fn shape_cases(n: u32, faults: StrashFaults) -> (usize, Vec<String>) {
    let ops = operands(n);
    let mut extras: Vec<Option<Extra>> = vec![None];
    for read in 0..4 {
        for neg in [false, true] {
            for i in 0..n {
                for ineg in [false, true] {
                    extras.push(Some(Extra { read, neg, i, ineg }));
                }
            }
        }
    }
    let jobs: Vec<(Opd, Opd, Option<Extra>)> = ops
        .iter()
        .flat_map(|&x| ops.iter().map(move |&y| (x, y)))
        .filter(|(x, y)| x.node(n) < y.node(n))
        .flat_map(|(x, y)| extras.iter().map(move |&e| (x, y, e)))
        .collect();
    let fails = craft_kernel::map_range(jobs.len(), |k| {
        let (x, y, e) = jobs[k];
        shape_case(n, x, y, e, faults)
            .err()
            .map(|why| format!("{why}: {x:?} {y:?} {e:?}"))
    });
    (jobs.len(), fails.into_iter().flatten().collect())
}

#[test]
fn every_three_and_shape_over_shared_operands_is_recovered_and_a_fixed_point() {
    for n in [3, 4] {
        let (cases, fails) = shape_cases(n, StrashFaults::default());
        assert!(cases > 10_000, "{cases} cases");
        assert!(
            fails.is_empty(),
            "{} of {cases}: {:?}",
            fails.len(),
            &fails[..fails.len().min(5)]
        );
    }
}

#[test]
fn the_shape_cases_fail_without_the_hold_and_the_second_decision() {
    // 3 inputs are enough to show both: a shared operand of the inner ANDs (`s & w`, `s & z`)
    for (name, faults) in [
        (
            "held_not_decided_again",
            with(|f| f.held_not_decided_again = true),
        ),
        (
            "substitute_shape_inners",
            with(|f| f.substitute_shape_inners = true),
        ),
    ] {
        let (_, fails) = shape_cases(3, faults);
        assert!(!fails.is_empty(), "{name}: no case fails");
    }
}
