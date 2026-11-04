//! `propagate_port_constants`: a constant that every instance ties to an input reaches the module.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId};
use sc_check::CheckOpts;
use sc_kernel::Job;
use sc_sat::Budget;
use sc_synth::codes::{SYN0120, SYN0121, SYN0122};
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
    assert_eq!(got.ports(), 1);
    assert_eq!(got.gates(), 2);
    // a & 0 = 0, and 0 ^ a = a.
    assert_eq!(driver(&ir, c, "o1"), Lit::FALSE);
    assert_eq!(driver(&ir, c, "o2"), a);
    assert_eq!(driver(&ir, c, "o3"), a);
    let notes = got.notes(&ir);
    assert_eq!(notes.len(), 2);
    assert_eq!(*notes[0].code(), SYN0120);
    assert_eq!(*notes[1].code(), SYN0121);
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[drv, top]).unwrap();
    // `drv` keeps `a & de`; the outputs of its instance are not constants either.
    assert_ne!(driver(&ir, drv, "o1"), Lit::FALSE);
    assert_eq!(driver(&ir, drv, "o2"), driver(&before, drv, "o2"));
    assert_eq!(got.modules, Vec::new());
    assert_eq!(driver(&ir, drv, "o3"), a);
    // Without the record, the same design is specialised.
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    propagate_port_constants(&mut ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
    assert_eq!((got.ports(), got.gates()), (1, 1));
    got.verify_premises(&ir, &[]).unwrap();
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
    let got = propagate_port_constants(&mut ir, &[]).unwrap();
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
    let mut got = propagate_port_constants(&mut ir, &[]).unwrap();
    got.verify_premises(&ir, &[]).unwrap();
    // A claim that the instance ties the bit to 0 does not hold.
    got.forced[0].value = false;
    let e = got.verify_premises(&ir, &[]).unwrap_err();
    assert_eq!(*e.code(), SYN0122);
    assert!(
        e.message.contains("input bit 2 is not tied to 0"),
        "{}",
        e.message
    );
    // A fact about another input bit than the node it names does not justify the node.
    let real = got.forced[0].node;
    got.forced[0].node = ir.nodes_of(ir.modules()[0])[0];
    let e = got.verify_premises(&ir, &[]).unwrap_err();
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
    let e = got.verify_premises(&ir, &[g]).unwrap_err();
    assert_eq!(*e.code(), SYN0122);
}

#[test]
fn a_module_that_nothing_instantiates_has_no_constants() {
    let mut ir = BitIr::new();
    child(&mut ir, "child");
    let before = ir.clone();
    assert_eq!(
        propagate_port_constants(&mut ir, &[]).unwrap().modules,
        Vec::new()
    );
    assert!(ir.content_eq(&before));
}
