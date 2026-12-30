//! Tests of the Liberty cells: pin directions, library clock gates and their pairing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::err_expect,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    reason = "test code: a failed unwrap is the failure"
)]
use crate::rules;

use rules::seq::{B, model};
use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{CellLib, TestPin, from_liberty};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Bits4, CellTarget, ClockGate, Conn, Dir, Edge, Inst, InstTarget, Model, Op, SigId,
};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;

const GOOD: &str = r#"
library (t) {
  cell (ICG) {
    clock_gating_integrated_cell : "latch_posedge_precontrol";
    pin (CLK) { direction : input; clock_gate_clock_pin : true; }
    pin (EN) { direction : input; clock_gate_enable_pin : true; }
    pin (TE) { direction : input; clock_gate_test_pin : true; }
    pin (GCLK) { direction : output; clock_gate_out_pin : true; }
  }
  cell (ICG_NT) {
    clock_gating_integrated_cell : "latch_posedge";
    pin (CLK) { direction : input; clock_gate_clock_pin : true; }
    pin (GATE) { direction : input; clock_gate_enable_pin : true; }
    pin (GCLK) { direction : output; clock_gate_out_pin : true; }
  }
  cell (ICG_NEG) {
    clock_gating_integrated_cell : "latch_negedge";
    pin (CLK) { direction : input; }
    pin (GATE) { direction : input; }
    pin (GCLK) { direction : output; }
  }
  cell (BUF) {
    pin (I) { direction : input; }
    pin (Z) { direction : output; }
    pin (IO) { direction : inout; }
  }
}
"#;

const BAD_CELLS: &str = r#"
library (t) {
  cell (ICG_BAD) {
    clock_gating_integrated_cell : "latch_posedge";
    pin (CLK) { direction : input; clock_gate_clock_pin : true; }
    pin (GCLK) { direction : output; clock_gate_out_pin : true; }
  }
  cell (ICG_NOOUT) {
    clock_gating_integrated_cell : "latch_posedge";
    pin (CLK) { direction : input; clock_gate_clock_pin : true; }
    pin (GATE) { direction : input; clock_gate_enable_pin : true; }
    pin (GCLK) { direction : output; }
  }
}
"#;

fn lib_of(text: &str) -> Result<CellLib, Vec<Diagnostic>> {
    let (lib, _) = sc_liberty::read(text.as_bytes(), "t.lib").unwrap();
    from_liberty(&lib)
}

fn lib() -> CellLib {
    lib_of(GOOD).unwrap()
}

#[test]
fn pin_directions_from_liberty() {
    let lib = lib();
    let buf = lib.get("BUF").unwrap();
    // The inout pin has no direction in the model and is not listed.
    assert_eq!(
        buf.pins,
        vec![("I".to_owned(), Dir::In), ("Z".to_owned(), Dir::Out)]
    );
    assert!(buf.clock_gate.is_none());
    assert!(lib.get("NOPE").is_none());
    let icg = lib.get("ICG").unwrap();
    assert_eq!(icg.pins.len(), 4);
    assert_eq!(icg.pins[3], ("GCLK".to_owned(), Dir::Out));
    // A latch based falling edge gate is not the modelled form: a plain cell.
    assert!(lib.get("ICG_NEG").unwrap().clock_gate.is_none());
}

#[test]
fn gate_pins_come_from_the_attributes() {
    let lib = lib();
    let g = lib.get("ICG").unwrap().clock_gate.clone().unwrap();
    assert_eq!(
        (
            g.clock.as_str(),
            g.enable.as_str(),
            g.test.as_deref(),
            g.out.as_str()
        ),
        ("CLK", "EN", Some("TE"), "GCLK")
    );
    let g = lib.get("ICG_NT").unwrap().clock_gate.clone().unwrap();
    assert_eq!(g.enable, "GATE");
    assert_eq!(g.test, None);
}

#[test]
fn dlclkp_is_clock_gate_without_test_pin() {
    let dir = std::env::var_os("SC_SKY130_HD").expect("SC_SKY130_HD is set by nix develop");
    let path = std::path::PathBuf::from(dir).join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let bytes = std::fs::read(&path).unwrap();
    let (lib, _) = sc_liberty::read(&bytes, "sky130.lib").unwrap();
    let lib = from_liberty(&lib).unwrap();
    let cell = lib.get("sky130_fd_sc_hd__dlclkp_1").unwrap();
    let g = cell.clock_gate.clone().expect("dlclkp_1 is a clock gate");
    assert_eq!(g.clock, "CLK");
    assert_eq!(g.enable, "GATE");
    assert_eq!(g.out, "GCLK");
    assert_eq!(g.test, None);
    assert!(cell.pins.contains(&("GATE".to_owned(), Dir::In)));
    assert!(cell.pins.contains(&("GCLK".to_owned(), Dir::Out)));
    // A plain cell of the same library has no gate.
    assert!(
        lib.get("sky130_fd_sc_hd__inv_1")
            .unwrap()
            .clock_gate
            .is_none()
    );
}

#[test]
fn gate_without_pin_attributes_is_eqv0334() {
    let d = lib_of(BAD_CELLS).unwrap_err();
    assert_eq!(d.len(), 2, "{d:?}");
    assert!(d.iter().all(|d| d.code().as_str() == "EQV0334"));
    assert!(
        d[0].message.contains("`ICG_BAD`")
            && d[0]
                .message
                .contains("no enable input pin marked `clock_gate_enable_pin`"),
        "{d:?}"
    );
    assert!(
        d[1].message.contains("`ICG_NOOUT`") && d[1].message.contains("`clock_gate_out_pin`"),
        "{d:?}"
    );
    // Two enable pins are ambiguous.
    let two = GOOD.replace(
        "pin (TE) { direction : input; clock_gate_test_pin : true; }",
        "pin (TE) { direction : input; clock_gate_enable_pin : true; }",
    );
    let d = lib_of(&two).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(
        d[0].message.contains("`ICG`") && d[0].message.contains("marks several enable input pins"),
        "{d:?}"
    );
}

