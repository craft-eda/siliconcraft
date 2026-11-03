//! The Liberty `latch` group blasted into a model latch.

use sc_equiv_model::cells::functional_module;
use sc_equiv_model::ir::{Level, Module, Node, Op, SigId};

use super::{lib_of, refused, sky};

/// The driver node of `s` in `m`.
fn driver(m: &Module, s: SigId) -> &Node {
    m.nodes
        .iter()
        .find(|n| n.out == s)
        .unwrap_or_else(|| panic!("no driver of {s:?}"))
}

fn port(m: &Module, name: &str) -> SigId {
    m.ports
        .iter()
        .find(|p| p.name.to_string() == name)
        .unwrap_or_else(|| panic!("no port {name}"))
        .sig
}

/// `dlxtn_1`: `latch (IQ, IQ_N) { data_in : "D"; enable : "!GATE_N"; }`, `Q : "IQ"`. One model
/// latch, transparent while `!GATE_N` is high, data `D`; `Q` copies the stored value and no
/// other node reads it (the clock gate rule needs the output read only by the `and`).
#[test]
fn the_latch_of_dlxtn_is_a_model_latch() {
    let (lib, _) = sky();
    let m = functional_module(lib, "sky130_fd_sc_hd__dlxtn_1")
        .unwrap()
        .unwrap();
    assert_eq!(m.regs.len(), 0);
    assert_eq!(m.latches.len(), 1);
    let l = &m.latches[0];
    assert_eq!(l.name.to_string(), "IQ");
    assert_eq!(l.en_level, Level::High);
    assert_eq!(l.d, port(&m, "D"));
    let en = driver(&m, l.en);
    assert_eq!(
        (&en.op, en.args.as_slice()),
        (&Op::Not, &[port(&m, "GATE_N")][..])
    );
    let q = driver(&m, port(&m, "Q"));
    assert_eq!(q.args, vec![l.q]);
    let readers = m.nodes.iter().filter(|n| n.args.contains(&l.q)).count();
    assert_eq!(readers, 1, "only the copy into Q reads the latch");
}

/// `clear` and `preset` of a latch are level controls (Reference Manual p. 183): clear active
/// gives 0, preset active gives 1. The model latch is transparent while `enable | clear` with
/// data `data_in & !clear` (and `enable | preset`, `data_in | preset`).
#[test]
fn latch_clear_and_preset_join_the_enable_and_the_data() {
    let lib = lib_of(
        r#"
library (t) {
  cell (LC) {
    pin (G) { direction : input; } pin (D) { direction : input; } pin (R) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; } pin (QN) { direction : output; function : "IQN"; }
    latch (IQ, IQN) { enable : "G"; data_in : "D"; clear : "R"; }
  }
  cell (LP) {
    pin (G) { direction : input; } pin (D) { direction : input; } pin (S) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G"; data_in : "D"; preset : "S"; }
  }
}
"#,
    );
    for (cell, ctl, op_d) in [("LC", "R", Op::And), ("LP", "S", Op::Or)] {
        let m = functional_module(&lib, cell).unwrap().unwrap();
        assert_eq!(m.latches.len(), 1, "{cell}");
        let l = &m.latches[0];
        assert_eq!(l.en_level, Level::High);
        let en = driver(&m, l.en);
        assert_eq!(en.op, Op::Or, "{cell}");
        assert_eq!(en.args, vec![port(&m, "G"), port(&m, ctl)], "{cell}");
        let d = driver(&m, l.d);
        assert_eq!(d.op, op_d, "{cell}");
        assert_eq!(d.args[0], port(&m, "D"), "{cell}");
        if cell == "LC" {
            let nc = driver(&m, d.args[1]);
            assert_eq!(
                (&nc.op, nc.args.as_slice()),
                (&Op::Not, &[port(&m, "R")][..])
            );
            // QN copies the complement of the stored value.
            let qn = driver(&m, driver(&m, port(&m, "QN")).args[0]);
            assert_eq!((&qn.op, qn.args.as_slice()), (&Op::Not, &[l.q][..]));
        } else {
            assert_eq!(d.args[1], port(&m, "S"));
        }
    }
}

#[test]
fn latch_groups_outside_the_model_are_refused_with_their_code() {
    let lib = lib_of(
        r#"
library (t) {
  cell (LNOEN) {
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { data_in : "D"; }
  }
  cell (LNOD) {
    pin (G) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G"; }
  }
  cell (LBOTH) {
    pin (G) { direction : input; } pin (D) { direction : input; } pin (R) { direction : input; } pin (S) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G"; data_in : "D"; clear : "R"; preset : "S"; }
  }
  cell (LALSO) {
    pin (G) { direction : input; } pin (G2) { direction : input; } pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G"; enable_also : "G2"; data_in : "D"; }
  }
  cell (LSELF) {
    pin (G) { direction : input; } pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G"; data_in : "D ^ IQ"; }
  }
  cell (LSELFN) {
    pin (G) { direction : input; } pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
    latch (IQ, IQN) { enable : "G & IQN"; data_in : "D"; }
  }
}
"#,
    );
    refused(&lib, "LNOEN", "EQV0342", "without `enable`");
    refused(&lib, "LNOD", "EQV0342", "without `data_in`");
    refused(&lib, "LBOTH", "EQV0342", "both `clear` and `preset`");
    refused(&lib, "LALSO", "EQV0342", "`enable_also`");
    refused(&lib, "LSELF", "EQV0342", "state variable `IQ`");
    refused(&lib, "LSELFN", "EQV0342", "state variable `IQN`");
}
