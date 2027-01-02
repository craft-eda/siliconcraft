//! Groups in the area cover: a cell with several outputs is charged once, written once, decided
//! at its later root, and dropped when its leaves cost more than it saves.

#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::collections::BTreeSet;

use craft_bit::{BModuleId, BitIr, Lit};
use sc_check::comb_cut;
use sc_synth::map::multi::{Group, find};
use sc_synth::map::{enumerate_priced_nodes, enumerate_slot_nodes};
use sc_synth::{Cover, MapOpts, SeqMap, cover_demands, cover_groups, map_design, write};

use super::common::netlist_sim;
use super::map::{libs, match_lib, new_db};

fn inputs(n: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins = (0..n).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    (ir, m, ins)
}

fn xor3(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let x = ir.xor(m, a, b, None).unwrap();
    ir.xor(m, x, c, None).unwrap()
}

/// The majority as `ab | ac | bc`.
fn maj(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let ab = ir.and(m, a, b, None).unwrap();
    let ac = ir.and(m, a, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    ir.and(m, t, bc.not(), None).unwrap().not()
}

/// The cover of `m` with the groups that the pair search chooses (`on`), or without any.
fn cover_of(ir: &BitIr, m: BModuleId, on: bool) -> (Cover, Vec<Group>) {
    let nodes = ir.nodes_of(m);
    let demands: Vec<Lit> = comb_cut(ir, m).outputs.iter().map(|o| o.1).collect();
    if on {
        let cuts = enumerate_slot_nodes(ir, m, &nodes, 6, 8, match_lib());
        let (groups, _) = find(ir, &cuts, match_lib());
        let c = cover_groups(ir, m, &cuts, match_lib(), 2, &demands, &groups).unwrap();
        (c, groups)
    } else {
        let cuts = enumerate_priced_nodes(ir, m, &nodes, 6, 8, match_lib());
        let c = cover_demands(ir, m, &cuts, match_lib(), 2, &demands).unwrap();
        (c, Vec::new())
    }
}

fn name(cell: craft_core::id::LibCellId) -> String {
    libs()
        .master(cell)
        .name
        .trim_start_matches("sky130_fd_sc_hd__")
        .to_owned()
}

fn area_of(cell: &str) -> f64 {
    let id = libs().cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap();
    libs().master(id).area_um2.unwrap()
}

/// The invariants of the crate for any cover: a root appears once in all cells together, the area
/// is the sum of the cells once each, and the written netlist simulates like the Bit IR.
fn check(ir: &BitIr, m: BModuleId, c: &Cover) {
    let mut roots = BTreeSet::new();
    let mut area = 0.0;
    for g in &c.gates {
        for r in g.roots() {
            assert!(roots.insert(r.raw()), "root {r:?} twice");
        }
        area += libs().master(g.cell).area_um2.unwrap();
    }
    assert!((area - c.area).abs() < 1e-6, "{area} against {}", c.area);
    assert!(
        c.gates
            .windows(2)
            .all(|w| w[0].root.raw() < w[1].root.raw())
    );
    let mut db = new_db();
    let mut t = db.begin();
    write(ir, &[(m, c.clone())], &SeqMap::default(), libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let snap = db.snapshot();
    netlist_sim::check(ir, &SeqMap::default(), libs(), &snap.design).unwrap();
}

#[test]
fn a_full_adder_is_one_cell_charged_once() {
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    let c = maj(&mut ir, m, i[0], i[1], i[2]);
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let (off, _) = cover_of(&ir, m, false);
    let (on, groups) = cover_of(&ir, m, true);
    // The sum also pairs with a half adder of its inner XOR and AND; the cover takes the full adder.
    assert!(groups.iter().any(|g| g.size == 3), "{groups:?}");
    assert_eq!(on.gates.len(), 1, "{:?}", on.gates);
    let g = &on.gates[0];
    assert_eq!(name(g.cell), "fa_1");
    assert_eq!(g.partners.len(), 1);
    assert!((on.area - area_of("fa_1")).abs() < 1e-9, "{}", on.area);
    assert!((on.objective_passes.last().unwrap() - on.area).abs() < 1e-9);
    assert!(
        on.objective_passes.windows(2).all(|w| w[1] <= w[0] + 1e-9),
        "{:?}",
        on.objective_passes
    );
    assert!(on.area < off.area - 1.0, "{} against {}", on.area, off.area);
    check(&ir, m, &on);
    check(&ir, m, &off);
}

#[test]
fn a_half_adder_beats_a_xor_and_an_and() {
    let (mut ir, m, i) = inputs(2);
    let s = ir.xor(m, i[0], i[1], None).unwrap();
    let c = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let (on, _) = cover_of(&ir, m, true);
    assert_eq!(on.gates.len(), 1);
    assert_eq!(name(on.gates[0].cell), "ha_1");
    assert!((on.area - area_of("ha_1")).abs() < 1e-9);
    check(&ir, m, &on);
}

#[test]
fn a_group_whose_leaves_cost_more_than_it_saves_is_dropped() {
    // The half adder over the complemented inputs needs two inverters: 12.51 + 7.5 against
    // xor2 8.76 and nor2 3.75.
    let (mut ir, m, i) = inputs(2);
    let s = ir.xor(m, i[0], i[1], None).unwrap();
    let c = ir.and(m, i[0].not(), i[1].not(), None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    let nodes = ir.nodes_of(m);
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, match_lib());
    let (groups, _) = find(&ir, &cuts, match_lib());
    assert_eq!(groups.len(), 1, "the pair exists: {groups:?}");
    let (on, _) = cover_of(&ir, m, true);
    let (off, _) = cover_of(&ir, m, false);
    for g in &on.gates {
        assert!(!name(g.cell).starts_with("ha"), "{:?}", on.gates);
    }
    assert!(
        on.area <= off.area + 1e-9,
        "{} against {}",
        on.area,
        off.area
    );
    check(&ir, m, &on);
}

#[test]
fn a_group_with_one_output_used_is_priced_with_the_cell_of_the_open_output() {
    // The carry is computed and nothing reads it. `fa_1` (20.02) costs more than the two
    // `xor2_1` (2 * 8.76) that make the sum, so the cover drops the group, whichever root is
    // the later one.
    for carry_first in [false, true] {
        let (mut ir, m, i) = inputs(3);
        let s = if carry_first {
            let _ = maj(&mut ir, m, i[0], i[1], i[2]);
            xor3(&mut ir, m, i[0], i[1], i[2])
        } else {
            let s = xor3(&mut ir, m, i[0], i[1], i[2]);
            let _ = maj(&mut ir, m, i[0], i[1], i[2]);
            s
        };
        ir.add_output(m, "s", 0, s).unwrap();
        let (on, groups) = cover_of(&ir, m, true);
        let (off, _) = cover_of(&ir, m, false);
        assert!(!groups.is_empty());
        assert!(
            on.gates.iter().all(|g| name(g.cell) != "fa_1"),
            "{:?}",
            on.gates
        );
        assert!(
            (on.area - off.area).abs() < 1e-9,
            "{} {}",
            on.area,
            off.area
        );
        check(&ir, m, &on);
    }
}

#[test]
fn a_node_is_a_root_of_one_cell() {
    // One sum and two majorities over the same leaves: one full adder, the other majority a
    // cell of its own, and no root twice.
    let (mut ir, m, i) = inputs(3);
    let s = xor3(&mut ir, m, i[0], i[1], i[2]);
    let c1 = maj(&mut ir, m, i[0], i[1], i[2]);
    let c2 = maj(&mut ir, m, i[0], i[1], i[2].not());
    for (k, l) in [s, c1, c2].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let (on, _) = cover_of(&ir, m, true);
    let fa = on.gates.iter().filter(|g| name(g.cell) == "fa_1").count();
    assert_eq!(fa, 1, "{:?}", on.gates);
    check(&ir, m, &on);
}

#[test]
fn a_chain_of_adders_is_smaller_with_groups_and_writes_every_cell_once() {
    // A ripple adder of 6 bits. The greedy exact pass takes the stages whose polarities fit.
    let (mut ir, m, i) = inputs(13);
    let mut carry = i[12];
    for k in 0..6 {
        let (a, b) = (i[k], i[6 + k]);
        let s = xor3(&mut ir, m, a, b, carry);
        carry = maj(&mut ir, m, a, b, carry);
        ir.add_output(m, "s", k as u32, s).unwrap();
    }
    ir.add_output(m, "c", 0, carry).unwrap();
    let (on, _) = cover_of(&ir, m, true);
    let (off, _) = cover_of(&ir, m, false);
    let fa = on.gates.iter().filter(|g| name(g.cell) == "fa_1").count();
    assert!(fa >= 1, "{:?}", on.gates);
    assert!(on.area < off.area, "{} against {}", on.area, off.area);
    check(&ir, m, &on);
}

/// A library of the cells in `keep` and the inverter.
fn only(keep: &[&str]) -> sc_synth::MatchLib {
    let keep: Vec<String> = keep
        .iter()
        .map(|k| format!("sky130_fd_sc_hd__{k}"))
        .collect();
    let patterns: Vec<String> = (0..libs().cell_count())
        .map(|i| {
            libs()
                .master(craft_core::id::LibCellId::new(i))
                .name
                .clone()
        })
        .filter(|n| !keep.contains(n))
        .collect();
    sc_synth::MatchLib::new(libs(), &sc_synth::DontUse::new(&patterns).unwrap()).unwrap()
}

#[test]
fn a_dropped_group_swaps_the_phases_when_only_the_other_phase_has_a_cell() {
    // `s = a ^ b` is wanted in both phases and its half-adder partner `a & b` is read by dead
    // nodes only, which makes the group's share of `s` small. The library has `ha_1`,
    // `xnor2_1` and the inverter. The group gives `s` and an inverter gives `!s` (16.26); the
    // group is dropped, and then `!s` is the cell `xnor2_1` and `s` its inverter (12.51), a swap
    // of the phases: `s` has no cell without an inverter on a leaf.
    let (mut ir, m, i) = inputs(8);
    let s = ir.xor(m, i[0], i[1], None).unwrap();
    let p = ir.and(m, i[0], i[1], None).unwrap();
    for x in &i[2..] {
        let _dead = ir.and(m, p, *x, None).unwrap();
    }
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "ns", 0, s.not()).unwrap();
    let lib = only(&["ha_1", "xnor2_1", "inv_1"]);
    let nodes = ir.nodes_of(m);
    let demands: Vec<Lit> = comb_cut(&ir, m).outputs.iter().map(|o| o.1).collect();
    let cuts = enumerate_slot_nodes(&ir, m, &nodes, 6, 8, &lib);
    let (groups, _) = find(&ir, &cuts, &lib);
    assert!(groups.iter().any(|g| g.size == 2), "{groups:?}");
    let on = cover_groups(&ir, m, &cuts, &lib, 2, &demands, &groups).unwrap();
    let names: Vec<String> = on.gates.iter().map(|g| name(g.cell)).collect();
    assert_eq!(names, ["inv_1", "xnor2_1"], "{:?}", on.gates);
    assert!(
        (on.area - area_of("xnor2_1") - area_of("inv_1")).abs() < 1e-9,
        "{}",
        on.area
    );
    check(&ir, m, &on);
}

fn adders_design() -> BitIr {
    let mut ir = BitIr::new();
    for k in 0..6u32 {
        let m = ir.add_module(&format!("m{k}"));
        let i: Vec<Lit> = (0..3 * (k + 1))
            .map(|j| ir.add_input(m, "i", j).unwrap())
            .collect();
        for (n, w) in i.chunks(3).enumerate() {
            let s = xor3(&mut ir, m, w[0], w[1], w[2]);
            let c = maj(&mut ir, m, w[0], w[1], w[2]);
            ir.add_output(m, "s", n as u32, s).unwrap();
            ir.add_output(m, "c", n as u32, c).unwrap();
        }
    }
    ir
}

#[test]
fn the_netlist_does_not_depend_on_the_thread_count() {
    let ir = adders_design();
    let opts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let out = map_design(&ir, match_lib(), libs(), &opts, &mut t).unwrap();
        (out.pairs, out.stats.clone())
    };
    let first = craft_kernel::determinism_check(run);
    assert_eq!((first.0.taken, first.0.taken_pairs), (21, 21));
    assert_eq!(first.1.gates, 21);
    for threads in [1, 8] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads}"
        );
    }
}

