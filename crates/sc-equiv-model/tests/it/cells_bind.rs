//! What an instance of a library cell becomes (`cells::Binder`): one module for each cell, open
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
//! pins, clock gates that leave no instance, and the wires of the instances that stay.

use sc_equiv_model::cells::{Binder, CellLib, CellModel, from_liberty};
use sc_equiv_model::codes::EQV0334;
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, Conn, Dir, Inst, InstTarget, Module, ModuleId, Op, Sig, SigId, Wire,
    WireMember, gold_inst_name,
};

const LIB: &str = r#"library (t) {
  cell (AND) { pin (A) { direction : input; } pin (B) { direction : input; }
    pin (Y) { direction : output; function : "A&B"; } }
  cell (ICG) { clock_gating_integrated_cell : latch_posedge;
    pin (CK) { direction : input; clock_gate_clock_pin : true; }
    pin (E) { direction : input; clock_gate_enable_pin : true; }
    pin (G) { direction : output; clock_gate_out_pin : true; } }
  cell (ICGT) { clock_gating_integrated_cell : latch_posedge_precontrol;
    pin (CK) { direction : input; clock_gate_clock_pin : true; }
    pin (E) { direction : input; clock_gate_enable_pin : true; }
    pin (TE) { direction : input; clock_gate_test_pin : true; }
    pin (G) { direction : output; clock_gate_out_pin : true; } }
  cell (MEM) { pin (D) { direction : input; } pin (Q) { direction : output; } }
  cell (PAD) { pin (I) { direction : input; }
    pin (P) { direction : inout; function : "I"; } }
}"#;

fn lib() -> CellLib {
    let (lib, _) = sc_liberty::read(LIB.as_bytes(), "t.lib").unwrap();
    from_liberty(&lib).unwrap()
}

/// A module with one signal for each connection of the cells `insts`.
fn module(insts: &[(&str, &[(&str, Dir)])]) -> Module {
    let mut sigs = Vec::new();
    let mut out = Vec::new();
    for (k, (cell, pins)) in insts.iter().enumerate() {
        let conns = { pins.iter() }
            .map(|(port, dir)| {
                sigs.push(Sig {
                    width: 1,
                    name: None,
                });
                Conn {
                    port: (*port).to_owned(),
                    dir: *dir,
                    sig: SigId(u32::try_from(sigs.len() - 1).unwrap()),
                }
            })
            .collect();
        out.push(Inst {
            name: gold_inst_name(&format!("u{k}")).unwrap(),
            target: InstTarget::Cell(CellTarget::new(cell)),
            conns,
        });
    }
    Module {
        name: "m".into(),
        ports: vec![],
        sigs,
        nodes: vec![],
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: out,
    }
}

const IN: Dir = Dir::In;
const OUT: Dir = Dir::Out;

#[test]
fn the_library_decides_what_a_cell_is() {
    let l = lib();
    assert!(matches!(l.model("ICG"), CellModel::Gate));
    assert!(matches!(l.model("AND"), CellModel::Function(m) if m.name == "AND"));
    for cell in ["MEM", "no_such_cell"] {
        assert!(matches!(l.model(cell), CellModel::BlackBox(None)), "{cell}");
    }
    let CellModel::BlackBox(Some(why)) = l.model("PAD") else {
        panic!("{:?}", l.model("PAD"))
    };
    assert_eq!(why.code.as_str(), "EQV0336");
    assert!(
        why.why.contains("`PAD`: the pin `P` has direction `inout`"),
        "{why:?}"
    );
}

