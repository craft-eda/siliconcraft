//! Scoped maps: the critical-set selector on hand slacks, the region of hand gates and the
//! map record.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; the literals are named as in the formulas"
)]

use sc_bit::{BitIr, Lit};
use sc_core::id::{InstId, LibCellId, ModuleId, NetId};
use sc_synth::{Critical, MapRecord, ModuleNets, region};

/// Six gates (instance IDs 10..16) with these slacks in ps.
const SLACK: [f64; 6] = [-300.0, 50.0, -100.0, f64::INFINITY, f64::NAN, -300.0];
const IDS: [u32; 6] = [15, 11, 12, 13, 14, 10];

fn picked(c: Critical) -> Vec<u32> {
    let p = c.pick(&SLACK, &IDS);
    IDS.iter()
        .zip(p)
        .filter(|(_, p)| *p)
        .map(|(i, _)| *i)
        .collect()
}

#[test]
fn each_selector_mode_picks_the_expected_gates() {
    let slack = |ps: f64| Critical::from_knobs("slack", ps, 0.0, 0.0).unwrap();
    // Below 0 ps: the three negative ones; never the infinite or NaN slack.
    assert_eq!(picked(slack(0.0)), vec![15, 12, 10]);
    assert_eq!(picked(slack(-100.0)), vec![15, 10], "strictly below");
    assert_eq!(picked(slack(1e9)), vec![15, 11, 12, 10]);
    // Within r times the WNS (-300): r = 0.5 takes slack <= -150, r = 1.2 takes <= 60.
    let wns = |r: f64| Critical::from_knobs("wns_range", 0.0, r, 0.0).unwrap();
    assert_eq!(picked(wns(0.5)), vec![15, 10]);
    assert_eq!(picked(wns(1.2)), vec![15, 11, 12, 10]);
    // The worst p percent, ties by instance ID: 34 % of 6 is 3 gates (10, 15, 12) rounded up; the
    // tie at -300 ps goes to the lower ID first, so 16 % (one gate, rounded up) takes 10.
    let pct = |p: f64| Critical::from_knobs("percent_cells", 0.0, 0.0, p).unwrap();
    assert_eq!(picked(pct(16.0)), vec![10]);
    assert_eq!(picked(pct(34.0)), vec![15, 12, 10]);
    assert_eq!(picked(pct(100.0)).len(), 6);
    assert_eq!(picked(pct(0.0)), Vec::<u32>::new());
    assert!(Critical::from_knobs("endpoints", 0.0, 0.0, 0.0).is_none());
}

/// `y = (a & b) & (c ^ d)`, `z = y & e`, mapped as three gates: `g0` at `a & b`, `g1` at `y`
/// (covering `c ^ d`), `g2` at `z`.
fn hand() -> (BitIr, ModuleNets, [Lit; 8]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..5).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let cd = ir.xor(m, i[2], i[3], None).unwrap();
    let y = ir.and(m, ab, cd, None).unwrap();
    let z = ir.and(m, y, i[4], None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    let mut nets: Vec<(Lit, NetId)> = i
        .iter()
        .enumerate()
        .map(|(k, l)| (*l, NetId::new(u32::try_from(k).unwrap())))
        .collect();
    nets.extend([(ab, NetId::new(5)), (y, NetId::new(6)), (z, NetId::new(7))]);
    nets.sort_by_key(|e| e.0.raw());
    let e = ModuleNets {
        bit: m,
        module: ModuleId::new(0),
        nets,
        gates: vec![
            (ab, InstId::new(20)),
            (y, InstId::new(21)),
            (z, InstId::new(22)),
        ],
    };
    (ir, e, [i[0], i[1], i[2], i[3], i[4], ab, cd, y])
}

