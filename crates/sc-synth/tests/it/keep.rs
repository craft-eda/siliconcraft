//! Keep boundaries: no constant, equality or unread fact crosses a kept module, in either
//! direction, and the checks read the same rule. Each test also runs the unkept case.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use craft_bit::{BModuleId, BitIr, BitPortDir, DffSpec, Lit};
use craft_db::DpRegionTable;
use craft_kernel::Env;
use craft_pass::{Check, run_pass};
use sc_synth::codes::{SYN0122, SYN0126, SYN0603, SYN0607};
use sc_synth::{
    BitRefinement, BitSubject, Dce, PinKeep, propagate_port_constants,
    propagate_port_constants_keeping,
};

fn driver(ir: &BitIr, m: BModuleId, name: &str) -> Lit {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .find(|p| p.dir == BitPortDir::Out && ir.str(p.name) == name)
        .map(|p| Lit::from_raw(p.driver))
        .unwrap()
}

/// `child(a, de)`: `o1 = a & de`, `o2 = a`.
fn child(ir: &mut BitIr) -> BModuleId {
    let m = ir.add_module("child");
    let a = ir.add_input(m, "a", 0).unwrap();
    let de = ir.add_input(m, "de", 0).unwrap();
    let o1 = ir.and(m, a, de, None).unwrap();
    ir.add_output(m, "o1", 0, o1).unwrap();
    ir.add_output(m, "o2", 0, a).unwrap();
    m
}

/// `top(p)` with two instances of `callee`; every pin gets `ties[pin]`, or `p` for `None`.
fn parent(ir: &mut BitIr, callee: BModuleId, ties: &[Option<Lit>]) -> BModuleId {
    let t = ir.add_module("top");
    let p = ir.add_input(t, "p", 0).unwrap();
    let pins: Vec<Lit> = ties.iter().map(|x| x.unwrap_or(p)).collect();
    for k in 0..2 {
        let (_, outs) = ir.inst(t, callee, &format!("u{k}"), &pins).unwrap();
        for (j, o) in outs.into_iter().enumerate() {
            ir.add_output(t, &format!("r{k}_{j}"), 0, o).unwrap();
        }
    }
    t
}

/// The port bits of `m` that a constraint names, when `on`: (module, output, position).
fn kept_if(on: bool, m: BModuleId) -> Vec<BModuleId> {
    if on { vec![m] } else { Vec::new() }
}

/// The port bits named when `on`.
fn pins_if(on: bool, bits: &[(BModuleId, bool, usize)]) -> PinKeep {
    if on {
        bits.iter().copied().collect()
    } else {
        PinKeep::new()
    }
}

#[test]
fn a_constant_crosses_a_boundary_unless_a_pin_names_the_bits() {
    for named in [false, true] {
        let mut ir = BitIr::new();
        let c = child(&mut ir);
        parent(&mut ir, c, &[Some(Lit::FALSE), Some(Lit::FALSE)]);
        let pins = pins_if(named, &[(c, false, 0), (c, false, 1)]);
        let got = propagate_port_constants_keeping(&mut ir, sc_synth::Fixed::tops(&[]), &[], &pins)
            .unwrap();
        // `a` and `de` are 0 at both instances: `a & de` folds to 0 inside the module.
        assert_eq!(got.ports(), if named { 0 } else { 2 }, "named {named}");
        assert_eq!(driver(&ir, c, "o1") == Lit::FALSE, !named, "named {named}");
    }
}

/// `leaf` drives its output with the constant 1; `top` computes `y = p & u.o`.
fn constant_output(ir: &mut BitIr) -> BModuleId {
    let leaf = ir.add_module("leaf");
    ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "o", 0, Lit::TRUE).unwrap();
    let top = ir.add_module("top");
    let p = ir.add_input(top, "p", 0).unwrap();
    let (_, outs) = ir.inst(top, leaf, "u", &[p]).unwrap();
    let y = ir.and(top, p, outs[0], None).unwrap();
    ir.add_output(top, "y", 0, y).unwrap();
    leaf
}

#[test]
fn a_constant_output_crosses_a_boundary_unless_a_pin_names_the_bit() {
    for named in [false, true] {
        let mut ir = BitIr::new();
        let leaf = constant_output(&mut ir);
        let pins = pins_if(named, &[(leaf, true, 0)]);
        let got = propagate_port_constants_keeping(&mut ir, sc_synth::Fixed::tops(&[]), &[], &pins)
            .unwrap();
        assert_eq!(got.outputs(), u32::from(!named), "named {named}");
        assert_eq!(got.gates(), u32::from(!named), "named {named}");
    }
}

#[test]
fn equal_inputs_cross_a_boundary_unless_a_pin_names_a_bit() {
    for named in [false, true] {
        let mut ir = BitIr::new();
        let c = child(&mut ir);
        parent(&mut ir, c, &[None, None]);
        let pins = pins_if(named, &[(c, false, 1)]);
        let got = propagate_port_constants_keeping(&mut ir, sc_synth::Fixed::tops(&[]), &[], &pins)
            .unwrap();
        assert_eq!(got.equal_ports(), u32::from(!named), "named {named}");
    }
}

