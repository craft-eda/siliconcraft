//! The port of ABC `resub`: parity with the recorded output of ABC, the windows it works on
//! and the rules of each form it finds.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers on small fixed inputs"
)]

use craft_logic::OutSlot;
use craft_logic::cut::reconv_cut;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::{
    Compare, Verdict, check, data_dir, equivalent, rewrite_inputs, rows, run,
};
use craft_logic::prelude::*;
use craft_logic::resub::{ResubParams, ResubStats, resub_net};
use craft_logic::window::{DivLimits, Marks, collect_divisors, mffc_cone};
use craft_logic::{LocalLit, NetError};

fn resub(x: &IncAig, p: ResubParams) -> Result<(IncAig, ResubStats), NetError> {
    resub_net(x.clone(), p)
}

fn port(p: ResubParams) -> impl Fn(&craft_aiger::Aig) -> Result<IncAig, craft_logic::NetError> {
    move |aig| Ok(resub(&from_aig(aig)?, p)?.0)
}

const ROWS: [(&str, u32, u32, bool); 4] = [
    ("resub_default", 8, 1, false),
    ("resub_k6n2", 6, 2, false),
    ("resub_k6n2_z", 6, 2, true),
    ("resub_k8n3", 8, 3, false),
];

fn params(k: u32, n: u32, z: bool) -> ResubParams {
    let p = ResubParams::new(k, n);
    if z { p.zeros() } else { p }
}

#[test]
fn resub_is_node_for_node_the_output_of_abc_resub() {
    for (pass, k, n, z) in ROWS {
        let reports = check(
            &data_dir(),
            pass,
            Compare::Isomorphic,
            &port(params(k, n, z)),
        )
        .unwrap_or_else(|e| panic!("{pass}: {e}"));
        assert_eq!(reports.len(), rewrite_inputs().len());
        for r in &reports {
            assert_eq!(r.verdict, Verdict::Isomorphic, "{pass} {}", r.name);
            assert_eq!(r.ours, r.reference, "{pass} {}", r.name);
        }
    }
}

#[test]
fn the_recorded_rows_name_their_command_and_abc_changes_some_of_them() {
    for (pass, k, n, _) in ROWS {
        let rs = rows(&data_dir(), pass).unwrap();
        assert_eq!(rs.len(), rewrite_inputs().len());
        let mut smaller = 0;
        for r in rs {
            assert!(r.command.contains("resub"), "{}", r.name);
            assert_eq!(r.commit.len(), 40);
            if pass != "resub_default" {
                assert!(
                    r.command.contains(&format!("-K {k} -N {n}")) || n == 3,
                    "{}",
                    r.name
                );
            }
            let input = from_aig(&craft_logic::parity::read_aig(&r.input).unwrap()).unwrap();
            let abc = from_aig(&craft_logic::parity::read_aig(&r.expected).unwrap()).unwrap();
            smaller += u32::from(abc.num_gates() < input.cleanup_dangling().num_gates());
        }
        assert!(smaller >= 3, "{pass}: ABC shrinks only {smaller} rows");
    }
}

#[test]
fn zero_gain_has_no_effect_because_every_form_saves_a_node() {
    let a = rows(&data_dir(), "resub_k6n2").unwrap();
    let b = rows(&data_dir(), "resub_k6n2_z").unwrap();
    for (ra, rb) in a.iter().zip(&b) {
        let xa = from_aig(&craft_logic::parity::read_aig(&ra.expected).unwrap()).unwrap();
        let xb = from_aig(&craft_logic::parity::read_aig(&rb.expected).unwrap()).unwrap();
        assert!(craft_logic::isomorphic(&xa, &xb), "{}", ra.name);
    }
}

#[test]
fn a_wrong_port_is_not_the_output_of_abc() {
    // fewer steps than the recipe: not the same network on some row, still the same function
    let wrong = port(params(6, 1, false));
    assert!(check(&data_dir(), "resub_k6n2", Compare::Isomorphic, &wrong).is_err());
    let reports = run(&data_dir(), "resub_k6n2", Compare::Equivalent, &wrong).unwrap();
    assert!(
        reports
            .iter()
            .all(|r| matches!(r.verdict, Verdict::Equivalent { .. }))
    );
}