/// One module of full adders: the cover runs alone, so its exact passes run in rounds on a pool
/// of more than one thread.
fn one_module_of_adders() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..3 * 40)
        .map(|j| ir.add_input(m, "i", j).unwrap())
        .collect();
    for (n, w) in i.chunks(3).enumerate() {
        let s = xor3(&mut ir, m, w[0], w[1], w[2]);
        let c = maj(&mut ir, m, w[0], w[1], w[2]);
        ir.add_output(m, "s", n as u32, s).unwrap();
        ir.add_output(m, "c", n as u32, c).unwrap();
    }
    ir
}

#[test]
fn the_rounds_of_the_flow_are_the_same_at_2_and_8_threads_and_absent_at_1() {
    let ir = one_module_of_adders();
    let opts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    let run = |threads: usize| {
        craft_kernel::pool(threads).unwrap().install(|| {
            let mut db = new_db();
            let mut t = db.begin();
            let out = map_design(&ir, match_lib(), libs(), &opts, &mut t).unwrap();
            (out.pairs, out.stats.clone(), out.exact)
        })
    };
    let (one, two, eight) = (run(1), run(2), run(8));
    assert_eq!(one.2, [sc_synth::RoundStats::default(); 2]);
    assert!(
        two.2.iter().all(|p| p.rounds > 0 && p.visits > 0),
        "{:?}",
        two.2
    );
    assert_eq!(two.2, eight.2);
    assert_eq!((&one.0, &one.1), (&two.0, &two.1));
    assert_eq!((&one.0, &one.1), (&eight.0, &eight.1));
}

