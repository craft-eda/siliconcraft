//! The port of ABC `rewrite`: the class table, the library, the incremental network and the
//! parity with the recorded output of ABC.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers on small fixed inputs"
)]

use sc_logic::OutSlot;
use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::npn::{self, Transform};
use sc_logic::parity::{Compare, Verdict, check, data_dir, equivalent, rewrite_inputs, rows, run};
use sc_logic::prelude::*;
use sc_logic::rwr::{Library, Npn4, RewriteParams, rewrite};
use sc_logic::{LocalLit, Xag};

fn params(z: bool) -> RewriteParams {
    RewriteParams {
        update_level: true,
        use_zeros: z,
    }
}

fn port(z: bool) -> impl Fn(&sc_aiger::Aig) -> Result<Xag, sc_logic::NetError> {
    move |aig| Ok(rewrite(&from_aig(aig)?, params(z))?.0)
}

/// The largest level at an output.
fn depth(x: &Xag) -> u32 {
    let mut lv = vec![0u32; x.num_nodes() as usize];
    for (n, g) in x.gates() {
        lv[n as usize] = 1 + lv[g.fanins[0].node() as usize].max(lv[g.fanins[1].node() as usize]);
    }
    x.outputs()
        .iter()
        .map(|o| lv[o.node() as usize])
        .max()
        .unwrap_or(0)
}

#[test]
fn rewrite_is_node_for_node_the_output_of_abc_rewrite() {
    let reports = check(&data_dir(), "rewrite", Compare::Isomorphic, &port(false)).unwrap();
    assert_eq!(reports.len(), rewrite_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
    // sizes of ABC on the rows, recorded: the port gives the same size and the same depth
    let sizes: Vec<(String, u32)> = reports.iter().map(|r| (r.name.clone(), r.ours)).collect();
    assert_eq!(
        sizes.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        vec![2, 28, 55, 27, 14, 16, 60, 154, 618, 88, 33, 103]
    );
}

#[test]
fn rewrite_z_is_node_for_node_the_output_of_abc_rewrite_z() {
    let reports = check(&data_dir(), "rewrite_z", Compare::Isomorphic, &port(true)).unwrap();
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
    }
    assert_eq!(
        reports.iter().map(|r| r.ours).collect::<Vec<_>>(),
        vec![2, 28, 55, 27, 14, 17, 60, 154, 620, 95, 37, 108]
    );
}

#[test]
fn the_recorded_rewrite_rows_name_their_source_and_the_depth_matches() {
    for (pass, flag) in [("rewrite", "rewrite;"), ("rewrite_z", "rewrite -z;")] {
        let rs = rows(&data_dir(), pass).unwrap();
        assert_eq!(rs.len(), rewrite_inputs().len());
        for r in rs {
            assert!(r.command.contains(flag), "{}", r.name);
            assert_eq!(r.commit.len(), 40);
            let abc = from_aig(&sc_logic::parity::read_aig(&r.expected).unwrap()).unwrap();
            let aig = sc_logic::parity::read_aig(&r.input).unwrap();
            let ours = port(pass == "rewrite_z")(&aig).unwrap();
            assert_eq!(depth(&ours), depth(&abc), "{pass} {}", r.name);
        }
    }
}

#[test]
fn a_wrong_port_is_not_the_output_of_abc() {
    // the same pass with the level rule off is a different pass on some inputs of the set
    let off = |aig: &sc_aiger::Aig| {
        Ok(rewrite(
            &from_aig(aig)?,
            RewriteParams {
                update_level: true,
                use_zeros: true,
            },
        )?
        .0)
    };
    // `rewrite -z` is not `rewrite`
    assert!(check(&data_dir(), "rewrite", Compare::Isomorphic, &off).is_err());
    let reports = run(&data_dir(), "rewrite", Compare::Equivalent, &off).unwrap();
    assert!(
        reports
            .iter()
            .all(|r| matches!(r.verdict, Verdict::Equivalent { .. }))
    );
}

#[test]
fn rewriting_keeps_the_function_of_every_output() {
    for (name, aig) in rewrite_inputs() {
        let x = from_aig(&aig).unwrap();
        for z in [false, true] {
            let (y, stats) = rewrite(&x, params(z)).unwrap();
            let (same, _) = equivalent(&x, &y).unwrap();
            assert!(same, "{name} z={z}");
            assert!(stats.considered > 0 || x.num_gates() == 0);
        }
    }
}