// ---- the pairing -----------------------------------------------------------------------------

fn conn(port: &str, dir: Dir, sig: SigId) -> Conn {
    Conn {
        port: port.to_owned(),
        dir,
        sig,
    }
}

/// A top with the gate cell `ICG` named `g0` and a register `q` that it clocks. `en_inv`
/// inverts the enable, `te` selects the test pin (`Some(true)` an input, `Some(false)` a
/// constant 0, `None` leaves the pin unbound), `te_dir` is the direction written for `TE`.
fn gated(en_inv: bool, te: Option<bool>, te_dir: Dir) -> Model {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 1);
    let ten = b.input("ten", 1);
    let en_s = if en_inv {
        b.node(Op::Not, &[en], 1)
    } else {
        en
    };
    let gclk = b.sig(1);
    let mut conns = vec![
        conn("CLK", Dir::In, clk),
        conn("EN", Dir::In, en_s),
        conn("GCLK", Dir::Out, gclk),
    ];
    match te {
        Some(true) => {
            let sig = if te_dir == Dir::In { ten } else { b.sig(1) };
            conns.push(conn("TE", te_dir, sig));
        }
        Some(false) => {
            let z = b.konst(Bits4::from_u64(1, 0));
            conns.push(conn("TE", te_dir, z));
        }
        None => {}
    }
    let split = lib().split_gate("ICG", &conns).unwrap();
    let te_sig = match split.te {
        TestPin::Bound(te) => te,
        _ => b.konst(Bits4::from_u64(1, 0)),
    };
    b.0.clock_gates.push(ClockGate {
        clk: split.clk,
        en: split.en,
        te: te_sig,
        gclk: split.gclk,
    });
    b.0.insts.push(Inst {
        name: net_inst_name("g0").unwrap(),
        target: InstTarget::Cell(CellTarget::new("ICG")),
        conns: split.rest,
    });
    let (_, q) = b.reg(gclk, d, 1);
    b.output("q", q);
    model(vec![b.0])
}

fn spec() -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

fn refused(g: &Model, i: &Model) -> Vec<(String, String)> {
    build(g, i, &spec(), &Rules::exact())
        .err()
        .expect("the miter is refused")
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

#[test]
fn split_gate_takes_clock_and_output_out_of_the_instance() {
    let l = lib();
    let conns = vec![
        conn("CLK", Dir::In, SigId(0)),
        conn("EN", Dir::In, SigId(1)),
        conn("TE", Dir::In, SigId(2)),
        conn("GCLK", Dir::Out, SigId(3)),
    ];
    let s = l.split_gate("ICG", &conns).unwrap();
    assert_eq!(
        (s.clk, s.en, s.te, s.gclk),
        (SigId(0), SigId(1), TestPin::Bound(SigId(2)), SigId(3))
    );
    // The enable and the test enable stay on the cell instance.
    assert_eq!(
        s.rest.iter().map(|c| c.port.as_str()).collect::<Vec<_>>(),
        vec!["EN", "TE"]
    );
    // An unbound clock pin, or the clock pin bound as an output, is refused with the reason.
    let e = l.split_gate("ICG", &conns[1..]).unwrap_err();
    assert!(e.contains("does not bind its clock pin `CLK`"), "{e}");
    let mut wrong = conns.clone();
    wrong[0].dir = Dir::Out;
    assert!(l.split_gate("ICG", &wrong).is_err());
    assert!(
        l.split_gate("BUF", &conns)
            .unwrap_err()
            .contains("not an integrated clock gate")
    );
    assert!(
        l.split_gate("NOPE", &conns)
            .unwrap_err()
            .contains("no cell")
    );
}

#[test]
fn gate_inputs_are_bads() {
    let g = gated(false, Some(true), Dir::In);
    let m = build(&g, &g, &spec(), &Rules::exact()).unwrap();
    let names: Vec<&str> = m.model.bads().iter().map(|(n, _)| n.as_str()).collect();
    // The enable and the test enable of the gate are compared, not assumed.
    assert!(
        names.iter().any(|n| n.starts_with("inst:g0.EN")),
        "{names:?}"
    );
    assert!(
        names.iter().any(|n| n.starts_with("inst:g0.TE")),
        "{names:?}"
    );
    assert!(names.contains(&"q"), "{names:?}");
    // The clock and the gated clock pins are carried by the gate node.
    assert!(
        !names
            .iter()
            .any(|n| n.contains("CLK") || n.contains("GCLK")),
        "{names:?}"
    );
    assert_eq!(m.cover.bads().len(), names.len());
}

#[test]
fn unpaired_gate_is_eqv0323() {
    // Gold has a test pin bound, impl leaves it unbound (a test enable of 0).
    let g = gated(false, Some(true), Dir::In);
    let i = gated(false, None, Dir::In);
    let d = refused(&g, &i);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0323");
    assert!(
        d[0].1
            .contains("pin `TE` of the cell instance `g0` is in gold only"),
        "{d:?}"
    );
}

#[test]
fn pin_direction_mismatch_is_eqv0335() {
    let g = gated(false, Some(true), Dir::In);
    let i = gated(false, Some(true), Dir::Out);
    let d = refused(&g, &i);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0335");
    assert!(
        d[0].1.contains(
            "pin `TE` of the cell instance `g0` is an input in gold and an output in impl"
        ),
        "{d:?}"
    );
    // The other way round.
    let d = refused(&i, &g);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].0, "EQV0335");
}