#[test]
fn the_knob_off_takes_no_group() {
    let ir = adders_design();
    let mut db = new_db();
    let mut t = db.begin();
    let off = MapOpts {
        multi_output: false,
        ..MapOpts::default()
    };
    let out = map_design(&ir, match_lib(), libs(), &off, &mut t).unwrap();
    assert_eq!((out.pairs.taken, out.pairs.taken_pairs), (0, 0));
}

/// The cover of `m` over `lib` with the groups the pair search chooses (`on`), or without any.
fn cover_in(ir: &BitIr, m: BModuleId, lib: &sc_synth::MatchLib, on: bool) -> Cover {
    let nodes = ir.nodes_of(m);
    let demands: Vec<Lit> = comb_cut(ir, m).outputs.iter().map(|o| o.1).collect();
    let cuts = enumerate_slot_nodes(ir, m, &nodes, 6, 8, lib);
    let (groups, _) = find(ir, &cuts, lib);
    assert!(groups.iter().any(|g| g.size == 2), "{groups:?}");
    let groups = if on { groups } else { Vec::new() };
    cover_groups(ir, m, &cuts, lib, 2, &demands, &groups).unwrap()
}

/// The half-adder sum `s = a ^ b` is read in its complement only, by six gates (so the area flow
/// gives the group's cell almost entirely to the sum), and the carry `a & b` is read once: the
/// sum root has no use in the phase that `ha_1` gives.
fn latent_sum_design() -> (BitIr, BModuleId) {
    let (mut ir, m, i) = inputs(8);
    let s = ir.xor(m, i[0], i[1], None).unwrap();
    let c = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    for (k, x) in i[2..].iter().enumerate() {
        let y = ir.and(m, s, x.not(), None).unwrap();
        ir.add_output(m, "y", k as u32, y).unwrap();
    }
    (ir, m)
}