#[test]
fn a_zero_gain_replacement_is_taken_only_with_z() {
    let aig =
        sc_logic::parity::read_aig(&data_dir().join("rewrite_z").join("parity8_in.aig")).unwrap();
    let x = from_aig(&aig).unwrap();
    let (plain, s0) = rewrite(&x, params(false)).unwrap();
    let (zero, s1) = rewrite(&x, params(true)).unwrap();
    // the same size, more replacements: the extra ones have no gain
    assert_eq!(plain.num_gates(), zero.num_gates());
    assert!(s1.rewritten > s0.rewritten, "{s0:?} {s1:?}");
    assert!(s1.gained >= s0.gained);
    // the zero-gain pass is one round: running it again takes more zero-gain steps, so it
    // never ends by itself
    let (again, s2) = rewrite(&zero, params(true)).unwrap();
    assert!(s2.rewritten > 0);
    assert!(again.num_gates() <= zero.num_gates());
}

fn small_random(seed: u64, n: u32, ng: u32) -> Xag {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut x = Xag::new(n);
    let mut pool: Vec<LocalLit> = (0..n).map(|i| x.input(i)).collect();
    for _ in 0..ng {
        let a = pool[(next() % pool.len() as u64) as usize].not_if(next() & 1 == 1);
        let b = pool[(next() % pool.len() as u64) as usize].not_if(next() & 1 == 1);
        let g = x.and(a, b);
        pool.push(g);
    }
    for k in 0..3 {
        let l = pool[pool.len() - 1 - k];
        x.add_output(l);
    }
    x.cleanup_dangling()
}

#[test]
fn the_level_rule_keeps_the_depth_that_the_pass_without_it_gives_up() {
    // seeds where the cheapest replacement is deeper than the node it replaces
    for (seed, d_on, d_off) in [(108u64, 4u32, 5u32), (270, 6, 7), (365, 5, 6)] {
        let x = small_random(seed, 6, 30);
        let on = rewrite(&x, params(false)).unwrap().0;
        let off = rewrite(
            &x,
            RewriteParams {
                update_level: false,
                use_zeros: false,
            },
        )
        .unwrap()
        .0;
        assert!(depth(&on) <= depth(&x), "seed {seed}");
        assert_eq!((depth(&on), depth(&off)), (d_on, d_off), "seed {seed}");
        assert!(equivalent(&x, &on).unwrap().0 && equivalent(&x, &off).unwrap().0);
    }
}

#[test]
fn random_small_networks_stay_equivalent_and_never_grow() {
    let mut changed = 0;
    for seed in 0..300u64 {
        let x = small_random(seed, 4 + (seed % 5) as u32, 20 + (seed % 40) as u32);
        for z in [false, true] {
            let (y, _) = rewrite(&x, params(z)).unwrap();
            assert!(equivalent(&x, &y).unwrap().0, "seed {seed} z={z}");
            if !z {
                assert!(y.num_gates() <= x.num_gates(), "seed {seed}");
            }
            changed += u32::from(y.num_gates() < x.num_gates());
        }
    }
    assert!(changed > 100, "{changed}");
}

#[test]
fn a_network_with_an_xor_gate_is_refused() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let g = x.xor(a, b);
    x.add_output(g);
    let e = rewrite(&x, params(false)).unwrap_err();
    assert!(e.0.contains("XOR"), "{e}");
}

#[test]
fn the_class_table_has_222_classes_and_the_transforms_give_the_functions() {
    let t = Npn4::new();
    let mut classes = std::collections::BTreeSet::new();
    for f in 0..=u16::MAX {
        let c = t.canonical(f);
        if f != 0 && f != u16::MAX {
            // the canonical form is the smallest function of the NPN class
            assert_eq!(u64::from(c), npn::canonical(u64::from(f), 4).0, "{f:#06x}");
            let perm = t.perm(f);
            let ph = t.phase(f);
            let tr = Transform {
                perm: [perm[0], perm[1], perm[2], perm[3], 4, 5],
                in_neg: ph & 15,
                out_neg: ph & 16 != 0,
            };
            // the graph of the canonical function, fed by the permuted and negated leaves
            assert_eq!(npn::apply(u64::from(c), 4, &tr), u64::from(f), "{f:#06x}");
            classes.insert(c);
        }
    }
    assert_eq!(classes.len(), 221);
}

#[test]
fn the_library_graphs_compute_their_class_and_nothing_else_is_stored() {
    let lib = Library::get();
    let mut total = 0;
    let mut non_empty = 0;
    for class in 0..222u8 {
        let gs = lib.subgraphs(class);
        total += gs.len();
        non_empty += usize::from(!gs.is_empty());
        for g in gs {
            let t = g.truth();
            assert_eq!(lib.npn().class(t), class, "{t:#06x}");
            assert!(t == lib.npn().canonical(t) || t == 0, "{t:#06x}");
        }
    }
    assert_eq!(total, 1139);
    assert_eq!(non_empty, 134);
}

fn inc3() -> IncAig {
    let mut a = IncAig::new(3);
    a.add_output();
    a.add_output();
    a
}

