//! Tests of `merge_equal`.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_bit::flat::Serial;
use sc_bit::merge::merge_equal_with_equal_digests;
use sc_bit::{BInstId, BModuleId, BitIr, WireMember, merge_equal, verify};
use sc_db::tables::DpRegionTable;

use crate::digest::{Threads, dp, dp_with};
use sc_core::id::DpRegionId;

/// A leaf module of one input with `xor` or `and` of the input with itself.
fn leaf(ir: &mut BitIr, name: &str, xor: bool) -> BModuleId {
    let m = ir.add_module(name);
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = if xor {
        ir.xor(m, a, b, None)
    } else {
        ir.and(m, a, b, None)
    }
    .unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    m
}

/// A parent of two instances, each of the leaf modules in `kids`.
fn parent(ir: &mut BitIr, name: &str, kids: [BModuleId; 2]) -> BModuleId {
    let m = ir.add_module(name);
    let x = ir.add_input(m, "x", 0).unwrap();
    let mut outs = Vec::new();
    for (k, kid) in kids.iter().enumerate() {
        let (_, o) = ir.inst(m, *kid, &format!("u{k}"), &[x, x]).unwrap();
        outs.push(o[0]);
    }
    ir.add_output(m, "y", 0, outs[0]).unwrap();
    ir.add_output(m, "z", 0, outs[1]).unwrap();
    m
}

fn check(ir: &BitIr) {
    let r = verify(ir, &DpRegionTable::default());
    assert!(r.is_ok(), "{:?}", r.diags);
}

fn callees(ir: &BitIr, m: BModuleId) -> Vec<BModuleId> {
    ir.insts_of(m)
        .into_iter()
        .map(|i| ir.inst_callee(i))
        .collect()
}

/// The parameter-set links of the modules of the tests, as the hierarchy record holds them:
/// `(module, definition)`. A module with no link is its own definition.
const SETS: &[(&str, &str)] = &[
    ("cell__1", "cell"),
    ("cell__2", "cell"),
    ("cell__3", "cell"),
    ("f__1", "f"),
    ("f__2", "f"),
];

fn definition_of(name: &str) -> &str {
    SETS.iter()
        .find(|(m, _)| *m == name)
        .map_or(name, |(_, d)| d)
}

#[test]
fn merge_keeps_the_lowest_id() {
    let mut ir = BitIr::new();
    let l1 = leaf(&mut ir, "cell__1", false);
    let l2 = leaf(&mut ir, "cell__2", false);
    let l3 = leaf(&mut ir, "cell__3", false);
    let p = parent(&mut ir, "top", [l3, l2]);
    let report = merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(ir.modules(), vec![l1, p]);
    assert_eq!(callees(&ir, p), vec![l1, l1]);
    assert_eq!(report.merged, 2);
    assert_eq!(report.contents, 2);
    assert_eq!(report.occurrences, 3);
    assert_eq!(
        report.by_definition(definition_of),
        vec![("cell".to_owned(), 1, 2), ("top".to_owned(), 1, 1)]
    );
    check(&ir);
}

#[test]
fn different_parameters_are_not_merged() {
    let mut ir = BitIr::new();
    let f1 = leaf(&mut ir, "f__1", false);
    let f2 = leaf(&mut ir, "f__2", true);
    let p = parent(&mut ir, "top", [f1, f2]);
    let report = merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(ir.modules(), vec![f1, f2, p]);
    assert_eq!(callees(&ir, p), vec![f1, f2]);
    assert_eq!(report.merged, 0);
    assert_eq!(
        report.by_definition(definition_of)[0],
        ("f".to_owned(), 2, 2)
    );
}

#[test]
fn parents_merge_after_their_children() {
    let mut ir = BitIr::new();
    let a1 = leaf(&mut ir, "a__1", false);
    let a2 = leaf(&mut ir, "a__2", false);
    let p1 = parent(&mut ir, "p__1", [a1, a1]);
    let p2 = parent(&mut ir, "p__2", [a2, a2]);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, p1, "i1", &[x]).unwrap();
    let (_, o2) = ir.inst(top, p2, "i2", &[x]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir.add_output(top, "z", 0, o2[0]).unwrap();
    let report = merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(ir.modules(), vec![a1, p1, top]);
    assert_eq!(callees(&ir, top), vec![p1, p1]);
    assert_eq!(report.merged, 2);
    assert_eq!(report.occurrences, 1 + 2 + 4);
    check(&ir);
}