#[test]
fn a_cell_is_one_module_and_its_open_pins_are_bound() {
    let l = lib();
    let mut b = Binder::new(&l, 7, EQV0334);
    for _ in 0..2 {
        let mut m = module(&[
            ("AND", &[("A", IN), ("Y", OUT)]),
            ("MEM", &[("D", IN)]),
            ("AND", &[("B", IN), ("A", IN)]),
        ]);
        b.bind(&mut m, &mut []).unwrap();
        for at in [0, 2] {
            assert_eq!(m.insts[at].target, InstTarget::Module(ModuleId(7)));
            assert_eq!(m.insts[at].conns.len(), 3);
        }
        assert!(matches!(&m.insts[1].target, InstTarget::Cell(c) if &*c.name == "MEM"));
        assert_eq!(
            m.insts[1].conns.len(),
            1,
            "an open pin of a black box stays open"
        );
        // The open input `B` of the first instance reads a net without a driver.
        let open = m.insts[0].conns.iter().find(|c| c.port == "B").unwrap();
        assert_eq!(open.dir, Dir::In);
        assert_eq!(m.nodes.len(), 1);
        assert_eq!((&m.nodes[0].op, m.nodes[0].out), (&Op::Undriven, open.sig));
    }
    let names: Vec<String> = b.modules().into_iter().map(|m| m.name).collect();
    assert_eq!(names, ["AND"]);
}

#[test]
fn a_gate_leaves_no_instance_and_the_wires_follow() {
    let l = lib();
    let mut m = module(&[("ICG", &[("CK", IN), ("E", IN)]), ("PAD", &[("I", IN)])]);
    let pin = |inst| WireMember::Pin {
        inst,
        pin: "P".into(),
        bit: 0,
    };
    let mut wires = vec![Wire {
        members: vec![pin(1)],
    }];
    let mut b = Binder::new(&l, 1, EQV0334);
    b.bind(&mut m, &mut wires).unwrap();
    assert_eq!(m.insts.len(), 1);
    assert_eq!(wires[0].members, [pin(0)]);
    let g = &m.clock_gates[0];
    assert_eq!((g.clk, g.en), (SigId(0), SigId(1)));
    // The open gated clock is a signal of its own.
    assert!(g.gclk.index() > 2 && g.gclk != g.te, "{g:?}");
}

#[test]
fn an_open_test_pin_floats_and_a_missing_one_is_0() {
    let l = lib();
    let pins: &[(&str, Dir)] = &[("CK", IN), ("E", IN)];
    for (cell, op) in [
        ("ICGT", Op::Undriven),
        ("ICG", Op::Const(Bits4::repeat(Bit4::Zero, 1))),
    ] {
        let mut m = module(&[(cell, pins)]);
        Binder::new(&l, 1, EQV0334).bind(&mut m, &mut []).unwrap();
        let te = m.clock_gates[0].te;
        let node = m.nodes.iter().find(|n| n.out == te).unwrap();
        assert_eq!(node.op, op, "{cell}");
    }
}

#[test]
fn an_instance_that_does_not_fit_its_cell_is_refused() {
    let l = lib();
    let refuse = |insts: &[(&str, &[(&str, Dir)])], wires: &mut [Wire]| {
        let e = Binder::new(&l, 1, EQV0334)
            .bind(&mut module(insts), wires)
            .unwrap_err();
        let e: Vec<_> = { e.iter() }
            .map(|d| format!("{}: {}", d.code().as_str(), d.message))
            .collect();
        e.join("; ")
    };
    let e = refuse(&[("AND", &[("Z", OUT)]), ("AND", &[("Y", IN)])], &mut []);
    assert!(
        e.contains("EQV0371: instance `u0` of the library cell `AND` in module `m`"),
        "{e}"
    );
    assert!(
        e.contains("no output pin `Z`") && e.contains("no input pin `Y`"),
        "{e}"
    );
    let e = refuse(&[("AND", &[("A", IN), ("A", IN)])], &mut []);
    assert!(e.contains("binds it twice"), "{e}");
    let e = refuse(&[("ICG", &[("CK", IN)])], &mut []);
    assert!(
        e.starts_with("EQV0334") && e.contains("does not bind its enable pin `E`"),
        "{e}"
    );
    for cell in ["AND", "ICG"] {
        let load = WireMember::Load {
            inst: 0,
            pin: "A".into(),
            bit: 0,
        };
        let mut w = [Wire {
            members: vec![load],
        }];
        let e = refuse(&[(cell, &[])], &mut w);
        assert!(e.starts_with("EQV0372: instance `u0`"), "{e}");
    }
}
