//! The backward phase of the gain mapper (`map/gain.rs`, Hu et al., DAC 2003, sections 3.2.1 and
//! 3.2.3): the largest max load wins, reuse and a second selection, the note for a required
//! time below the forward minimum, the conditions and EQ8 against EQ9 on hand numbers, the
//! cover gates and the same result on every run.
//!
//! Fixture: leaves `a` and `b` (nodes 0 and 1, max load 100) and node 2 with two matches on them.
//! Class 0 (cell 10, area 4): delay 10, `C_IN` 1, `C_L` 4. Class 1 (cell 20, area 4.4): delay 11,
//! `C_IN` 1, `C_L` 5. `C_2pin` is 0.5. So the front of node 2 is `(10, 4)` and `(11, 5)`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "tests; the numbers are chosen so that the arithmetic is exact or compared with a tolerance"
)]

use sc_bit::{Lit, NodeId};
use sc_core::id::LibCellId;
use sc_synth::codes::SYN0438;
use sc_synth::map::gain::{
    Drive, Fronts, GainMatch, GainNode, InstRef, Leaf, Output, Problem, SelectError, forward,
    select, select_refined,
};
use sc_synth::matchlib::gain::{GainCell, GainClass, GainLib, Spread};

fn class(inputs: u8, bits: u64, delay: f64, gain: f64, members: &[(u32, f64)]) -> GainClass {
    let c_in_ff: Vec<f64> = members.iter().map(|m| m.1).collect();
    GainClass {
        inputs,
        bits,
        footprint: None,
        e: 1.0,
        p: 1.0,
        gain,
        delay_ps: delay,
        members: members
            .iter()
            .map(|&(c, cap)| GainCell {
                cell: LibCellId::new(c),
                e: 1.0,
                p: 1.0,
                c_in_ff: cap,
            })
            .collect(),
        c_l_ff: c_in_ff.iter().map(|c| c * gain).collect(),
        c_in_ff,
        spread: Spread {
            e_min: 1.0,
            e_max: 1.0,
            p_min: 1.0,
            p_max: 1.0,
        },
    }
}

fn lib(classes: Vec<GainClass>) -> GainLib {
    GainLib {
        global_gain: 4.0,
        target_slew_ps: 10.0,
        e_inv: 1.0,
        classes,
        notes: Vec::new(),
    }
}

fn pi() -> GainNode {
    GainNode {
        inputs: [
            Some(Drive {
                arrival_ps: 0.0,
                max_load_ff: 100.0,
            }),
            None,
        ],
        matches: Vec::new(),
    }
}

fn gate(class: u32, leaves: &[u32]) -> GainMatch {
    GainMatch {
        class,
        phase: 0,
        leaves: leaves.iter().map(|&n| Leaf { node: n, phase: 0 }).collect(),
    }
}

fn two_way() -> Fix {
    let l = lib(vec![
        class(2, 0b0111, 10.0, 4.0, &[(10, 1.0)]),
        class(2, 0b0111, 11.0, 5.0, &[(20, 1.0)]),
    ]);
    let nodes = vec![
        pi(),
        pi(),
        GainNode {
            inputs: [None, None],
            matches: vec![gate(0, &[0, 1]), gate(1, &[0, 1])],
        },
    ];
    Fix::new(l, nodes)
}

fn area(c: LibCellId) -> f64 {
    match c.raw() {
        10 => 4.0,
        20 => 4.4,
        _ => 1.0,
    }
}

fn out(node: u32, phase: u8, load: f64, required: Option<f64>) -> Output {
    Output {
        node,
        phase,
        load_ff: load,
        required_ps: required,
    }
}

const C2PIN: f64 = 0.5;

struct Fix {
    lib: GainLib,
    nodes: Vec<GainNode>,
    fronts: Fronts,
}

impl Fix {
    fn new(lib: GainLib, nodes: Vec<GainNode>) -> Fix {
        let fronts = forward(&lib, &nodes, C2PIN).unwrap();
        Fix { lib, nodes, fronts }
    }