#[test]
fn every_option_set_keeps_the_function_and_never_grows() {
    for (name, aig) in rewrite_inputs() {
        let x = from_aig(&aig).unwrap();
        for (k, n) in [(4, 3), (6, 2), (8, 1), (10, 3), (16, 3)] {
            for level in [true, false] {
                let p = ResubParams {
                    update_level: level,
                    ..ResubParams::new(k, n)
                };
                let (y, s) = resub(&x, p).unwrap();
                assert!(equivalent(&x, &y).unwrap().0, "{name} K{k} N{n}");
                assert!(
                    y.num_gates() <= x.cleanup_dangling().num_gates(),
                    "{name} K{k} N{n}"
                );
                assert!(s.considered > 0 || x.num_gates() == 0);
            }
        }
    }
}

#[test]
fn options_out_of_range_are_refused() {
    let x = IncAig::new(2);
    for p in [
        ResubParams::new(3, 1),
        ResubParams::new(17, 1),
        ResubParams::new(8, 4),
    ] {
        let e = resub(&x, p).unwrap_err();
        assert!(e.0.contains("K is 4 to 16"), "{e}");
    }
}

fn run_stats(x: &IncAig, k: u32, n: u32) -> (IncAig, ResubStats) {
    resub(x, ResubParams::new(k, n)).unwrap()
}

// ---- the forms, on networks that are not reduced by hashing ----

fn finish(mut x: IncAig, outs: &[LocalLit]) -> IncAig {
    for &o in outs {
        x.add_output(o);
    }
    x
}

#[test]
fn a_constant_cone_becomes_the_constant() {
    let mut x = IncAig::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let p = x.and(a, b);
    let q = x.and(a, b.not());
    let r = x.and(p, q);
    let x = finish(x, &[r]);
    assert_eq!(x.num_gates(), 3);
    let (y, s) = run_stats(&x, 4, 0);
    assert_eq!((y.num_gates(), s.constants, s.gained), (0, 1, 3));
}

#[test]
fn a_node_equal_to_a_divisor_is_replaced_by_it() {
    // d = (a&b) & c is also r = (a&c) & (a&b): the node of lower id is replaced by the other
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let d = x.and(ab, c);
    let ac = x.and(a, c);
    let r = x.and(ac, ab);
    let x = finish(x, &[d, r]);
    assert_eq!(x.num_gates(), 4);
    let (y, s) = run_stats(&x, 4, 0);
    assert!(equivalent(&x, &y).unwrap().0);
    assert_eq!(s.divisors, 1);
    assert_eq!((y.num_gates(), s.gained), (3, 1));
}

/// `x | y` as `x | (!x & y)` with `x` and `y` as outputs: one node less than the cone.
fn or_form() -> IncAig {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let p = x.and(a, b);
    let q = x.and(c, d);
    let t = x.and(p.not(), q);
    let r = x.and(p.not(), t.not()).not();
    finish(x, &[p, q, r])
}

/// `x & y` as `x & !(x & !y)`.
fn and_form() -> IncAig {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let p = x.and(a, b);
    let q = x.and(c, d);
    let t = x.and(p, q.not());
    let r = x.and(p, t.not());
    finish(x, &[p, q, r])
}

#[test]
fn an_or_and_an_and_of_two_divisors_save_one_node() {
    let (o, s) = run_stats(&or_form(), 4, 1);
    assert_eq!((o.num_gates(), s.or1, s.and1, s.gained), (3, 1, 0, 1));
    assert!(equivalent(&or_form(), &o).unwrap().0);
    let (n, s) = run_stats(&and_form(), 4, 1);
    assert_eq!((n.num_gates(), s.or1, s.and1, s.gained), (3, 0, 1, 1));
    assert!(equivalent(&and_form(), &n).unwrap().0);
    // no gate form with N = 0
    let (o0, s0) = run_stats(&or_form(), 4, 0);
    assert_eq!((o0.num_gates(), s0.replaced), (4, 0));
}

fn random_net(seed: u64, n: u32, ng: u32) -> IncAig {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut x = IncAig::new(n);
    let mut pool: Vec<LocalLit> = (0..n).map(|i| x.input(i)).collect();
    for _ in 0..ng {
        let a = pool[(next() % pool.len() as u64) as usize].not_if(next() & 1 == 1);
        let b = pool[(next() % pool.len() as u64) as usize].not_if(next() & 1 == 1);
        let g = x.and(a, b);
        pool.push(g);
    }
    for k in 0..4 {
        let l = pool[pool.len() - 1 - k];
        x.add_output(l);
    }
    x.cleanup_dangling()
}