/// The children `a__1` and `a__2` stay apart, and the parents that hold one each merge as if
/// they held the same child; the child that lost its last instance is retired, and the child
/// that the survivor holds stays.
#[test]
fn parents_merge_over_children_that_stay_apart() {
    let mut ir = BitIr::new();
    let a1 = leaf(&mut ir, "a__1", false);
    let a2 = leaf(&mut ir, "a__2", false);
    let p1 = parent(&mut ir, "p__1", [a1, a1]);
    let p2 = parent(&mut ir, "p__2", [a2, a2]);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, p1, "i1", &[x]).unwrap();
    let (_, o2) = ir.inst(top, p2, "i2", &[x]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir.add_output(top, "z", 0, o2[0]).unwrap();
    let d = ir.module_digests(&Serial, &dp());
    let mut apart = vec![false; 5];
    apart[a1.index()] = true;
    apart[a2.index()] = true;
    let report = sc_bit::merge::merge_equal_apart(&mut ir, &Serial, &dp(), (&[], &apart), &d);
    // The children are not merged members; the second one is gone with the second parent.
    assert_eq!(report.members, vec![(p2, p1)]);
    assert_eq!(ir.modules(), vec![a1, p1, top]);
    assert_eq!(callees(&ir, top), vec![p1, p1]);
    check(&ir);
}

/// The parent that survives holds the second child, so the first child, which is the lowest of
/// its class, is the one that loses its last instance. No live module without an instance may
/// remain but the top.
#[test]
fn the_lowest_child_of_a_class_that_stays_apart_is_retired_when_the_survivor_holds_another() {
    let mut ir = BitIr::new();
    let a1 = leaf(&mut ir, "a__1", false);
    let a2 = leaf(&mut ir, "a__2", false);
    let p1 = parent(&mut ir, "p__1", [a2, a2]);
    let p2 = parent(&mut ir, "p__2", [a1, a1]);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, p1, "i1", &[x]).unwrap();
    let (_, o2) = ir.inst(top, p2, "i2", &[x]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir.add_output(top, "z", 0, o2[0]).unwrap();
    let d = ir.module_digests(&Serial, &dp());
    let mut apart = vec![false; 5];
    apart[a1.index()] = true;
    apart[a2.index()] = true;
    let report = sc_bit::merge::merge_equal_apart(&mut ir, &Serial, &dp(), (&[], &apart), &d);
    assert_eq!(report.members, vec![(p2, p1)]);
    assert_eq!(ir.modules(), vec![a2, p1, top]);
    assert_eq!(ir.roots(), vec![top]);
    check(&ir);
}

/// Children that stay apart and are held by parents that differ keep their own modules.
#[test]
fn children_that_stay_apart_stay_when_their_parents_differ() {
    let mut ir = BitIr::new();
    let a1 = leaf(&mut ir, "a__1", false);
    let a2 = leaf(&mut ir, "a__2", false);
    let b = leaf(&mut ir, "b", true);
    let p1 = parent(&mut ir, "p__1", [a1, a1]);
    let p2 = parent(&mut ir, "p__2", [a2, b]);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, p1, "i1", &[x]).unwrap();
    let (_, o2) = ir.inst(top, p2, "i2", &[x]).unwrap();
    ir.add_output(top, "y", 0, o1[0]).unwrap();
    ir.add_output(top, "z", 0, o2[0]).unwrap();
    let d = ir.module_digests(&Serial, &dp());
    let mut apart = vec![false; 8];
    apart[a1.index()] = true;
    apart[a2.index()] = true;
    let report = sc_bit::merge::merge_equal_apart(&mut ir, &Serial, &dp(), (&[], &apart), &d);
    assert_eq!(report.members, vec![]);
    assert_eq!(ir.modules(), vec![a1, a2, b, p1, p2, top]);
    check(&ir);
}

