//! `propagate_port_constants`: a constant that every instance ties to an input reaches the module.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use craft_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId};
use craft_kernel::Job;
use craft_sat::Budget;
use sc_check::CheckOpts;
use sc_synth::codes::{SYN0120, SYN0121, SYN0122, SYN0124, SYN0125, SYN0126, SYN0127};
use sc_synth::{check_propagation, propagate_port_constants};

/// The driver of the output port bit `name` of `m`.
fn driver(ir: &BitIr, m: BModuleId, name: &str) -> Lit {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .find(|p| p.dir == BitPortDir::Out && ir.str(p.name) == name)
        .map(|p| Lit::from_raw(p.driver))
        .unwrap()
}

/// `child(a, de)`: `o1 = a & de`, `o2 = o1 ^ a`, `o3 = a`.
fn child(ir: &mut BitIr, name: &str) -> (BModuleId, Lit) {
    let m = ir.add_module(name);
    let a = ir.add_input(m, "a", 0).unwrap();
    let de = ir.add_input(m, "de", 0).unwrap();
    let o1 = ir.and(m, a, de, None).unwrap();
    let o2 = ir.xor(m, o1, a, None).unwrap();
    ir.add_output(m, "o1", 0, o1).unwrap();
    ir.add_output(m, "o2", 0, o2).unwrap();
    ir.add_output(m, "o3", 0, a).unwrap();
    (m, a)
}

/// `top(p)` with one instance of `callee` per entry of `ties`, `u<k>(p, ties[k])`.
fn parent(ir: &mut BitIr, callee: BModuleId, ties: &[Lit]) -> BModuleId {
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    for (k, &tie) in ties.iter().enumerate() {
        let (_, outs) = ir.inst(t, callee, &format!("u{k}"), &[p, tie]).unwrap();
        for (j, o) in outs.into_iter().enumerate() {
            ir.add_output(t, &format!("r{k}_{j}"), 0, o).unwrap();
        }
    }
    t
}

#[test]
fn a_tied_input_folds_the_gates_it_decides() {
    let mut ir = BitIr::new();
    let (c, a) = child(&mut ir, "child");
    parent(&mut ir, c, &[Lit::FALSE, Lit::FALSE]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.ports(), 1);
    assert_eq!(got.gates(), 2);
    // a & 0 = 0, and 0 ^ a = a.
    assert_eq!(driver(&ir, c, "o1"), Lit::FALSE);
    assert_eq!(driver(&ir, c, "o2"), a);
    assert_eq!(driver(&ir, c, "o3"), a);
    let notes = got.notes(&ir);
    // `o2` and `o3` are both `a` now: the two instances have one signal for them.
    assert_eq!(notes.len(), 3);
    assert_eq!(*notes[0].code(), SYN0120);
    assert_eq!(*notes[1].code(), SYN0121);
    assert_eq!(*notes[2].code(), SYN0125);
    assert_eq!(got.equal_outputs(), 2);
    assert_eq!(
        notes[0].message,
        "module child: 1 input bit is tied to the same constant at every instance, 2 gates folded"
    );
    // The constant output `o1` of the child reaches both instances in the parent.
    assert_eq!(
        notes[1].message,
        "module top: 2 instance outputs are constant because the callee drives them with a constant, 0 gates folded"
    );
}