fn names_of(c: &Cover) -> Vec<String> {
    let mut n: Vec<String> = c.gates.iter().map(|g| name(g.cell)).collect();
    n.sort();
    n
}

#[test]
fn a_root_whose_group_phase_has_no_uses_takes_the_group_through_an_inverter_when_it_saves_area() {
    // The sum is read as `!s` only. Without `and2_1` the carry costs `nor2_1` and two inverters
    // (11.26): the half adder (12.51) with an inverter on its sum (3.75) gives both for 16.26,
    // against 20.02 for `xnor2_1` and the carry. The area flow gives the sum root most of the
    // cell and keeps `xnor2_1`; only the latent branch of `take_all` prices the group with the
    // inverter, and takes it.
    let (ir, m) = latent_sum_design();
    let lib = only(&["ha_1", "inv_1", "xnor2_1", "nor2_1"]);
    let on = cover_in(&ir, m, &lib, true);
    let off = cover_in(&ir, m, &lib, false);
    let mut want = vec!["ha_1".to_owned(), "inv_1".to_owned()];
    want.extend(vec!["nor2_1".to_owned(); 6]);
    assert_eq!(names_of(&on), want, "{:?}", on.gates);
    let area = area_of("ha_1") + area_of("inv_1") + 6.0 * area_of("nor2_1");
    assert!((on.area - area).abs() < 1e-9, "{}", on.area);
    assert!(on.area < off.area - 1.0, "{} against {}", on.area, off.area);
    check(&ir, m, &on);
}