#[test]
fn a_region_is_the_cover_of_its_gates_and_the_halo_adds_their_fanin_gates() {
    let (ir, e, [a, b, c, d, _, ab, cd, y]) = hand();
    let m = e.bit;
    let none = |_: InstId| false;
    // g1 alone: its nodes are y and c ^ d; its leaves the net of a & b and c, d.
    let r = region(&ir, m, &e, &[(y, InstId::new(21))], 0, &none);
    assert_eq!(r.gates, vec![(y, InstId::new(21))]);
    assert_eq!(r.nodes, vec![cd.node(), y.node()]);
    assert_eq!(r.leaves, vec![c, d, ab]);
    // One level of halo adds g0, which drives the leaf a & b; inputs have no gate.
    let r = region(&ir, m, &e, &[(y, InstId::new(21))], 1, &none);
    assert_eq!(r.gates, vec![(ab, InstId::new(20)), (y, InstId::new(21))]);
    assert_eq!(r.nodes, vec![ab.node(), cd.node(), y.node()]);
    assert_eq!(r.leaves, vec![a, b, c, d]);
    // An excluded gate is never added by the halo: its root stays a leaf.
    let r = region(&ir, m, &e, &[(y, InstId::new(21))], 2, &|i| i.raw() == 20);
    assert_eq!(r.gates, vec![(y, InstId::new(21))]);
    assert_eq!(r.leaves, vec![c, d, ab]);
}

#[test]
fn the_map_record_keeps_the_last_row_of_an_instance_and_edits() {
    let r = MapRecord::new(&[
        (InstId::new(5), LibCellId::new(1)),
        (InstId::new(2), LibCellId::new(3)),
        (InstId::new(5), LibCellId::new(4)),
    ]);
    assert_eq!(r.cell(InstId::new(5)), Some(LibCellId::new(4)));
    assert_eq!(r.cell(InstId::new(2)), Some(LibCellId::new(3)));
    assert_eq!(r.cell(InstId::new(3)), None);
    let r = r.edited(&[InstId::new(2)], &[(InstId::new(9), LibCellId::new(7))]);
    assert_eq!(
        r.rows(),
        vec![
            (InstId::new(5), LibCellId::new(4)),
            (InstId::new(9), LibCellId::new(7))
        ]
    );
}

/// A half adder `s = a ^ b`, `c = a & b` on one instance (ID 30), and `z = s & c` on gate 31.
fn adder_nets() -> (BitIr, ModuleNets, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let s = ir.xor(m, a, b, None).unwrap();
    let c = ir.and(m, a, b, None).unwrap();
    let z = ir.and(m, s, c, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    let nets = vec![
        (a, NetId::new(0)),
        (b, NetId::new(1)),
        (s, NetId::new(2)),
        (c, NetId::new(3)),
        (z, NetId::new(4)),
    ];
    let e = ModuleNets {
        bit: m,
        module: ModuleId::new(0),
        nets,
        gates: vec![
            (s, InstId::new(30)),
            (c, InstId::new(30)),
            (z, InstId::new(31)),
        ],
    };
    (ir, e, [a, b, s, c])
}

#[test]
fn a_region_that_reaches_one_root_of_a_cell_with_two_outputs_takes_both() {
    let (ir, e, [a, b, s, c]) = adder_nets();
    let none = |_: InstId| false;
    // Asked for the root `c` only, the region has the instance of both roots, so the cell is
    // never cut in two.
    let r = region(&ir, e.bit, &e, &[(c, InstId::new(30))], 0, &none);
    assert_eq!(
        r.gates,
        vec![(s, InstId::new(30)), (c, InstId::new(30))],
        "{r:?}"
    );
    assert_eq!(r.nodes, vec![s.node(), c.node()]);
    assert_eq!(r.leaves, vec![a, b]);
    // The halo reaches the cell from the gate that reads its roots.
    let z = e.gates[2].0;
    let r = region(&ir, e.bit, &e, &[(z, InstId::new(31))], 1, &none);
    assert_eq!(r.gates.len(), 3, "{r:?}");
    // The units of the table are the instances, not the rows.
    let (rows, insts) = e.units();
    assert_eq!(rows, vec![0, 0, 1]);
    assert_eq!(insts, vec![InstId::new(30), InstId::new(31)]);
}