#[test]
fn every_form_with_two_and_three_gates_is_found_on_random_networks() {
    let mut total = ResubStats::default();
    for seed in 0..400u64 {
        let x = random_net(seed, 5 + (seed % 4) as u32, 40 + (seed % 60) as u32);
        let (y, s) = run_stats(&x, 6, 3);
        assert!(equivalent(&x, &y).unwrap().0, "seed {seed}");
        assert!(y.num_gates() <= x.num_gates(), "seed {seed}");
        total.or2 += s.or2;
        total.and2 += s.and2;
        total.or_and += s.or_and;
        total.and_or += s.and_or;
        total.or_2ands += s.or_2ands;
        total.constants += s.constants;
        total.divisors += s.divisors;
        total.or1 += s.or1;
        total.and1 += s.and1;
    }
    eprintln!("{total:?}");
    assert!(total.constants > 0 && total.divisors > 0);
    assert!(total.or1 > 0 && total.and1 > 0);
    assert!(total.or2 > 0 && total.and2 > 0);
    assert!(total.or_and > 0 && total.and_or > 0);
    assert!(total.or_2ands > 0);
}

fn depth(x: &IncAig) -> u32 {
    craft_logic::depth(x)
}

#[test]
fn the_level_rule_keeps_the_depth_that_the_pass_without_it_gives_up() {
    let mut deeper_off = 0;
    for seed in 0..400u64 {
        let x = random_net(seed, 6, 60);
        let on = run_stats(&x, 6, 3).0;
        let off = resub(
            &x,
            ResubParams {
                update_level: false,
                ..ResubParams::new(6, 3)
            },
        )
        .unwrap()
        .0;
        assert!(depth(&on) <= depth(&x), "seed {seed}");
        assert!(equivalent(&x, &off).unwrap().0, "seed {seed}");
        deeper_off += u32::from(depth(&off) > depth(&x));
    }
    assert!(deeper_off > 0);
}

// ---- the windows ----

/// The `IncAig` of a network with its outputs.
fn inc_of(x: &IncAig) -> IncAig {
    let mut a = IncAig::new(x.num_inputs());
    for _ in 0..x.outputs().len() {
        AigOps::add_output(&mut a);
    }
    let mut map = vec![LocalLit::FALSE; x.num_nodes() as usize];
    map[0] = LocalLit::FALSE;
    for i in 0..x.num_inputs() {
        map[(1 + i) as usize] = a.input(i);
    }
    for (id, g) in x.gates() {
        let f = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
        map[id as usize] = a.and(f(g.fanins[0]), f(g.fanins[1]));
    }
    for (k, o) in x.outputs().iter().enumerate() {
        a.set_output(
            OutSlot(k as u32),
            map[o.node() as usize].not_if(o.is_compl()),
        );
    }
    a
}

/// A chain `((((a&b)&c)&d)&e)` and a node that reconverges: `s = a&b`, `r = (s&c) & (s&d)`.
fn reconv() -> (IncAig, u32, [u32; 4]) {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let s = x.and(a, b);
    let sc = x.and(s, c);
    let sd = x.and(s, d);
    let r = x.and(sc, sd);
    let x = finish(x, &[r]);
    let aig = inc_of(&x);
    // the ids of the AND nodes follow the creation order after the inputs
    let first = 1 + 4;
    (aig, first + 3, [first, first + 1, first + 2, first + 3])
}

#[test]
fn the_reconvergence_driven_cut_expands_the_cheapest_leaf_first() {
    let (aig, root, ids) = reconv();
    // K = 2: no expansion that grows the cut beyond two leaves is possible
    assert_eq!(
        reconv_cut(&aig, root, 2, 100).unwrap(),
        vec![ids[1], ids[2]]
    );
    // K = 3: sc is expanded (s and c, 3 leaves), then sd (d joins, s is known): s, c, d
    let l3 = reconv_cut(&aig, root, 3, 100).unwrap();
    assert_eq!(l3, vec![aig.input(2).node(), ids[0], aig.input(3).node()]);
    // K = 4: s is expanded too, the cut is the four inputs
    let l4 = reconv_cut(&aig, root, 4, 100).unwrap();
    assert_eq!(
        l4,
        vec![
            aig.input(2).node(),
            aig.input(3).node(),
            aig.input(0).node(),
            aig.input(1).node()
        ]
    );
}

#[test]
fn a_fanout_limit_stops_the_expansion_of_a_node_that_brings_in_two_leaves() {
    let (aig, root, ids) = reconv();
    // s (two fanouts, cost 2) is not expanded with a limit of 1, sc and sd (cost 2 and 1) are
    let l = reconv_cut(&aig, root, 8, 1).unwrap();
    assert_eq!(l, vec![aig.input(2).node(), ids[0], aig.input(3).node()]);
    let free = reconv_cut(&aig, root, 8, 100).unwrap();
    assert_eq!(free.len(), 4);
}