#[test]
fn a_latent_group_that_loses_leaves_the_cover_as_it_was() {
    // With `and2_1` the carry is 6.26 and `xnor2_1` 8.76: 15.02 against 16.26 for the half
    // adder with the inverter. The group is priced as taken through the latent root, loses, and
    // everything comes back: the cover is the one without groups, and its area is the sum of
    // its cells (`check`).
    let (ir, m) = latent_sum_design();
    let lib = only(&["ha_1", "inv_1", "xnor2_1", "nor2_1", "and2_1"]);
    let on = cover_in(&ir, m, &lib, true);
    let off = cover_in(&ir, m, &lib, false);
    assert!(
        on.gates.iter().all(|g| name(g.cell) != "ha_1"),
        "{:?}",
        on.gates
    );
    assert_eq!(names_of(&on), names_of(&off));
    assert!(
        (on.area - off.area).abs() < 1e-9,
        "{} {}",
        on.area,
        off.area
    );
    check(&ir, m, &on);
}

/// A full adder over three gate nodes, the sum node made before the carry node or after it. The
/// leaves are AND gates of two inputs each (`nor` false: the cheap phase is the complement, a
/// NAND) or ANDs of two complemented inputs (`nor` true: the cheap phase is the node, a NOR).
/// The outputs are read in the phase that the cheaper wiring does not give for free: complemented
/// after the AND leaves, plain after the NOR leaves.
fn adder_over_gates(carry_first: bool, nor: bool) -> (BitIr, BModuleId) {
    let (mut ir, m, i) = inputs(6);
    let g: Vec<Lit> = (0..3)
        .map(|k| {
            let (a, b) = (i[2 * k], i[2 * k + 1]);
            if nor {
                ir.and(m, a.not(), b.not(), None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            }
        })
        .collect();
    let (s, c) = if carry_first {
        let c = maj(&mut ir, m, g[0], g[1], g[2]);
        (xor3(&mut ir, m, g[0], g[1], g[2]), c)
    } else {
        let s = xor3(&mut ir, m, g[0], g[1], g[2]);
        (s, maj(&mut ir, m, g[0], g[1], g[2]))
    };
    let (s, c) = if nor { (s, c) } else { (s.not(), c.not()) };
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    (ir, m)
}

/// The inputs of the full adder cell of the cover of `adder_over_gates`: whether each is the
/// complement of its gate.
fn adder_inputs(carry_first: bool, nor: bool) -> Vec<bool> {
    let (ir, m) = adder_over_gates(carry_first, nor);
    let (cover, groups) = cover_of(&ir, m, true);
    assert!(
        groups.iter().any(|g| g.size == 3),
        "carry first {carry_first}, nor {nor}: {groups:?}"
    );
    let fa: Vec<_> = cover
        .gates
        .iter()
        .filter(|g| name(g.cell).starts_with("fa_"))
        .collect();
    assert_eq!(fa.len(), 1, "carry first {carry_first}, nor {nor}");
    fa[0].inputs.iter().map(|l| l.is_compl()).collect()
}

#[test]
fn the_cover_takes_the_wiring_of_a_full_adder_that_reads_its_leaves_in_the_cheap_phase() {
    for carry_first in [false, true] {
        // A NAND is cheaper than an AND: the wiring with the inputs negated, which then gives
        // the complemented outputs the outputs read.
        assert_eq!(adder_inputs(carry_first, false), [true; 3], "AND leaves");
        // A NOR is cheaper than an OR: the plain wiring.
        assert_eq!(adder_inputs(carry_first, true), [false; 3], "NOR leaves");
    }
}

#[test]
fn both_duals_of_a_full_adder_are_alternatives_of_the_cover() {
    let (ir, m) = adder_over_gates(false, false);
    let (_, groups) = cover_of(&ir, m, true);
    let fa: Vec<&Group> = groups.iter().filter(|g| g.size == 3).collect();
    let neg: BTreeSet<u8> = fa.iter().map(|g| g.in_neg.count_ones() as u8).collect();
    assert_eq!(fa.len(), 2, "{fa:?}");
    assert_eq!(neg, BTreeSet::from([0, 3]));
}

#[test]
fn the_alternatives_of_a_full_adder_do_not_depend_on_the_order_the_nodes_were_made() {
    for nor in [false, true] {
        let mut lists = Vec::new();
        for carry_first in [false, true] {
            let (ir, m) = adder_over_gates(carry_first, nor);
            let (_, groups) = cover_of(&ir, m, true);
            lists.push(
                groups
                    .iter()
                    .filter(|g| g.size == 3)
                    .map(|g| g.in_neg)
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(lists[0], lists[1], "nor {nor}");
    }
}