/// `eq(a)` drives `x` and `y` with `a`.
fn equal_outputs(ir: &mut BitIr) -> BModuleId {
    let m = ir.add_module("eq");
    let a = ir.add_input(m, "a", 0).unwrap();
    ir.add_output(m, "x", 0, a).unwrap();
    ir.add_output(m, "y", 0, a).unwrap();
    m
}

#[test]
fn equal_outputs_cross_a_boundary_unless_a_pin_names_a_bit() {
    for named in [false, true] {
        let mut ir = BitIr::new();
        let e = equal_outputs(&mut ir);
        parent(&mut ir, e, &[None]);
        let pins = pins_if(named, &[(e, true, 1)]);
        let got = propagate_port_constants_keeping(&mut ir, sc_synth::Fixed::tops(&[]), &[], &pins)
            .unwrap();
        assert_eq!(
            got.equal_outputs(),
            if named { 0 } else { 2 },
            "named {named}"
        );
    }
}

#[test]
fn the_check_refuses_a_fact_on_a_top() {
    // Facts made for a module that is a top are shown wrong by a check that knows it.
    let mut ir = BitIr::new();
    let c = child(&mut ir);
    parent(&mut ir, c, &[Some(Lit::FALSE), Some(Lit::FALSE)]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    got.verify_premises(&ir, sc_synth::Fixed::tops(&[]))
        .unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[c]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0122, "{e:?}");

    let mut ir = BitIr::new();
    let c = child(&mut ir);
    parent(&mut ir, c, &[None, None]);
    let got = propagate_port_constants(&mut ir, sc_synth::Fixed::tops(&[])).unwrap();
    let e = got
        .verify_premises(&ir, sc_synth::Fixed::tops(&[c]))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0126, "{e:?}");
}

// ---- unread ------------------------------------------------------------------------------------

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    env.seed = 1;
    env
}

fn spec(clk: Lit, d: Lit) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

struct Tree {
    ir: BitIr,
    leaf: BModuleId,
    /// The leaf register behind the output that nothing reads, and the parent register that
    /// drives the input that the leaf does not read.
    dead_out: Lit,
    dead_in: Lit,
    live: Lit,
}

/// `leaf(clk, a, c)`: `o1 = x`, `o2 = y` with `x <= a`, `y <= a`, `c` unused. `top(clk, a)`:
/// `t <= a` drives `u.c`, and the top output reads `u.o1` only.
fn tree() -> Tree {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_input(leaf, "c", 0).unwrap();
    let (_, x) = ir.dff(leaf, spec(clk, a), "x", None).unwrap();
    let (_, y) = ir.dff(leaf, spec(clk, a), "y", None).unwrap();
    ir.add_output(leaf, "o1", 0, x).unwrap();
    ir.add_output(leaf, "o2", 0, y).unwrap();
    let top = ir.add_module("top");
    let tclk = ir.add_input(top, "clk", 0).unwrap();
    let ta = ir.add_input(top, "a", 0).unwrap();
    let (_, t) = ir.dff(top, spec(tclk, ta), "t", None).unwrap();
    let (_, outs) = ir.inst(top, leaf, "u", &[tclk, ta, t]).unwrap();
    ir.add_output(top, "o", 0, outs[0]).unwrap();
    Tree {
        ir,
        leaf,
        dead_out: y,
        dead_in: t,
        live: x,
    }
}

fn subject(ir: BitIr, kept: Vec<BModuleId>) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept,
    }
}

#[test]
fn an_unread_fact_crosses_an_unkept_boundary_and_not_a_kept_one() {
    for kept in [false, true] {
        let t = tree();
        let mut s = subject(t.ir, kept_if(kept, t.leaf));
        let mut pass = Dce::default();
        run_pass(&mut env(), &mut pass, &mut s, &BitRefinement).unwrap();
        let alive = |l: Lit| s.ir.is_alive(l.node());
        assert!(alive(t.live), "kept {kept}");
        // Unkept: the output `o2` is read by nobody and the input `c` by nobody inside.
        assert_eq!(alive(t.dead_out), kept, "output, kept {kept}");
        assert_eq!(alive(t.dead_in), kept, "input, kept {kept}");
        assert_eq!(pass.registers(), if kept { 0 } else { 2 }, "kept {kept}");
    }
}

#[test]
fn the_unread_check_reads_the_rule_of_the_boundary() {
    // The result of an unkept removal is not a result of the pass for a kept module.
    let t = tree();
    let before = subject(t.ir.clone(), Vec::new());
    let mut after = before.clone();
    run_pass(&mut env(), &mut Dce::default(), &mut after, &BitRefinement).unwrap();
    assert!(!after.ir.is_alive(t.dead_out.node()));
    let mut kept_before = before.clone();
    kept_before.kept = vec![t.leaf];
    let e = BitRefinement
        .check(&kept_before, &after, &(), &env(), 0)
        .unwrap_err();
    assert!([SYN0603, SYN0607].contains(e.code()), "{e:?}");
}