#[test]
fn the_mffc_cone_is_the_nodes_above_the_leaves_with_the_root_last() {
    let (aig, root, ids) = reconv();
    let mut m = craft_logic::window::MffcScratch::new();
    let (sc, sd) = (ids[1], ids[2]);
    // above the leaves {sc, sd}: the root alone
    assert_eq!(mffc_cone(&aig, &mut m, root, &[sc, sd]), vec![root]);
    // above the inputs: s is shared by sc and sd, both inside the cone of the root alone
    let inputs: Vec<u32> = (0..4).map(|i| aig.input(i).node()).collect();
    let cone = mffc_cone(&aig, &mut m, root, &inputs);
    assert_eq!(cone.len(), 4);
    assert_eq!(*cone.last().unwrap(), root);
    // the order is the walk of ABC: first fanin first, a node after its fanins
    assert_eq!(cone, vec![ids[0], ids[1], ids[2], root]);
    // the counts are unchanged afterwards: the same scratch walks the cone again
    assert_eq!(mffc_cone(&aig, &mut m, root, &inputs), cone);
}

#[test]
fn the_divisors_are_the_leaves_the_cone_outside_the_mffc_and_fanouts_with_both_fanins_in() {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let s = x.and(a, b);
    let t = x.and(s, c);
    let r = x.and(t, d);
    // u is a fanout of a and s: a divisor; v reads r: never a divisor (a fanin is the root)
    let u = x.and(s, a.not());
    let v = x.and(r, c);
    let x = finish(x, &[r, u, v]);
    let aig = inc_of(&x);
    let first = 1 + 4;
    let (s_id, t_id, r_id, u_id, v_id) = (first, first + 1, first + 2, first + 3, first + 4);
    let leaves = [
        aig.input(0).node(),
        aig.input(1).node(),
        aig.input(2).node(),
        aig.input(3).node(),
    ];
    let aig = aig;
    let mffc = mffc_cone(
        &aig,
        &mut craft_logic::window::MffcScratch::new(),
        r_id,
        &leaves,
    );
    // s is shared with u: the MFFC of r is t and r
    assert_eq!(mffc, vec![t_id, r_id]);
    let mut m = Marks::new();
    let lim = DivLimits {
        capacity: 150,
        max_leaves: 8,
        fanout_stop: 100,
    };
    let d = collect_divisors(&aig, r_id, &leaves, &mffc, 1000, lim, &mut m).unwrap();
    assert_eq!(
        d.nodes,
        [leaves.to_vec(), vec![s_id, u_id, t_id, r_id]].concat()
    );
    assert_eq!(d.count, 6);
    assert!(!d.nodes.contains(&v_id));
    // a level limit below u (level 2) keeps it out
    let d = collect_divisors(&aig, r_id, &leaves, &mffc, 1, lim, &mut m).unwrap();
    assert_eq!(d.count, 5);
    // a store too small for the cone and the MFFC: no divisors
    let small = DivLimits {
        capacity: 8 + 3,
        ..lim
    };
    assert!(collect_divisors(&aig, r_id, &leaves, &mffc, 1000, small, &mut m).is_none());
    // a limit on the fanouts looked at: a has four, so it brings in no fanout
    let stop = DivLimits {
        fanout_stop: 1,
        ..lim
    };
    let d = collect_divisors(&aig, r_id, &leaves, &mffc, 1000, stop, &mut m).unwrap();
    assert!(!d.nodes.contains(&u_id));
}

#[test]
fn the_mffc_cone_lists_every_node_after_its_fanins_on_random_networks() {
    let mut big = 0;
    for seed in 0..200u64 {
        let x = random_net(seed, 6, 80);
        let aig = inc_of(&x);
        let inputs: Vec<u32> = (0..6).map(|i| aig.input(i).node()).collect();
        for id in 0..aig.num_ids() {
            if !aig.is_and(id) {
                continue;
            }
            let cone = mffc_cone(
                &aig,
                &mut craft_logic::window::MffcScratch::new(),
                id,
                &inputs,
            );
            assert_eq!(cone.last(), Some(&id));
            let pos = |n: u32| cone.iter().position(|&c| c == n);
            for (i, &n) in cone.iter().enumerate() {
                for l in aig.fanins(n).unwrap() {
                    if let Some(p) = pos(l.node()) {
                        assert!(p < i, "seed {seed} node {n}");
                    }
                }
            }
            big += usize::from(cone.len() > 4);
        }
    }
    assert!(big > 50);
}