#[test]
fn a_constant_output_reaches_the_gates_of_the_parent() {
    // leaf(a) has o = a & !a, which the pass folds to 0 once `a` is known to be 1 (the
    // AND of complements is no constant to the builder here); top computes y = p & u.o and
    // z = p ^ u.o, and root ties p to 1.
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let zero = ir.and(leaf, a, a.not(), None).unwrap();
    ir.add_output(leaf, "o", 0, zero).unwrap();
    let top = ir.add_module("top");
    let p = ir.add_input(top, "p", 0).unwrap();
    let (_, outs) = ir.inst(top, leaf, "u", &[p]).unwrap();
    let y = ir.and(top, p, outs[0], None).unwrap();
    let z = ir.xor(top, p, outs[0], None).unwrap();
    ir.add_output(top, "y", 0, y).unwrap();
    ir.add_output(top, "z", 0, z).unwrap();
    let root = ir.add_module("root");
    ir.inst(root, top, "t", &[Lit::TRUE]).unwrap();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    // p = 1 and a = 1 at the only instances: o = 1 & 0 = 0, y = 1 & 0 = 0, z = 1 ^ 0 = 1.
    assert_eq!(driver(&ir, top, "y"), Lit::FALSE);
    assert_eq!(driver(&ir, top, "z"), Lit::TRUE);
    let names: Vec<(&str, u32, u32, u32)> = got
        .modules
        .iter()
        .map(|m| (ir.module_name(m.module), m.ports, m.outputs, m.gates))
        .collect();
    // `y` and `z` are constant, so the two outputs of `t` in `root` are too.
    assert_eq!(
        names,
        [("leaf", 1, 0, 1), ("top", 1, 1, 2), ("root", 0, 2, 0)]
    );
}

#[test]
fn a_one_makes_the_and_a_copy() {
    let mut ir = BitIr::new();
    let (c, a) = child(&mut ir, "child");
    parent(&mut ir, c, &[Lit::TRUE]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!((got.ports(), got.gates()), (1, 2));
    // a & 1 = a, and a ^ a = 0.
    assert_eq!(driver(&ir, c, "o1"), a);
    assert_eq!(driver(&ir, c, "o2"), Lit::FALSE);
}

#[test]
fn instances_that_disagree_leave_the_module_alone() {
    let mut ir = BitIr::new();
    let (c, _) = child(&mut ir, "child");
    parent(&mut ir, c, &[Lit::FALSE, Lit::TRUE]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert!(got.modules.is_empty() && got.notes(&ir).is_empty());
    assert!(ir.content_eq(&before));
}

#[test]
fn one_instance_with_a_signal_leaves_the_module_alone() {
    let mut ir = BitIr::new();
    let (c, _) = child(&mut ir, "child");
    let t = parent(&mut ir, c, &[Lit::FALSE]);
    // A second parent drives the bit with its input.
    let u = ir.add_module("other");
    let q = ir.add_input(u, "q", 0).unwrap();
    ir.inst(u, c, "v", &[q, q]).unwrap();
    let top = ir.add_module("root");
    let r = ir.add_input(top, "r", 0).unwrap();
    ir.inst(top, t, "t", &[r]).unwrap();
    ir.inst(top, u, "u", &[r]).unwrap();
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.modules, Vec::new());
    assert!(ir.content_eq(&before));
}

#[test]
fn a_constant_goes_down_two_levels_and_through_gates() {
    // top ties mid.x and mid.x2 to 1; mid passes x & x2 to leaf.de.
    let mut ir = BitIr::new();
    let (leaf, a) = child(&mut ir, "leaf");
    let mid = ir.add_module("mid");
    let p = ir.add_input(mid, "p", 0).unwrap();
    let x = ir.add_input(mid, "x", 0).unwrap();
    let x2 = ir.add_input(mid, "x2", 0).unwrap();
    let de = ir.and(mid, x, x2, None).unwrap();
    let (_, outs) = ir.inst(mid, leaf, "l", &[p, de]).unwrap();
    ir.add_output(mid, "y", 0, outs[0]).unwrap();
    let top = ir.add_module("top");
    let q = ir.add_input(top, "q", 0).unwrap();
    ir.inst(top, mid, "m", &[q, Lit::TRUE, Lit::TRUE]).unwrap();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let names: Vec<(&str, u32, u32)> = got
        .modules
        .iter()
        .map(|m| (ir.module_name(m.module), m.ports, m.gates))
        .collect();
    assert_eq!(names, [("leaf", 1, 2), ("mid", 2, 1)]);
    // a & 1 = a, and a ^ a = 0.
    assert_eq!(driver(&ir, leaf, "o1"), a);
    assert_eq!(driver(&ir, leaf, "o2"), Lit::FALSE);
    // The instance in `mid` now reads the constant that its gate became.
    let l = ir.insts_of(mid)[0];
    assert_eq!(ir.inst_inputs(l), [p, Lit::TRUE]);
}

#[test]
fn a_top_that_is_also_instantiated_keeps_its_logic() {
    // The shape of `a_top_that_is_also_instantiated_exports_nothing` of the frontend: `drv`
    // is a top and `top` instantiates it with the enable tied off.
    let mut ir = BitIr::new();
    let (drv, a) = child(&mut ir, "drv");
    let top = parent(&mut ir, drv, &[Lit::FALSE]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[drv, top])).unwrap();
    // `drv` keeps `a & de`; the outputs of its instance are not constants either.
    assert_ne!(driver(&ir, drv, "o1"), Lit::FALSE);
    assert_eq!(driver(&ir, drv, "o2"), driver(&before, drv, "o2"));
    assert_eq!(got.modules, Vec::new());
    assert_eq!(driver(&ir, drv, "o3"), a);
    // Without the record, the same design is specialised.
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.ports(), 1);
    assert_eq!(driver(&ir, drv, "o1"), Lit::FALSE);
}