#[test]
fn equal_digests_are_compared_in_full() {
    let mut ir = BitIr::new();
    let l1 = leaf(&mut ir, "a", false);
    let l2 = leaf(&mut ir, "b", true);
    let l3 = leaf(&mut ir, "c", true);
    let p = parent(&mut ir, "top", [l1, l2]);
    let before = ir.clone();
    let report = merge_equal_with_equal_digests(&mut ir, &Serial, &dp(), &[]);
    // Every digest is equal, yet only the two real twins merge.
    assert_eq!(report.merged, 1);
    assert_eq!(ir.modules(), vec![l1, l2, p]);
    assert!(!before.same_body(l1, l2, &dp()));
    assert!(before.same_body(l2, l3, &dp()));
    // With no twin, the IR is unchanged.
    let mut ir2 = BitIr::new();
    leaf(&mut ir2, "a", false);
    leaf(&mut ir2, "b", true);
    let same = ir2.clone();
    let report = merge_equal_with_equal_digests(&mut ir2, &Serial, &dp(), &[]);
    assert_eq!(report.merged, 0);
    assert!(ir2.content_eq(&same));
}

#[test]
fn same_result_at_one_and_eight_threads() {
    let make = || {
        let mut ir = BitIr::new();
        let ls: Vec<_> = (0..12)
            .map(|k| leaf(&mut ir, &format!("m__{k}"), k % 3 == 0))
            .collect();
        for k in 0..5 {
            parent(&mut ir, &format!("p__{k}"), [ls[k], ls[k + 6]]);
        }
        ir
    };
    let (mut a, mut b) = (make(), make());
    let ra = merge_equal(&mut a, &Serial, &dp(), &[]);
    let rb = merge_equal(&mut b, &Threads(8), &dp(), &[]);
    assert_eq!(ra, rb);
    assert!(a.content_eq(&b));
    assert!(ra.merged > 0);
}

#[test]
fn instance_pins_of_a_merged_callee_move_with_it() {
    // The wire member names an inout port of the callee; the survivor has its own port rows.
    let mut ir = BitIr::new();
    let mk = |ir: &mut BitIr, n: &str| {
        let m = ir.add_module(n);
        let pad = ir.add_inout(m, "pad", 0).unwrap();
        ir.add_wire(m, "pw", &[WireMember::Port(pad)]).unwrap();
        m
    };
    let c1 = mk(&mut ir, "c__1");
    let c2 = mk(&mut ir, "c__2");
    let top = ir.add_module("top");
    let (i2, _): (BInstId, _) = ir.inst(top, c2, "u", &[]).unwrap();
    let port2 = ir.inouts_of(c2)[0];
    ir.add_wire(
        top,
        "w",
        &[WireMember::InstPin {
            inst: i2,
            port: port2,
        }],
    )
    .unwrap();
    merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(ir.inst_callee(i2), c1);
    let w = &ir.wires_of(top)[0];
    assert_eq!(
        w.members,
        vec![WireMember::InstPin {
            inst: i2,
            port: ir.inouts_of(c1)[0]
        }]
    );
    check(&ir);
}

#[test]
fn modules_of_different_classes_stay_apart() {
    let mut ir = BitIr::new();
    let l1 = leaf(&mut ir, "a", false);
    let l2 = leaf(&mut ir, "b", false);
    let before = ir.clone();
    let r = merge_equal(&mut ir, &Serial, &dp(), &[0, 1]);
    assert_eq!(r.merged, 0);
    assert!(ir.content_eq(&before));
    // The hook with every digest equal keeps them apart too.
    let r = merge_equal_with_equal_digests(&mut ir, &Serial, &dp(), &[3, 4]);
    assert_eq!(r.merged, 0);
    let r = merge_equal(&mut ir, &Serial, &dp(), &[2, 2]);
    assert_eq!(r.merged, 1);
    assert_eq!(ir.modules(), vec![l1]);
    let _ = l2;
}

#[test]
fn equal_modules_with_different_region_ids_merge() {
    let mut ir = BitIr::new();
    let mut tagged = |name: &str, region: u32| {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = ir.and(m, a, b, Some(DpRegionId::new(region))).unwrap();
        ir.add_output(m, "y", 0, g).unwrap();
        m
    };
    let (r3, r5) = (tagged("r__1", 3), tagged("r__2", 5));
    let report = merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(report.merged, 1);
    assert_eq!(ir.modules(), vec![r3]);
    assert_eq!(report.retired_regions, vec![DpRegionId::new(5)]);
    let _ = r5;
}

