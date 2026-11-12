//! A selection of the gain mapper with duplicated gates, sized and merged by `map/gain_time.rs`,
//! written by the netlist writer and proved against the Bit IR (`SYN0538` is the writer's check
//! of the copies; `check_netlist_with` proves the netlist).
//!
//! Fixture: `x = a & b` read by three outputs `x & c`, `x & d`, `x & e`, each with a load of
//! 3.9 and required at 10 (the class delay of two cells). The class has two members (`and2_1`
//! with `C_IN` 1, `C_L` 4; `and2_2` with `C_IN` 3, `C_L` 12). The selection gives the readers
//! the large member (the largest max load) and one `x`. The sizing takes the readers down to
//! the small member (their partial slack is 0, the delay at 3.9 is 4.9 under the class delay 5),
//! and then `x` drives three pins of 1.5 = 4.5 against a max load of 4 on a critical path.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "tests; the numbers are chosen so that the arithmetic is exact"
)]

use sc_bit::BitIr;
use sc_core::id::LibCellId;
use sc_synth::SeqMap;
use sc_synth::map::gain::{
    Drive, GainMatch, GainNode, Leaf, Output, Problem, forward, select_refined,
};
use sc_synth::map::gain_time::{Net, per_pin};
use sc_synth::matchlib::gain::{GainCell, GainClass, GainLib, Spread};
use sc_synth::write;

use super::common::netlist_sim;
use super::map::{libs, new_db};

fn member(cell: LibCellId, c_in: f64) -> GainCell {
    GainCell {
        cell,
        e: 1.0,
        p: 1.0,
        c_in_ff: c_in,
    }
}

#[test]
fn a_selection_with_copies_is_written_and_proved() {
    let and2_1 = libs().cell("sky130_fd_sc_hd__and2_1").unwrap();
    let and2_2 = libs().cell("sky130_fd_sc_hd__and2_2").unwrap();
    let class = GainClass {
        inputs: 2,
        bits: 0b1000,
        footprint: None,
        e: 1.0,
        p: 1.0,
        gain: 4.0,
        delay_ps: 5.0,
        members: vec![member(and2_1, 1.0), member(and2_2, 3.0)],
        c_in_ff: vec![1.0, 3.0],
        c_l_ff: vec![4.0, 12.0],
        spread: Spread {
            e_min: 1.0,
            e_max: 1.0,
            p_min: 1.0,
            p_max: 1.0,
        },
    };
    let l = GainLib {
        global_gain: 4.0,
        target_slew_ps: 10.0,
        e_inv: 1.0,
        classes: vec![class],
        notes: Vec::new(),
    };
    let area = |cell| if cell == and2_1 { 4.0 } else { 8.0 };

    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins: Vec<_> = (0..5).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let x = ir.and(m, ins[0], ins[1], None).unwrap();
    let outs: Vec<_> = (2..5)
        .map(|i| ir.and(m, x, ins[i], None).unwrap())
        .collect();
    for (i, o) in outs.iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(i).unwrap(), *o)
            .unwrap();
    }
    let mut node_lit: Vec<_> = ins.clone();
    node_lit.push(x);
    node_lit.extend(outs.iter().copied());

    // `a` and `b` can drive 3 fF only: `x` is the small member. `c`, `d` and `e` drive 100.
    let pi = |max_load_ff: f64| GainNode {
        inputs: [
            Some(Drive {
                arrival_ps: 0.0,
                max_load_ff,
            }),
            None,
        ],
        matches: Vec::new(),
    };
    let gate = |a: u32, b: u32| GainNode {
        inputs: [None, None],
        matches: vec![GainMatch {
            class: 0,
            phase: 0,
            leaves: vec![Leaf { node: a, phase: 0 }, Leaf { node: b, phase: 0 }],
        }],
    };
    let mut nodes: Vec<GainNode> = (0..5)
        .map(|i| pi(if i < 2 { 3.0 } else { 100.0 }))
        .collect();
    nodes.push(gate(0, 1));
    for i in 2..5 {
        nodes.push(gate(5, i));
    }
    let fronts = forward(&l, &nodes, 0.5).unwrap();
    let outputs: Vec<Output> = (6..9)
        .map(|n| Output {
            node: n,
            phase: 0,
            load_ff: 3.9,
            required_ps: Some(10.0),
        })
        .collect();
    let p = Problem {
        lib: &l,
        nodes: &nodes,
        fronts: &fronts,
        c2pin_ff: 0.5,
        outputs: &outputs,
        area: &area,
    };
    let sel = select_refined(&p).unwrap();
    let wire = per_pin(0.5);
    let mut net = Net::from_selection(&p, &sel, &wire).unwrap();
    // The loads of the selection and of the timer agree.
    for i in sel.instances(&p) {
        let g = net.gates_of((i.at.node, i.at.phase))[usize::from(i.at.copy)];
        assert!((net.load_of(g) - i.load_ff).abs() < 1e-12, "{i:?}");
    }
    assert_eq!(net.gates_of((5, 0)).len(), 1);
    let r = net.finish().unwrap();
    assert_eq!((r.copies, r.merged), (1, 0));
    assert_eq!(net.gates_of((5, 0)).len(), 2);
    let cover = net.cover(&node_lit, Vec::new());
    assert_eq!(cover.gates.len(), 5);
    let copies: Vec<u16> = cover
        .gates
        .iter()
        .filter(|g| g.root == x)
        .map(|g| g.copy)
        .collect();
    assert_eq!(copies, vec![0, 1]);
    assert_eq!(
        cover.area,
        5.0 * 4.0,
        "every cell is the small member: {:?}",
        cover.gates
    );
    assert!(cover.gates.iter().any(|g| !g.input_copies.is_empty()));

    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&ir, &[(m, cover)], &SeqMap::default(), libs(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    netlist_sim::check(&ir, &SeqMap::default(), libs(), &snap.design)
        .unwrap_or_else(|e| panic!("written netlist: {e}"));
    assert!(stats.lit_nets.module(m).unwrap().has_copies());
    let opts = sc_check::CheckOpts {
        sim_words: 4,
        budget: sc_sat::Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    };
    sc_synth::check_netlist_with(
        &ir,
        &snap.design,
        Some(&stats.lit_nets),
        &opts,
        &sc_kernel::Job::default(),
        &|_, _| {},
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
}