#[test]
fn a_constant_goes_up_and_then_down_into_a_sibling() {
    // top: u = A(p) drives a constant 0, b = B(u.o) with o = x & y.
    let mut ir = BitIr::new();
    let a_mod = ir.add_module("A");
    ir.add_input(a_mod, "p", 0).unwrap();
    ir.add_output(a_mod, "o", 0, Lit::FALSE).unwrap();
    let b_mod = ir.add_module("B");
    let x = ir.add_input(b_mod, "x", 0).unwrap();
    let y = ir.add_input(b_mod, "y", 0).unwrap();
    let g = ir.and(b_mod, x, y, None).unwrap();
    ir.add_output(b_mod, "o", 0, g).unwrap();
    let top = ir.add_module("top");
    let p = ir.add_input(top, "p", 0).unwrap();
    let (_, ua) = ir.inst(top, a_mod, "u", &[p]).unwrap();
    let (_, ub) = ir.inst(top, b_mod, "v", &[ua[0], p]).unwrap();
    ir.add_output(top, "r", 0, ub[0]).unwrap();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let names: Vec<(&str, u32, u32, u32)> = got
        .modules
        .iter()
        .map(|m| (ir.module_name(m.module), m.ports, m.outputs, m.gates))
        .collect();
    // A's output is constant: top's instance output, B's input `x`, B's gate, B's output, and
    // top's instance output of B, which drives `r`.
    assert_eq!(names, [("B", 1, 0, 1), ("top", 0, 2, 0)]);
    assert_eq!(driver(&ir, top, "r"), Lit::FALSE);
    assert_eq!(driver(&ir, b_mod, "o"), Lit::FALSE);
}

#[test]
fn complemented_ties_and_results() {
    // o1 = !(a & de) with de tied to 1 is !a; with de tied to 0 it is 1. The tie is given
    // complemented: !0.
    let mut ir = BitIr::new();
    let m = ir.add_module("c");
    let a = ir.add_input(m, "a", 0).unwrap();
    let de = ir.add_input(m, "de", 0).unwrap();
    let g = ir.and(m, a, de, None).unwrap();
    let h = ir.xor(m, g.not(), a, None).unwrap();
    ir.add_output(m, "o1", 0, g.not()).unwrap();
    ir.add_output(m, "o2", 0, h).unwrap();
    parent(&mut ir, m, &[Lit::FALSE.not()]);
    propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    // de = 1: o1 = !a; o2 = !a ^ a = 1.
    assert_eq!(driver(&ir, m, "o1"), a.not());
    assert_eq!(driver(&ir, m, "o2"), Lit::TRUE);
}