#[test]
fn parents_that_wire_pins_of_equal_children_merge() {
    let mut ir = BitIr::new();
    let mk = |ir: &mut BitIr, n: &str| {
        let m = ir.add_module(n);
        let pad = ir.add_inout(m, "pad", 0).unwrap();
        ir.add_wire(m, "pw", &[WireMember::Port(pad)]).unwrap();
        m
    };
    let (c1, c2) = (mk(&mut ir, "c__1"), mk(&mut ir, "c__2"));
    let wired = |ir: &mut BitIr, n: &str, c: BModuleId| {
        let p = ir.add_module(n);
        let (i, _): (BInstId, _) = ir.inst(p, c, "u", &[]).unwrap();
        let port = ir.inouts_of(c)[0];
        ir.add_wire(p, "w", &[WireMember::InstPin { inst: i, port }])
            .unwrap();
        p
    };
    let (p1, p2) = (wired(&mut ir, "p__1", c1), wired(&mut ir, "p__2", c2));
    let report = merge_equal(&mut ir, &Serial, &dp(), &[]);
    assert_eq!(report.merged, 2);
    assert_eq!(ir.modules(), vec![c1, p1]);
    let _ = p2;
    check(&ir);
}

#[test]
fn equal_gates_with_different_region_records_stay_apart() {
    use sc_db::dp_region::{ArithKind, ArithRecord};
    let mut ir = BitIr::new();
    let mut tagged = |name: &str, region: u32| {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = ir.and(m, a, b, Some(DpRegionId::new(region))).unwrap();
        ir.add_output(m, "y", 0, g).unwrap();
        m
    };
    tagged("r__1", 3);
    tagged("r__2", 5);
    let rec = |w| {
        Some(ArithRecord {
            kind: ArithKind::Add,
            width: w,
            parent: None,
            arch: 0,
        })
    };
    let mut table = dp_with(None);
    table.record.set(3, rec(8));
    table.record.set(5, rec(9));
    let mut other = ir.clone();
    let r = merge_equal(&mut ir, &Serial, &table, &[]);
    assert_eq!(r.merged, 0);
    assert_eq!(r.retired_regions, []);
    table.record.set(5, rec(8));
    let r = merge_equal(&mut other, &Serial, &table, &[]);
    assert_eq!(r.merged, 1);
}

#[test]
fn groups_with_two_classes_are_the_same_at_one_and_eight_threads() {
    let make = || {
        let mut ir = BitIr::new();
        // Three contents (and, xor, and with a second output) among 12 modules.
        for k in 0..12 {
            match k % 3 {
                0 => {
                    leaf(&mut ir, &format!("m__{k}"), false);
                }
                1 => {
                    leaf(&mut ir, &format!("m__{k}"), true);
                }
                _ => {
                    let m = leaf(&mut ir, &format!("m__{k}"), false);
                    let a = sc_bit::Lit::new(ir.nodes_of(m)[0], false);
                    ir.add_output(m, "z", 0, a).unwrap();
                }
            }
        }
        ir
    };
    let (mut a, mut b) = (make(), make());
    // Every digest equal: one group of 12 with three classes.
    let ra = merge_equal_with_equal_digests(&mut a, &Serial, &dp(), &[]);
    let rb = merge_equal_with_equal_digests(&mut b, &Threads(8), &dp(), &[]);
    assert_eq!(ra, rb);
    assert!(a.content_eq(&b));
    assert_eq!(ra.merged, 9);
    let ids: Vec<u32> = a.modules().iter().map(|m| m.raw()).collect();
    assert_eq!(ids, vec![0, 1, 2]);
}

#[test]
fn many_small_groups_and_one_large_group_are_the_same_at_one_and_eight_threads() {
    let chain = |ir: &mut BitIr, name: &str, n: usize| {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let mut x = ir.and(m, a, b, None).unwrap();
        for k in 0..n {
            x = ir.xor(m, x, if k % 2 == 0 { a } else { b }, None).unwrap();
        }
        ir.add_output(m, "y", 0, x).unwrap();
        m
    };
    let make = || {
        let mut ir = BitIr::new();
        // Six contents twice each, and one content 20 times (above the small-group size).
        for k in 0..12 {
            chain(&mut ir, &format!("s{}__{k}", k % 6), k % 6 + 1);
        }
        for k in 0..20 {
            chain(&mut ir, &format!("big__{k}"), 30);
        }
        ir
    };
    let (mut a, mut b) = (make(), make());
    let ra = merge_equal(&mut a, &Serial, &dp(), &[]);
    let rb = merge_equal(&mut b, &Threads(8), &dp(), &[]);
    assert_eq!(ra, rb);
    assert!(a.content_eq(&b));
    assert_eq!(ra.merged, 6 + 19);
    assert_eq!(ra.contents, 7);
}