#[test]
fn a_node_with_exactly_the_fanout_limit_still_brings_in_its_fanouts() {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let s = x.and(a, b);
    let t = x.and(s, c);
    let r = x.and(t, d);
    let u = x.and(s, a.not());
    let x = finish(x, &[r, u]);
    let aig = inc_of(&x);
    let first = 1 + 4;
    let (t_id, r_id, u_id) = (first + 1, first + 2, first + 3);
    let leaves: Vec<u32> = (0..4).map(|i| aig.input(i).node()).collect();
    let mffc = mffc_cone(
        &aig,
        &mut craft_logic::window::MffcScratch::new(),
        r_id,
        &leaves,
    );
    assert_eq!(mffc, vec![t_id, r_id]);
    let mut m = Marks::new();
    // a and s have two fanouts each
    for (stop, found) in [(2, true), (1, false)] {
        let lim = DivLimits {
            capacity: 150,
            max_leaves: 8,
            fanout_stop: stop,
        };
        let dv = collect_divisors(&aig, r_id, &leaves, &mffc, 1000, lim, &mut m).unwrap();
        assert_eq!(dv.nodes.contains(&u_id), found, "stop {stop}");
    }
}

#[test]
fn a_divisor_at_the_required_level_is_not_used_for_a_gate() {
    // networks where a divisor at the level of the node would make a gate one level too deep
    for seed in [239u64, 458, 776, 856, 991] {
        let x = random_net(seed, 5 + (seed % 3) as u32, 12 + (seed % 25) as u32);
        for (k, n) in [(4, 1), (6, 1), (6, 2)] {
            let y = run_stats(&x, k, n).0;
            assert!(depth(&y) <= depth(&x), "seed {seed} K{k} N{n}");
            assert!(equivalent(&x, &y).unwrap().0);
        }
    }
}

#[test]
fn a_replacement_that_saves_fewer_nodes_than_the_minimum_is_not_taken() {
    let x = or_form();
    let two = ResubParams {
        min_saved: 2,
        ..ResubParams::new(4, 1)
    };
    // the gate form saves one node: taken with the default minimum of 1, not with 2
    let (y, s) = resub(&x, two).unwrap();
    assert_eq!((s.replaced, y.num_gates()), (0, x.num_gates()));
    let (y, s) = run_stats(&x, 4, 1);
    assert_eq!((s.replaced, y.num_gates()), (1, x.num_gates() - 1));
}

/// The level rule of the price: a decision made with slack at the root is refused when a chain
/// above the root has since used the slack (the required level of the root fell below the level
/// of the graph). Only the level rule refuses it: with the fault the price is a gain.
#[test]
fn the_price_refuses_a_graph_that_a_chain_above_the_root_has_made_too_deep() {
    use craft_logic::resub::{Scratch, evaluate};
    use craft_logic::window::MffcScratch;
    use craft_logic::{AigOps as _, Faults};
    let net = random_net(15, 8, 45);
    let mut base = net;
    base.start_reverse_levels();
    let root = 28;
    let c = evaluate(&base, root, ResubParams::new(6, 2), &mut Scratch::new()).unwrap();
    let before = c.price(&base, &mut MffcScratch::new());
    assert_eq!(
        before,
        Some(c.gain),
        "the price on the unchanged network is the gain"
    );
    let mut e = base.clone();
    let mut top = LocalLit::new(root, false);
    for k in 0..10u32 {
        let i = e.input(k % 8);
        top = e.and(top, i.not_if(k & 1 == 1));
    }
    e.add_output(top);
    e.start_reverse_levels();
    assert!(c.alive(&e));
    assert_eq!(c.price(&e, &mut MffcScratch::new()), None);
    e.aux_mut().faults = Faults {
        resub_level_unchecked: true,
        ..Faults::default()
    };
    assert_eq!(c.price(&e, &mut MffcScratch::new()), Some(c.gain));
}

/// A repriced gain of 0 is not taken, also with `-z`: the port saves at least one node whatever
/// it finds, and a graph that saves none could rebuild the root itself.
#[test]
fn a_gain_of_zero_is_not_accepted_with_z() {
    use craft_logic::resub::{Scratch, evaluate};
    let mut found = 0;
    for seed in 0..40u64 {
        let net = random_net(seed, 8, 60);
        let mut sc = Scratch::new();
        for id in 0..net.num_ids() {
            let Some(c) = evaluate(&net, id, ResubParams::new(6, 2).zeros(), &mut sc) else {
                continue;
            };
            assert!(c.gain >= 1, "seed {seed} node {id}");
            assert!(!c.accepts(0) && c.accepts(1));
            found += 1;
        }
    }
    assert!(found > 0);
}