/// `g(a, b, de)`: `n1 = a & b`, `o = n1 & de`.
fn chain(ir: &mut BitIr) -> (BModuleId, NodeId) {
    let m = ir.add_module("g");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let de = ir.add_input(m, "de", 0).unwrap();
    let n1 = ir.and(m, a, b, None).unwrap();
    let o = ir.and(m, n1, de, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let t = ir.add_module("t");
    let p = ir.add_input(t, "p", 0).unwrap();
    let q = ir.add_input(t, "q", 0).unwrap();
    let (_, outs) = ir.inst(t, m, "u", &[p, q, Lit::TRUE]).unwrap();
    ir.add_output(t, "r", 0, outs[0]).unwrap();
    (m, n1.node())
}

fn opts() -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    }
}

#[test]
fn the_self_check_accepts_the_pass_and_its_facts() {
    let mut ir = BitIr::new();
    let (m, _) = chain(&mut ir);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!((got.ports(), got.gates()), (1, 1));
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    let reference = got.reference(&before).unwrap();
    // The reference only has the input replaced: the gate is not folded.
    assert_ne!(driver(&reference, m, "o"), driver(&ir, m, "o"));
    check_propagation(&reference, &ir, &got, &opts(), &Job::default()).unwrap();
}

#[test]
fn the_self_check_finds_a_wrong_fold() {
    // A fold that changes the function of the module, as a wrong rule would.
    let mut ir = BitIr::new();
    let (m, n1) = chain(&mut ir);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let reference = got.reference(&before).unwrap();
    ir.set_fanin(n1, 0, Lit::TRUE).unwrap();
    let errs = check_propagation(&reference, &ir, &got, &opts(), &Job::default()).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(*errs[0].code(), SYN0122);
    assert!(
        errs[0]
            .message
            .starts_with(&format!("module {}: 1 outputs differ", ir.module_name(m))),
        "{}",
        errs[0].message
    );
}

#[test]
fn the_premises_are_read_again_from_the_result() {
    let mut ir = BitIr::new();
    chain(&mut ir);
    let mut got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    // A claim that the instance ties the bit to 0 does not hold.
    got.forced[0].value = false;
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122);
    assert!(
        e.message.contains("input bit 2 is not tied to 0"),
        "{}",
        e.message
    );
    // A fact about another input bit than the node it names does not justify the node.
    let real = got.forced[0].node;
    got.forced[0].node = ir.nodes_of(ir.modules()[0])[0];
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122);
    assert!(
        e.message.contains("not the one its fact is about"),
        "{}",
        e.message
    );
    got.forced[0].node = real;
    // A module named as a top gets no constants.
    got.forced[0].value = true;
    let g = ir.modules()[0];
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[g]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122);
}

#[test]
fn a_module_that_nothing_instantiates_has_no_constants() {
    let mut ir = BitIr::new();
    child(&mut ir, "child");
    let before = ir.clone();
    assert_eq!(
        propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[]))
            .unwrap()
            .modules,
        Vec::new()
    );
    assert!(ir.content_eq(&before));
}

/// `and2(a, b)`: `o = a & b`, `x = a ^ b`.
fn and2(ir: &mut BitIr, name: &str) -> (BModuleId, Lit, Lit) {
    let m = ir.add_module(name);
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let o = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    (m, a, b)
}

/// `top(p)` with an instance of `callee` per entry, `u<k>(p, f(p))` where `f` is `p` or `!p`.
fn twins(ir: &mut BitIr, callee: BModuleId, second: &[bool]) -> BModuleId {
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    for (k, &inv) in second.iter().enumerate() {
        let q = if inv { p.not() } else { p };
        let (_, outs) = ir.inst(t, callee, &format!("u{k}"), &[p, q]).unwrap();
        for (j, o) in outs.into_iter().enumerate() {
            ir.add_output(t, &format!("r{k}_{j}"), 0, o).unwrap();
        }
    }
    t
}