    fn problem<'a>(&'a self, outputs: &'a [Output]) -> Problem<'a> {
        Problem {
            lib: &self.lib,
            nodes: &self.nodes,
            fronts: &self.fronts,
            c2pin_ff: C2PIN,
            outputs,
            area: &area,
        }
    }
}

fn at(node: u32, phase: u8, copy: u16) -> InstRef {
    InstRef { node, phase, copy }
}

fn cells_at(sel: &sc_synth::map::gain::Selection, p: &Problem<'_>, node: u32) -> Vec<u32> {
    sel.instances(p)
        .iter()
        .filter(|i| i.at.node == node)
        .map(|i| i.cell.unwrap().raw())
        .collect()
}

#[test]
fn the_front_of_the_fixture_is_as_documented() {
    let f = two_way();
    let v: Vec<(f64, f64)> = f
        .fronts
        .front(2, 0)
        .iter()
        .map(|s| (s.d_ps, s.l_ff))
        .collect();
    assert_eq!(v, vec![(10.0, 4.0), (11.0, 5.0)]);
}

#[test]
fn the_largest_max_load_wins_over_a_faster_solution_with_less_drive() {
    let f = two_way();
    // Both meet D <= 11 and L > 2; (11, 5) has the larger max load although (10, 4) is faster.
    let outs = [out(2, 0, 2.0, Some(11.0))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    assert_eq!(cells_at(&sel, &p, 2), vec![20]);
    // With a required time of 10.5 only the fast one meets it.
    let outs = [out(2, 0, 2.0, Some(10.5))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    assert_eq!(cells_at(&sel, &p, 2), vec![10]);
}

#[test]
fn a_solution_that_meets_the_new_constraint_is_reused_and_otherwise_a_second_is_selected() {
    let f = two_way();
    // P: critical (slack 0), takes (10, 4). Q (load 3) is met by it: reuse. R (load 4.5) is not
    // (4 is not above 4.5): a second solution, (11, 5), so a second copy.
    let outs = [
        out(2, 0, 2.0, Some(10.0)),
        out(2, 0, 3.0, Some(100.0)),
        out(2, 0, 4.5, Some(100.0)),
    ];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    assert_eq!(cells_at(&sel, &p, 2), vec![10, 20]);
    assert_eq!(
        sel.output_refs(),
        vec![at(2, 0, 0), at(2, 0, 0), at(2, 0, 1)]
    );
}

#[test]
fn an_output_without_a_required_time_takes_the_target_delay() {
    let f = two_way();
    // The smallest D above the load is 10 for A and 11 for B, so the target delay is 11 and A,
    // which could stop at 10, is held to 11 and takes the larger max load.
    let outs = [out(2, 0, 2.0, None), out(2, 0, 4.5, None)];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    assert_eq!(cells_at(&sel, &p, 2), vec![20]);
    assert_eq!(sel.notes().len(), 0);
}

#[test]
fn a_required_time_below_the_forward_minimum_takes_the_minimum_and_gives_a_note() {
    let f = two_way();
    let outs = [out(2, 0, 2.0, Some(5.0))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    assert_eq!(sel.notes().len(), 1);
    assert_eq!(sel.notes()[0].code().as_str(), SYN0438.as_str());
    assert!(
        sel.notes()[0].message.contains("10 ps"),
        "{}",
        sel.notes()[0].message
    );
    // It is held to 10 ps, the minimum, and not to its 5 ps (which nothing meets).
    assert_eq!(cells_at(&sel, &p, 2), vec![10]);
    // Exactly the minimum is no note.
    let outs = [out(2, 0, 2.0, Some(10.0))];
    let p = f.problem(&outs);
    assert_eq!(select(&p).unwrap().notes().len(), 0);
}

#[test]
fn a_given_required_time_before_the_largest_solution_stays_the_given_one() {
    // The output takes (11, 5) and a given R of 8 is earlier than its D. The selection holds
    // the output to 11 (nothing meets 8), the timer still gets the given 8, and the message
    // says that R is earlier than the arrival of the solution taken, not of the smallest one.
    let f = two_way();
    let outs = [out(2, 0, 7.0, Some(8.0))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    let codes: Vec<_> = sel.notes().iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["SYN0459", "SYN0460"]);
    assert_eq!(sel.output_required(), [8.0]);
    assert_eq!(cells_at(&sel, &p, 2), vec![20]);
    let m = &sel.notes()[1].message;
    assert!(
        m.contains("8 ps") && m.contains("11 ps") && m.contains("largest max load"),
        "{m}"
    );
    // A given R that the solution meets gives no second note.
    let outs = [out(2, 0, 7.0, Some(12.0))];
    let sel = select(&f.problem(&outs)).unwrap();
    assert_eq!(sel.notes().len(), 1);
    assert_eq!(sel.output_required(), [12.0]);
}

#[test]
fn a_load_above_every_max_load_takes_the_largest_with_a_note() {
    // Hu assumes that a solution drives the load of an output (p. 577). Where none does the
    // output takes the solution of the largest max load, (11, 5), and says so.
    let f = two_way();
    let outs = [out(2, 0, 7.0, None)];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    let notes: Vec<_> = sel
        .notes()
        .iter()
        .map(|n| {
            (
                n.code().as_str(),
                n.payload["load_ff"].as_f64(),
                n.payload["max_load_ff"].as_f64(),
            )
        })
        .collect();
    assert_eq!(notes, [("SYN0459", Some(7.0), Some(5.0))]);
    assert_eq!(sel.output_required(), [11.0]);
    assert_eq!(cells_at(&sel, &p, 2), vec![20]);
    // A load that the largest solution drives gives no note.
    let outs = [out(2, 0, 4.5, None)];
    assert_eq!(select(&f.problem(&outs)).unwrap().notes(), []);
}

#[test]
fn an_output_that_no_solution_serves_at_all_is_an_error() {
    // Phase 1 of an input has no solution.
    let f = two_way();
    let outs = [out(0, 1, 1.0, None)];
    assert_eq!(
        select(&f.problem(&outs)).err(),
        Some(SelectError::NoSolution { node: 0, phase: 1 })
    );
    let outs = [out(9, 0, 1.0, None)];
    assert_eq!(
        select(&f.problem(&outs)).err(),
        Some(SelectError::BadOutput { index: 0 })
    );
}

/// Two outputs of load `load` on node 2, held to 11 ps: they select `(11, 5)`, the cell of area
/// 4.4. The refinement may replace it by `(10, 4)`, cell 10, area 4.
fn refine_with(load: f64) -> (u32, Vec<u32>, f64, f64, f64, f64) {
    let f = two_way();
    let outs = [out(2, 0, load, Some(11.0)), out(2, 0, load, Some(11.0))];
    let p = f.problem(&outs);
    let sel0 = select(&p).unwrap();
    assert_eq!(cells_at(&sel0, &p, 2), vec![20]);
    let c = sel0.cost(&p, at(2, 0, 0)).unwrap();
    let sel = select_refined(&p).unwrap();
    (
        sel.replaced(),
        cells_at(&sel, &p, 2),
        c.fa,
        c.fc,
        c.fd,
        c.eq8(),
    )
}

#[test]
fn eq8_replaces_the_solution_when_both_drive_all_fanouts() {
    // Load 1 each: 2 in all. (11, 5) and (10, 4) both drive it (5 > 2, 4 > 2).
    // Leaves a and b: load 1 + 0.5 = 1.5, spare 100 - 1.5 = 98.5 each, FD = 197. FC = 1 + 1.
    // EQ8 of the selected (cell 20): 4.4 * 2 / 197 = 0.04467. Of (10, 4): 4 * 2 / 197 = 0.04061.
    let (replaced, cells, fa, fc, fd, eq8) = refine_with(1.0);
    assert_eq!((fa, fc, fd), (4.4, 2.0, 197.0));
    assert!((eq8 - 4.4 * 2.0 / 197.0).abs() < 1e-12);
    assert_eq!(replaced, 1);
    assert_eq!(cells, vec![10]);
}

#[test]
fn eq9_keeps_the_solution_that_eq8_would_replace_when_neither_drives_all_fanouts() {
    // Load 3 each: 6 in all, above both max loads (5 and 4): condition 3, EQ9.
    // EQ9 of cell 20: 4.4 * 2 / (197 * 5) = 0.008934. Of cell 10: 8 / (197 * 4) = 0.010152.
    // EQ8 alone would prefer cell 10 (0.04061 < 0.04467); EQ9 divides by L and keeps cell 20.
    let (replaced, cells, ..) = refine_with(3.0);
    assert_eq!(replaced, 0);
    assert_eq!(cells, vec![20]);
    let f = two_way();
    let outs = [out(2, 0, 3.0, Some(11.0)), out(2, 0, 3.0, Some(11.0))];
    let p = f.problem(&outs);
    let c = select(&p).unwrap().cost(&p, at(2, 0, 0)).unwrap();
    assert!(!c.drives_all);
    assert!((c.eq9() - 4.4 * 2.0 / (197.0 * 5.0)).abs() < 1e-12);
    assert!(c.eq9() < 8.0 / (197.0 * 4.0) && c.eq8() > 8.0 / 197.0);
}

#[test]
fn a_solution_that_drives_all_fanouts_beats_a_cheaper_one_that_does_not() {
    // Load 2 each: 4 in all. (11, 5) drives it, (10, 4) does not (4 is not above 4): condition 1
    // keeps cell 20 although EQ8 would prefer cell 10.
    let (replaced, cells, ..) = refine_with(2.0);
    assert_eq!(replaced, 0);
    assert_eq!(cells, vec![20]);
}

#[test]
fn a_candidate_has_to_meet_the_constraint_of_the_selected_solution() {
    // The single output asks for D <= 10: the refinement may not take a slower solution even
    // though it has the larger max load.
    let f = two_way();
    let outs = [out(2, 0, 1.0, Some(10.0))];
    let p = f.problem(&outs);
    let sel = select_refined(&p).unwrap();
    assert_eq!(cells_at(&sel, &p, 2), vec![10]);
    assert_eq!(sel.replaced(), 0);
}

/// Node 3 is an inverter class over node 2 (class 2: cell 30, delay 5, `C_IN` 1, `C_L` 6).
fn with_inverter() -> Fix {
    let mut fix = two_way();
    fix.lib.classes.push(class(1, 0b01, 5.0, 6.0, &[(30, 1.0)]));
    fix.nodes.push(GainNode {
        inputs: [None, None],
        matches: vec![gate(2, &[2])],
    });
    Fix::new(fix.lib, fix.nodes)
}

fn lits(n: u32) -> Vec<Lit> {
    (0..n).map(|i| Lit::new(NodeId::new(i), false)).collect()
}

#[test]
fn the_selection_is_a_set_of_gates_of_the_cover_with_the_copy_each_gate_reads() {
    let f = with_inverter();
    // Output 0 needs load 4.5 within 11 ps: (11, 5) of node 2. Output 1, the inverter, has
    // 15 ps and so asks node 2 for D <= 10 (15 - 5): the first copy does not meet it, a second
    // copy (10, 4) is selected and the inverter reads copy 1.
    let outs = [out(2, 0, 4.5, Some(11.0)), out(3, 0, 1.0, Some(15.0))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    let g = sel.gates(&p, &lits(4));
    assert_eq!(g.len(), 3);
    let l2 = Lit::new(NodeId::new(2), false);
    let l3 = Lit::new(NodeId::new(3), false);
    let l0 = Lit::new(NodeId::new(0), false);
    let l1 = Lit::new(NodeId::new(1), false);
    assert_eq!((g[0].root, g[0].copy, g[0].cell.raw()), (l2, 0, 20));
    assert_eq!((g[1].root, g[1].copy, g[1].cell.raw()), (l2, 1, 10));
    assert_eq!(g[0].inputs, vec![l0, l1]);
    assert_eq!(g[0].input_copies.len(), 0);
    assert_eq!((g[2].root, g[2].copy, g[2].cell.raw()), (l3, 0, 30));
    assert_eq!(g[2].inputs, vec![l2]);
    assert_eq!(g[2].input_copies, vec![1]);
    // The sources are no gates.
    assert!(g.iter().all(|x| x.root != l0 && x.root != l1));
}

#[test]
fn an_inverter_solution_of_the_other_phase_reads_the_node_it_inverts() {
    // One source and an inverter match: phase 0 is the inverter (5, 6); phase 1 is a second
    // inverter on it (10, 6). The output reads phase 1.
    let l = lib(vec![class(1, 0b01, 5.0, 6.0, &[(30, 1.0)])]);
    let nodes = vec![
        pi(),
        GainNode {
            inputs: [None, None],
            matches: vec![gate(0, &[0])],
        },
    ];
    let f = Fix::new(l, nodes);
    let outs = [out(1, 1, 1.0, None)];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    let g = sel.gates(&p, &lits(2));
    let n1 = Lit::new(NodeId::new(1), false);
    assert_eq!(g.len(), 2);
    assert_eq!(
        (g[0].root, g[0].inputs.clone()),
        (n1, vec![Lit::new(NodeId::new(0), false)])
    );
    assert_eq!((g[1].root, g[1].inputs.clone()), (n1.not(), vec![n1]));
}

#[test]
fn the_result_is_the_same_on_every_run() {
    let f = with_inverter();
    let outs = [
        out(2, 0, 4.5, Some(11.0)),
        out(3, 0, 1.0, Some(15.0)),
        out(2, 0, 1.0, None),
    ];
    let p = f.problem(&outs);
    let a = select_refined(&p).unwrap();
    let b = select_refined(&p).unwrap();
    assert_eq!(a.instances(&p), b.instances(&p));
    assert_eq!(a.output_refs(), b.output_refs());
}

/// Node 3 has two matches: an inverter over node 2 (a nand of `a` and `b`), front `(15, 6)`, and
/// a nand of `a` and `b` of cell `alt` (delay 12, `C_L` 4), front `(12, 4)`.
fn chain(alt: u32) -> Fix {
    let l = lib(vec![
        class(2, 0b0111, 10.0, 4.0, &[(10, 1.0)]),
        class(1, 0b01, 5.0, 6.0, &[(30, 1.0)]),
        class(2, 0b0111, 12.0, 4.0, &[(alt, 1.0)]),
    ]);
    let nodes = vec![
        pi(),
        pi(),
        GainNode {
            inputs: [None, None],
            matches: vec![gate(0, &[0, 1])],
        },
        GainNode {
            inputs: [None, None],
            matches: vec![gate(1, &[2]), gate(2, &[0, 1])],
        },
    ];
    Fix::new(l, nodes)
}

#[test]
fn a_replacement_releases_the_fanin_gates_that_nothing_else_reads() {
    // Output 3 with 15 ps selects the inverter chain: nand (4) and inverter (1), FFR area 5.
    // The nand of cell 50 (area 1) is cheaper by EQ8 (1 * 2 / 197 against 5 * 2 / 197) and
    // meets 15 ps: the refinement takes it and the nand of node 2 goes.
    let f = chain(50);
    let outs = [out(3, 0, 1.0, Some(15.0))];
    let p = f.problem(&outs);
    let sel0 = select(&p).unwrap();
    assert_eq!(cells_at(&sel0, &p, 2), vec![10]);
    assert_eq!(cells_at(&sel0, &p, 3), vec![30]);
    let cost = sel0.cost(&p, at(3, 0, 0)).unwrap();
    assert_eq!((cost.fa, cost.fc, cost.fd), (5.0, 2.0, 197.0));
    let sel = select_refined(&p).unwrap();
    assert_eq!(sel.replaced(), 1);
    assert_eq!(cells_at(&sel, &p, 2), Vec::<u32>::new());
    assert_eq!(cells_at(&sel, &p, 3), vec![50]);
    let g = sel.gates(&p, &lits(4));
    assert_eq!(g.len(), 1);
    // The leaves now see one reader each again: 1.5 in all.
    let a = sel
        .instances(&p)
        .into_iter()
        .find(|i| i.at.node == 0)
        .unwrap();
    assert_eq!(a.load_ff, 1.5);
}

#[test]
fn a_candidate_that_loses_leaves_the_network_as_it_was() {
    // The same network with the alternative at area 100: it loses and is undone, with the
    // instance, its readers and the loads as before.
    let f = chain(51);
    let outs = [out(3, 0, 1.0, Some(15.0))];
    let p = f.problem(&outs);
    let before = select(&p).unwrap();
    let area100 = |c: LibCellId| if c.raw() == 51 { 100.0 } else { area(c) };
    let p100 = Problem {
        area: &area100,
        ..f.problem(&outs)
    };
    let after = select_refined(&p100).unwrap();
    assert_eq!(after.replaced(), 0);
    assert_eq!(before.instances(&p), after.instances(&p));
    assert_eq!(before.output_refs(), after.output_refs());
}

fn node_with(inputs: Option<Drive>, matches: Vec<GainMatch>) -> GainNode {
    GainNode {
        inputs: [inputs, None],
        matches,
    }
}

/// `(copy, cell)` of the instances of a node.
fn insts_at(
    sel: &sc_synth::map::gain::Selection,
    p: &Problem<'_>,
    node: u32,
) -> Vec<(u16, Option<u32>)> {
    sel.instances(p)
        .iter()
        .filter(|i| i.at.node == node && i.at.phase == 0)
        .map(|i| (i.at.copy, i.cell.map(LibCellId::raw)))
        .collect()
}

#[test]
fn the_load_asked_of_a_fanin_includes_the_wire_of_the_pin() {
    // Node 2 has its drive (0, 1.5) and the nand solutions (10, 4) and (11, 5). Node 3 is an
    // inverter (C_IN 1) on it, so its fanin is asked for 1 + 0.5 = 1.5: the drive, with 1.5
    // not above 1.5, is no reuse for it, although 1.5 is above its C_IN of 1.
    let mut f = two_way();
    f.nodes[2].inputs[0] = Some(Drive {
        arrival_ps: 0.0,
        max_load_ff: 1.5,
    });
    f.lib.classes.push(class(1, 0b01, 5.0, 6.0, &[(30, 1.0)]));
    f.nodes.push(node_with(None, vec![gate(2, &[2])]));
    let f = Fix::new(f.lib, f.nodes);
    let outs = [out(2, 0, 1.0, Some(5.0)), out(3, 0, 1.0, Some(30.0))];
    let p = f.problem(&outs);
    let sel = select(&p).unwrap();
    let inv = sel
        .instances(&p)
        .into_iter()
        .find(|i| i.at.node == 3)
        .unwrap();
    // Copy 0 of node 2 is the drive (output 0 took it); the inverter reads another instance.
    assert_eq!(inv.inputs.len(), 1);
    assert_eq!(inv.inputs[0].node, 2);
    assert_ne!(inv.inputs[0].copy, 0);
    assert_eq!(insts_at(&sel, &p, 2)[0], (0, None));
}

/// A chain of `n` nodes, each a nand of the node before and the source, in two classes.
fn long_chain(n: u32) -> Fix {
    let l = lib(vec![
        class(2, 0b0111, 10.0, 4.0, &[(10, 1.0)]),
        class(2, 0b0111, 11.0, 5.0, &[(20, 1.0)]),
    ]);
    let mut nodes = vec![GainNode {
        inputs: [
            Some(Drive {
                arrival_ps: 0.0,
                max_load_ff: 1e12,
            }),
            None,
        ],
        matches: Vec::new(),
    }];
    for k in 1..=n {
        let prev = if k == 1 { 0 } else { k - 1 };
        nodes.push(node_with(
            None,
            vec![gate(0, &[prev, 0]), gate(1, &[prev, 0])],
        ));
    }
    Fix::new(l, nodes)
}

fn chain_work(n: u32) -> (u64, u32) {
    let f = long_chain(n);
    let outs = [out(n, 0, 1.0, Some(1e6))];
    let p = f.problem(&outs);
    let sel = select_refined(&p).unwrap();
    (sel.work(), sel.replaced())
}

#[test]
fn the_work_of_the_refinement_grows_linearly_on_a_deep_chain() {
    // The selection takes the slow solution at every node and the refinement tries the fast one
    // at every node. Walking the region of every node would make 400 nodes 16 times the work of
    // 100; the memos keep it near 4 times.
    let (w100, r100) = chain_work(100);
    let (w400, r400) = chain_work(400);
    assert!(r100 > 0 && r400 > 0, "trials that win: {r100} {r400}");
    assert!(w100 > 100, "work {w100}");
    assert!(w400 < 6 * w100, "work grew from {w100} to {w400}");
}

#[test]
fn a_reader_of_a_replaced_instance_gets_its_arrival_again() {
    // The inverter chain of node 3 (15 ps) is replaced by the nand of cell 50 (12 ps). Node 4,
    // an inverter on node 3, was 20 ps and is 17 ps.
    let mut f = chain(50);
    f.nodes.push(node_with(None, vec![gate(1, &[3])]));
    let f = Fix::new(f.lib, f.nodes);
    let outs = [out(4, 0, 1.0, Some(20.0))];
    let p = f.problem(&outs);
    let before = select(&p).unwrap().instances(&p);
    assert_eq!(
        before.iter().find(|i| i.at.node == 4).unwrap().arrival_ps,
        20.0
    );
    let sel = select_refined(&p).unwrap();
    assert_eq!(sel.replaced(), 1);
    let after = sel.instances(&p);
    assert_eq!(
        after.iter().find(|i| i.at.node == 3).unwrap().arrival_ps,
        12.0
    );
    assert_eq!(
        after.iter().find(|i| i.at.node == 4).unwrap().arrival_ps,
        17.0
    );
}

#[test]
fn a_region_with_saturated_leaves_is_still_ordered_by_its_numerator() {
    // The sources have a max load of 2 and carry 1.9 for an output each besides the pin of the
    // region: no spare drive for either solution. Both FD are 0, and FA * FC decides:
    // 4.4 * 2 for the selected cell 20 against 4 * 2 for cell 10.
    let mut f = two_way();
    for n in 0..2 {
        f.nodes[n].inputs[0] = Some(Drive {
            arrival_ps: 0.0,
            max_load_ff: 2.0,
        });
    }
    let f = Fix::new(f.lib, f.nodes);
    let outs = [
        out(2, 0, 1.0, Some(11.0)),
        out(2, 0, 1.0, Some(11.0)),
        out(0, 0, 1.9, None),
        out(1, 0, 1.9, None),
    ];
    let p = f.problem(&outs);
    let sel0 = select(&p).unwrap();
    let cost = sel0.cost(&p, at(2, 0, 0)).unwrap();
    assert_eq!((cost.fa, cost.fc, cost.fd), (4.4, 2.0, 0.0));
    let sel = select_refined(&p).unwrap();
    assert_eq!(sel.replaced(), 1);
    assert_eq!(insts_at(&sel, &p, 2), vec![(0, Some(10))]);
}

#[test]
fn a_trial_that_loses_leaves_no_instance_and_no_tightened_constraint_behind() {
    // Node 2 (J) has (10, 4) and (11, 5); node 3 (F) has (11, 8); node 4 (I) has three
    // solutions: s0 (14, 6) reads J and F through a cell of C_IN 4, s1 (15, 7) is a cheap nand
    // of the sources, s2 (16, 9) an expensive one. Output 2 holds J at 11 ps, so J is (11, 5);
    // output 4 at 16 ps takes s2.
    // The refinement tries s0 first: it reuses J (asking it for 4.5 and 13 ps, which raises its
    // `L` constraint from 1) and creates F; it costs 32 * 6 / 194 against 20 * 2 / 194 and
    // loses. Undone, F is gone and J asks for 1 again. Then s1 (0.5 * 2 / 194) wins. J is then
    // refined: its candidate (10, 4) has a max load of 4, above 1 and below the 4.5 that the
    // lost trial would have left, and it wins by 4 * 2 against 4.4 * 2.
    let l = lib(vec![
        class(2, 0b0111, 10.0, 4.0, &[(10, 1.0)]),
        class(2, 0b0111, 11.0, 5.0, &[(20, 1.0)]),
        class(2, 0b0001, 3.0, 1.5, &[(60, 4.0)]),
        class(2, 0b0111, 11.0, 8.0, &[(61, 1.0)]),
        class(2, 0b0111, 15.0, 7.0, &[(70, 1.0)]),
        class(2, 0b0111, 16.0, 9.0, &[(80, 1.0)]),
    ]);
    let nodes = vec![
        pi(),
        pi(),
        node_with(None, vec![gate(0, &[0, 1]), gate(1, &[0, 1])]),
        node_with(None, vec![gate(3, &[0, 1])]),
        node_with(
            None,
            vec![gate(2, &[2, 3]), gate(4, &[0, 1]), gate(5, &[0, 1])],
        ),
    ];
    let f = Fix::new(l, nodes);
    let areas = |c: LibCellId| match c.raw() {
        10 => 4.0,
        20 => 4.4,
        60 => 30.0,
        61 => 2.0,
        70 => 0.5,
        80 => 20.0,
        _ => 1.0,
    };
    let outs = [out(2, 0, 1.0, Some(11.0)), out(4, 0, 1.0, Some(16.0))];
    let p = Problem {
        area: &areas,
        ..f.problem(&outs)
    };
    let sel0 = select(&p).unwrap();
    assert_eq!(insts_at(&sel0, &p, 2), vec![(0, Some(20))]);
    assert_eq!(insts_at(&sel0, &p, 4), vec![(0, Some(80))]);
    let sel = select_refined(&p).unwrap();
    assert_eq!(
        insts_at(&sel, &p, 3),
        vec![],
        "no instance of the lost trial"
    );
    assert_eq!(insts_at(&sel, &p, 4), vec![(0, Some(70))]);
    assert_eq!(insts_at(&sel, &p, 2), vec![(0, Some(10))]);
    assert_eq!(sel.replaced(), 2);
}

/// A chain of `n` nodes, each a nand of the node before and a source of its own: the region of
/// the last node has `n` leaves.
fn side_chain_work(n: u32) -> (u64, u32) {
    let l = lib(vec![
        class(2, 0b0111, 10.0, 4.0, &[(10, 1.0)]),
        class(2, 0b0111, 11.0, 5.0, &[(20, 1.0)]),
    ]);
    let src = || {
        node_with(
            Some(Drive {
                arrival_ps: 0.0,
                max_load_ff: 1e12,
            }),
            Vec::new(),
        )
    };
    let mut nodes = vec![src()];
    for _ in 0..n {
        nodes.push(src());
    }
    for k in 1..=n {
        let prev = if k == 1 { 0 } else { n + k - 1 };
        nodes.push(node_with(
            None,
            vec![gate(0, &[prev, k]), gate(1, &[prev, k])],
        ));
    }
    let f = Fix::new(l, nodes);
    let outs = [out(2 * n, 0, 1.0, Some(1e6))];
    let p = f.problem(&outs);
    let sel = select_refined(&p).unwrap();
    (sel.work(), sel.replaced())
}

#[test]
fn the_work_of_the_refinement_grows_linearly_with_a_side_input_per_gate() {
    let (w100, r100) = side_chain_work(100);
    let (w400, r400) = side_chain_work(400);
    assert!(r100 > 0 && r400 > 0, "trials that win: {r100} {r400}");
    assert!(w400 < 6 * w100, "work grew from {w100} to {w400}");
}