#[test]
fn a_lookup_finds_nothing_for_a_fanin_without_fanouts() {
    let mut a = inc3();
    let (x, y, z) = (a.input(0), a.input(1), a.input(2));
    let g = a.and(x, y);
    // x and y have fanouts (g), z has none: even a node over z that existed would not be found
    assert_eq!(a.and_lookup(x, y), Some(g));
    assert_eq!(a.and_lookup(x, z), None);
    let h = a.and(g, z);
    assert_eq!(a.and_lookup(g, z), Some(h));
    // trivial cases come first
    assert_eq!(a.and_lookup(x, x), Some(x));
    assert_eq!(a.and_lookup(x, x.not()), Some(LocalLit::FALSE));
    assert_eq!(a.and_lookup(LocalLit::TRUE, y), Some(y));
    assert_eq!(a.and_lookup(y, LocalLit::TRUE), Some(y));
    assert_eq!(a.and_lookup(LocalLit::FALSE, y), Some(LocalLit::FALSE));
    assert_eq!(a.and_lookup(y, LocalLit::FALSE), Some(LocalLit::FALSE));
}

#[test]
fn the_mffc_stops_at_the_boundary_and_at_shared_nodes() {
    let mut a = inc3();
    let (x, y, z) = (a.input(0), a.input(1), a.input(2));
    let p = a.and(x, y);
    let q = a.and(p, z);
    let r = a.and(q, x);
    let s = a.and(p, y.not());
    a.set_output(OutSlot(0), r);
    a.set_output(OutSlot(1), s);
    // p is shared with s: the cone of r holds r and q only
    a.next_trav();
    assert_eq!(a.mffc_label(r.node(), &[]), 2);
    assert!(a.is_trav_current(r.node()) && a.is_trav_current(q.node()));
    assert!(!a.is_trav_current(p.node()));
    // with the boundary on q the cone is r alone
    a.next_trav();
    assert_eq!(a.mffc_label(r.node(), &[q.node()]), 1);
    assert!(!a.is_trav_current(q.node()));
    // the counts are untouched afterwards
    a.next_trav();
    assert_eq!(a.mffc_label(r.node(), &[]), 2);
}

#[test]
fn replace_merges_the_fanouts_that_become_equal_and_deletes_the_cone() {
    let mut a = inc3();
    let (x, y, z) = (a.input(0), a.input(1), a.input(2));
    let m = a.and(x, y);
    let o1 = a.and(m, z);
    let o2 = a.and(x, z);
    a.set_output(OutSlot(0), o1);
    a.set_output(OutSlot(1), o2);
    a.start_reverse_levels();
    assert_eq!(a.num_ands(), 3);
    // m becomes x: o1 = x & z is o2, so o1 is merged into o2 and m, o1 are deleted
    a.replace(m.node(), x, true);
    assert_eq!(a.num_ands(), 1);
    assert_eq!(a.output(0), o2);
    assert_eq!(a.output(1), o2);
    assert!(!a.is_live(m.node()) && !a.is_live(o1.node()));
    assert_eq!(a.level(o2.node()), 1);
}

#[test]
fn replace_lowers_the_reverse_level_of_a_node_that_lost_a_long_path() {
    let mut a = IncAig::new(4);
    a.add_output();
    let (x, y, z, t) = (a.input(0), a.input(1), a.input(2), a.input(3));
    let s = a.and(x, y);
    let q = a.and(s, z);
    let r = a.and(q, s);
    a.set_output(OutSlot(0), r);
    a.start_reverse_levels();
    // levels 1, 2, 3: s has no slack
    assert_eq!(a.required_level(s.node()), 1);
    // q becomes t: r reads t and s directly, s is now one step from the output
    a.replace(q.node(), t, true);
    assert_eq!(a.level(r.node()), 2);
    assert_eq!(a.required_level(s.node()), 2);
}

#[test]
fn replace_changes_a_node_in_place_and_updates_the_levels() {
    let mut a = inc3();
    let (x, y, z) = (a.input(0), a.input(1), a.input(2));
    let m = a.and(x, y);
    let n = a.and(m, z);
    let o = a.and(n, x.not());
    a.set_output(OutSlot(0), o);
    a.set_output(OutSlot(1), n);
    a.start_reverse_levels();
    assert_eq!(a.level(o.node()), 3);
    // m becomes the input y: n keeps its id and reads y, the levels below it fall by one
    a.replace(m.node(), y, true);
    assert!(a.is_and(n.node()) && !a.is_live(m.node()));
    assert_eq!(
        a.fanins(n.node()).unwrap()[0]
            .node()
            .max(a.fanins(n.node()).unwrap()[1].node()),
        3
    );
    assert_eq!(a.level(n.node()), 1);
    assert_eq!(a.level(o.node()), 2);
    // the output driver that was the replaced node's fanout keeps its phase
    assert_eq!(a.output(1), n);
}