#[test]
fn two_inputs_that_every_instance_ties_alike_are_one_signal() {
    let mut ir = BitIr::new();
    let (m, a, _) = and2(&mut ir, "g");
    twins(&mut ir, m, &[false, false]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!((got.equal_ports(), got.ports(), got.gates()), (1, 0, 2));
    // a & a = a, a ^ a = 0.
    assert_eq!(driver(&ir, m, "o"), a);
    assert_eq!(driver(&ir, m, "x"), Lit::FALSE);
    let notes = got.notes(&ir);
    // `x` is the constant 0 now, which the instances see as well.
    assert_eq!(notes.len(), 2);
    assert_eq!(*notes[0].code(), SYN0124);
    assert_eq!(*notes[1].code(), SYN0121);
    assert_eq!(
        notes[0].message,
        "module g: 1 input bit is equal to another input bit at every instance, 2 gates folded"
    );
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    let reference = got.reference(&before).unwrap();
    check_propagation(&reference, &ir, &got, &opts(), &Job::default()).unwrap();
}

#[test]
fn two_inputs_that_every_instance_ties_to_complements_are_complements() {
    let mut ir = BitIr::new();
    let (m, a, _) = and2(&mut ir, "g");
    twins(&mut ir, m, &[true, true]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_ports(), 1);
    // a & !a = 0, a ^ !a = 1.
    assert_eq!(driver(&ir, m, "o"), Lit::FALSE);
    assert_eq!(driver(&ir, m, "x"), Lit::TRUE);
    assert_eq!(got.equated[0].to, a.not());
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    check_propagation(
        &got.reference(&before).unwrap(),
        &ir,
        &got,
        &opts(),
        &Job::default(),
    )
    .unwrap();
}

#[test]
fn instances_that_disagree_on_an_equality_leave_the_module_alone() {
    let mut ir = BitIr::new();
    let (m, _, _) = and2(&mut ir, "g");
    // One instance ties the bits alike, the other to complements.
    twins(&mut ir, m, &[false, true]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_ports(), 0);
    assert!(ir.content_eq(&before));
}

#[test]
fn an_equality_goes_down_two_levels() {
    // top ties mid.x and mid.y to r; mid passes x and y on to leaf.a and leaf.b.
    let mut ir = BitIr::new();
    let (leaf, a, _) = and2(&mut ir, "leaf");
    let mid = ir.add_module("mid");
    let x = ir.add_input(mid, "x", 0).unwrap();
    let y = ir.add_input(mid, "y", 0).unwrap();
    let (_, outs) = ir.inst(mid, leaf, "l", &[x, y]).unwrap();
    ir.add_output(mid, "z", 0, outs[0]).unwrap();
    let top = ir.add_module("top");
    let r = ir.add_input(top, "r", 0).unwrap();
    ir.inst(top, mid, "m", &[r, r]).unwrap();
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_ports(), 2);
    assert_eq!(driver(&ir, leaf, "o"), a);
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    check_propagation(
        &got.reference(&before).unwrap(),
        &ir,
        &got,
        &opts(),
        &Job::default(),
    )
    .unwrap();
}

#[test]
fn a_top_gets_no_equal_inputs() {
    let mut ir = BitIr::new();
    let (m, _, _) = and2(&mut ir, "g");
    twins(&mut ir, m, &[false]);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[m])).unwrap();
    assert_eq!(got.equal_ports(), 0);
    assert!(ir.content_eq(&before));
}

/// `h(a, b)`: `o1 = a & b`, `o2 = o1` (or `!o1`), a parent that computes `r = u.o1 ^ u.o2`.
fn same_outputs(ir: &mut BitIr, inverted: bool) -> (BModuleId, BModuleId) {
    let h = ir.add_module("h");
    let a = ir.add_input(h, "a", 0).unwrap();
    let b = ir.add_input(h, "b", 0).unwrap();
    let o = ir.and(h, a, b, None).unwrap();
    ir.add_output(h, "o1", 0, o).unwrap();
    ir.add_output(h, "o2", 0, if inverted { o.not() } else { o })
        .unwrap();
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    let q = ir.add_input(t, "q", 0).unwrap();
    let (_, outs) = ir.inst(t, h, "u", &[p, q]).unwrap();
    let r = ir.xor(t, outs[0], outs[1], None).unwrap();
    ir.add_output(t, "r", 0, r).unwrap();
    (h, t)
}

#[test]
fn two_outputs_with_one_driver_are_one_signal_in_the_parent() {
    let mut ir = BitIr::new();
    let (_, t) = same_outputs(&mut ir, false);
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!((got.equal_outputs(), got.outputs()), (1, 0));
    assert_eq!(driver(&ir, t, "r"), Lit::FALSE);
    let notes = got.notes(&ir);
    assert_eq!(*notes[0].code(), SYN0125);
    assert_eq!(
        notes[0].message,
        "module top: 1 instance output is equal to another output of the same instance because the callee drives them alike, 1 gates folded"
    );
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    check_propagation(
        &got.reference(&before).unwrap(),
        &ir,
        &got,
        &opts(),
        &Job::default(),
    )
    .unwrap();
}

#[test]
fn two_outputs_that_are_complements_fold_the_parent() {
    let mut ir = BitIr::new();
    let (_, t) = same_outputs(&mut ir, true);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_outputs(), 1);
    assert_eq!(driver(&ir, t, "r"), Lit::TRUE);
}

#[test]
fn a_fact_the_result_does_not_show_refuses_the_class() {
    // Equal inputs: break the connection of one instance after the pass.
    let mut ir = BitIr::new();
    let (m, _, _) = and2(&mut ir, "g");
    let t = twins(&mut ir, m, &[false, false]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    let u1 = ir.insts_of(t)[1];
    let p = ir.inst_inputs(u1)[0];
    ir.set_inst_input(u1, 1, p.not()).unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0126, "{e:?}");
    assert!(
        e.message
            .contains("not the same literal at the instance u1"),
        "{}",
        e.message
    );
    // A module named as a top gets no equal inputs.
    ir.set_inst_input(u1, 1, p).unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[m]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0126);
    // Equal outputs: the callee drives the two outputs with different literals.
    let mut ir = BitIr::new();
    let (h, _) = same_outputs(&mut ir, false);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    let port = ir
        .ports_of(h)
        .into_iter()
        .find(|&p| ir.str(ir.port_info(p).name) == "o2")
        .unwrap();
    ir.set_port_driver(h, port, Lit::TRUE).unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0127, "{e:?}");
    assert!(
        e.message
            .contains("does not drive them with the same literal"),
        "{}",
        e.message
    );
}

#[test]
fn a_fact_that_crosses_a_block_is_refused() {
    // A constant input of a block.
    let mut ir = BitIr::new();
    let (m, _) = chain(&mut ir);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::new(&[], &[m]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122, "{e:?}");
    assert!(e.message.contains("input"), "{}", e.message);
    // A constant output of a block.
    let mut ir = BitIr::new();
    let a = ir.add_module("a");
    ir.add_output(a, "o", 0, Lit::FALSE).unwrap();
    let t = ir.add_module("top");
    let (_, outs) = ir.inst(t, a, "u", &[]).unwrap();
    ir.add_output(t, "r", 0, outs[0]).unwrap();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[t]))
        .unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::new(&[t], &[a]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122, "{e:?}");
    assert!(e.message.contains("is a block"), "{}", e.message);
    // Two equal inputs of a block (no output turns constant, so the equality is the first
    // fact the check reaches).
    let mut ir = BitIr::new();
    let m = ir.add_module("g");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let o = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    twins(&mut ir, m, &[false, false]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_ports(), 1);
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::new(&[], &[m]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0126, "{e:?}");
    // Two equal outputs of a block.
    let mut ir = BitIr::new();
    let (h, _) = same_outputs(&mut ir, false);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_outputs(), 1);
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::new(&[], &[h]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0127, "{e:?}");
    assert!(e.message.contains("is a block"), "{}", e.message);
}

#[test]
fn one_net_on_both_inputs_of_a_single_instance_is_one_signal() {
    // One instance reads one net on both inputs: the equality holds
    // and the pass terminates.
    let mut ir = BitIr::new();
    let (m, _, _) = and2(&mut ir, "g");
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    let (_, outs) = ir.inst(t, m, "u", &[p, p]).unwrap();
    ir.add_output(t, "r", 0, outs[0]).unwrap();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.equal_ports(), 1);
}

#[test]
fn an_output_equality_whose_driver_later_folds_to_a_constant_is_still_a_fact() {
    // h(a, b): g = a ^ b, o1 = g, o2 = !g. The parent ties both inputs to p, so b = a,
    // g = 0, o1 = 0 and o2 = 1 in the callee while the equality of o1 and o2 was found
    // first: the chain of the facts ends in constants and the check accepts it.
    let mut ir = BitIr::new();
    let h = ir.add_module("h");
    let a = ir.add_input(h, "a", 0).unwrap();
    let b = ir.add_input(h, "b", 0).unwrap();
    let g = ir.xor(h, a, b, None).unwrap();
    ir.add_output(h, "o1", 0, g).unwrap();
    ir.add_output(h, "o2", 0, g.not()).unwrap();
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    let (_, outs) = ir.inst(t, h, "u", &[p, p]).unwrap();
    let r = ir.xor(t, outs[0], outs[1], None).unwrap();
    ir.add_output(t, "r", 0, r).unwrap();
    let before = ir.clone();
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    check_propagation(
        &got.reference(&before).unwrap(),
        &ir,
        &got,
        &opts(),
        &Job::default(),
    )
    .unwrap();
    // 0 ^ 1 = 1.
    assert_eq!(driver(&ir, t, "r"), Lit::TRUE);
}

#[test]
fn an_equality_that_points_forward_is_refused() {
    let mut ir = BitIr::new();
    let (m, _, _) = and2(&mut ir, "g");
    twins(&mut ir, m, &[false, false]);
    let mut got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    if let sc_synth::EqPremise::Inputs { index, with } = &mut got.equated[0].premise {
        std::mem::swap(index, with);
    }
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0126, "{e:?}");
}

#[test]
fn a_constant_that_holds_at_some_occurrences_is_counted_as_lost() {
    let mut ir = BitIr::new();
    let (c, _) = child(&mut ir, "child");
    // de is 0 at two of three instances: no fact applies, one is lost.
    parent(&mut ir, c, &[Lit::FALSE, Lit::FALSE, Lit::TRUE]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.ports(), 0);
    let l = &got.lost;
    assert_eq!(l.len(), 1);
    assert_eq!((l[0].module, l[0].occurrences), (c, 3));
    assert_eq!((l[0].constants, l[0].equal, l[0].opposite), (1, 0, 0));
}

#[test]
fn a_fact_that_holds_at_every_occurrence_is_not_lost() {
    let mut ir = BitIr::new();
    let (c, _) = child(&mut ir, "child");
    parent(&mut ir, c, &[Lit::FALSE, Lit::FALSE]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    assert_eq!(got.ports(), 1);
    assert_eq!(got.lost, []);
}

#[test]
fn equal_and_opposite_inputs_at_some_occurrences_are_counted_as_lost() {
    let mut ir = BitIr::new();
    let (c, _) = child(&mut ir, "child");
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    let q = ir.add_input(t, "q", 0).unwrap();
    // u0: a == de, u1: a == !de, u2: a != de (independent), u3: a == de.
    for (k, pins) in [[p, p], [p, p.not()], [p, q], [p, p]]
        .into_iter()
        .enumerate()
    {
        ir.inst(t, c, &format!("u{k}"), &pins).unwrap();
    }
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let l = &got.lost[0];
    assert_eq!((l.occurrences, l.constants), (4, 0));
    assert_eq!((l.equal, l.opposite), (1, 1));
}
