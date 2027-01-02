//! The STIL protocol of a scan record: golden file, procedures, names and determinism.

use std::path::{Path, PathBuf};

use sc_dft::stil::{StilOpts, protocol};
use sc_dft::{InsertOpts, ModeValues, ScanRecord};
use sc_stil::testing::parse;
use sc_stil::{Protocol, Value, write};

use crate::common::World;
use crate::insert::{code, flops, hier, run};

pub(crate) const PERIOD: StilOpts = StilOpts { period_ps: 100_000 };

fn golden_path(name: &str) -> PathBuf {
    // Read at run time, so the binary does not hold the checkout path.
    let dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest");
    Path::new(&dir).join("tests/golden").join(name)
}

/// The text is the golden file; run with `SC_BLESS=1` to write it after a meant change.
fn check_golden(name: &str, got: &str) {
    let path = golden_path(name);
    if std::env::var_os("SC_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, got).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{name} is missing ({e}); run with SC_BLESS=1"));
    assert!(
        got == want,
        "{name} differs; run with SC_BLESS=1 if the change is meant.\n--- got ---\n{got}"
    );
}

/// Two chains: three cells (a QN flop in the middle) and two cells (a flop with an
/// asynchronous reset on the held port `rst_n`, behind a multiplexer).
pub(crate) fn two_chains(threads: usize) -> World {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2", "q3", "q4"]);
    w.sflop("f0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("f1", "sdfqn_1", "clk", "d", "QN", "q1");
    w.sflop("f2", "sdfxtp_1", "clk", "d", "Q", "q2");
    w.pflop("f3", "dfrtp_1", "d", "q3", &[("RESET_B", "rst_n")]);
    w.sflop("f4", "sdfqn_1", "clk", "d", "QN", "q4");
    let o = InsertOpts {
        chains: 2,
        ..InsertOpts::default()
    };
    run(&mut w, &o, threads).unwrap();
    w
}

pub(crate) fn proto_of(w: &World, opts: StilOpts) -> Protocol {
    let snap = w.db.snapshot();
    let rec = ScanRecord::of(&snap.design).unwrap();
    protocol(&snap.design, rec, &opts).unwrap()
}

#[test]
fn stil_of_a_two_chain_design_matches_its_golden_file() {
    let w = two_chains(1);
    let text = write(&proto_of(&w, PERIOD));
    check_golden("two_chains.stil", &text);
    // The things a tester relies on, stated here as well so a wrong blessing is seen.
    assert!(text.starts_with("STIL 1.0 { Design 2005; }\n"), "{text}");
    assert!(text.contains("ScanLength 3;"), "{text}");
    assert!(text.contains("ScanLength 2;"), "{text}");
    // Chain 0: f1 has an inverted output, so the mark is on f2 and the parity is 1. Chain 1:
    // the last cell inverts, so no mark and parity 1.
    assert!(text.contains("\"f0\" \"f1\" !\"f2\";"), "{text}");
    assert!(text.contains("ScanCells \"f3\" \"f4\";"), "{text}");
    assert_eq!(text.matches("ScanInversion 1;").count(), 2, "{text}");
    assert!(text.contains("\"rst_n\" = 1;"), "{text}");
    assert!(text.contains("\"test_setup\""), "{text}");
    assert!(text.contains("\"load_unload\""), "{text}");
    assert!(text.contains("\"capture\""), "{text}");
}

#[test]
fn a_cell_that_inverts_in_front_of_its_state_takes_the_mark_itself() {
    // `sdfhqn_1` and `dfqn_1` store the complement of their scan in; `sdfqn_1` shows the
    // complement of its state. The marks: inverted data into f00 (from the scan in), none into
    // f01 and f02, and into f03 two inversions that cancel.
    let mut w = World::new();
    crate::insert::sflop_chain(&mut w, &["sdfhqn_1", "sdfxtp_1", "sdfqn_1", "dfqn_1"]);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let p = proto_of(&w, PERIOD);
    let text = write(&p);
    assert!(
        text.contains("ScanCells !\"f00\" \"f01\" \"f02\" \"f03\";"),
        "{text}"
    );
    assert!(text.contains("ScanInversion 1;"), "{text}");
    assert_eq!(parse(&text).unwrap(), p.canonical());
}

#[test]
fn the_protocol_parses_back_to_itself() {
    let w = two_chains(1);
    let p = proto_of(&w, PERIOD);
    assert_eq!(parse(&write(&p)).unwrap(), p.canonical());
}

fn procedure<'a>(p: &'a Protocol, name: &str) -> &'a sc_stil::Block {
    p.procedures
        .iter()
        .find(|b| b.name == name)
        .unwrap_or_else(|| panic!("no procedure {name}"))
}

fn value_of(v: &sc_stil::Vector, target: &str) -> Option<Value> {
    v.assigns
        .iter()
        .find(|a| a.target == target)
        .map(|a| a.value)
}

#[test]
fn a_held_port_is_held_in_test_setup() {
    let w = two_chains(1);
    let p = proto_of(&w, PERIOD);
    let setup = &p.macros[0];
    assert_eq!(setup.name, "test_setup");
    assert_eq!(value_of(&setup.vectors[0], "rst_n"), Some(Value::One));
    assert_eq!(value_of(&setup.vectors[0], "scan_en"), Some(Value::Zero));
    // Every clock rests at 0 on entry.
    assert_eq!(setup.condition.len(), 1);
    assert_eq!(setup.condition[0].target, "clk");
    assert_eq!(setup.condition[0].value, Value::Zero);
}

#[test]
fn a_held_port_that_differs_in_capture_is_set_in_each_procedure() {
    let w = two_chains(1);
    let snap = w.db.snapshot();
    let mut rec = ScanRecord::of(&snap.design).unwrap().clone();
    rec.ports.held[0].1 = ModeValues {
        functional: None,
        shift: true,
        capture: Some(false),
    };
    let p = protocol(&snap.design, &rec, &PERIOD).unwrap();
    // `test_setup` holds the shift value; `load_unload` restores it; both captures change it.
    assert_eq!(value_of(&p.macros[0].vectors[0], "rst_n"), Some(Value::One));
    let lu = procedure(&p, "load_unload");
    assert_eq!(value_of(&lu.vectors[0], "rst_n"), Some(Value::One));
    assert_eq!(value_of(&lu.vectors[0], "scan_en"), Some(Value::One));
    for n in ["capture", "capture_clk"] {
        let c = procedure(&p, n);
        let v = c.vectors.last().unwrap();
        assert_eq!(value_of(v, "rst_n"), Some(Value::Zero), "{n}");
        assert_eq!(value_of(v, "scan_en"), Some(Value::Zero), "{n}");
    }
}

fn two_clock_world() -> World {
    let mut w = World::with(&["clk", "clk2", "scan_en", "test_mode", "rst_n", "d"]);
    w.nets(&["q0", "q1", "q2"]);
    w.sflop("f0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("f1", "sdfxtp_1", "clk2", "d", "Q", "q1");
    w.sflop("f2", "sdfxtp_1", "clk2", "d", "Q", "q2");
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    w
}

#[test]
fn one_capture_procedure_per_clock() {
    let w = two_clock_world();
    let p = proto_of(&w, PERIOD);
    let names: Vec<&str> = p.procedures.iter().map(|b| b.name.as_str()).collect();
    // No plain `capture`: it is only written when there is one clock.
    assert_eq!(names, ["capture_clk", "capture_clk2", "load_unload"]);
    for (name, clock) in [("capture_clk", "clk"), ("capture_clk2", "clk2")] {
        let c = procedure(&p, name);
        let last = c.vectors.last().unwrap();
        let pulsed: Vec<&str> = last
            .assigns
            .iter()
            .filter(|a| a.value == Value::Pulse)
            .map(|a| a.target.as_str())
            .collect();
        assert_eq!(pulsed, [clock], "{name}");
        assert_eq!(value_of(last, "scan_en"), Some(Value::Zero));
    }
    // A single clock gets `capture` as well, the same as `capture_clk`.
    let one = two_chains(1);
    let p1 = proto_of(&one, PERIOD);
    assert_eq!(
        procedure(&p1, "capture").vectors,
        procedure(&p1, "capture_clk").vectors
    );
}

#[test]
fn capture_forces_inputs_and_measures_outputs() {
    let w = two_chains(1);
    let p = proto_of(&w, PERIOD);
    for n in ["capture", "capture_clk"] {
        let c = procedure(&p, n);
        assert_eq!(c.vectors.len(), 2, "{n}");
        assert!(c.vectors.iter().all(|v| !v.shift), "{n}");
        // First vector: all inputs forced, all outputs compared.
        let first = &c.vectors[0];
        assert_eq!(first.assigns.len(), 2, "{n}");
        assert_eq!(value_of(first, "_pi"), Some(Value::Scan), "{n}");
        assert_eq!(value_of(first, "_po"), Some(Value::Scan), "{n}");
        // Second vector: the clock pulse with the scan enable off and the held port at its
        // capture value.
        let pulse = &c.vectors[1];
        assert_eq!(value_of(pulse, "clk"), Some(Value::Pulse), "{n}");
        assert_eq!(value_of(pulse, "scan_en"), Some(Value::Zero), "{n}");
        assert_eq!(value_of(pulse, "rst_n"), Some(Value::One), "{n}");
    }
    // The groups hold every input and every output of the top module.
    let g: std::collections::HashMap<_, _> = sc_stil::groups(&p).into_iter().collect();
    assert_eq!(
        g["_pi"],
        [
            "clk",
            "d",
            "rst_n",
            "scan_en",
            "scan_in_0",
            "scan_in_1",
            "test_mode"
        ]
    );
    assert_eq!(g["_po"], ["scan_out_0", "scan_out_1"]);
}

#[test]
fn all_scan_clocks_pulse_in_the_shift_vector() {
    let w = two_clock_world();
    let p = proto_of(&w, PERIOD);
    let lu = procedure(&p, "load_unload");
    let shift: Vec<_> = lu.vectors.iter().filter(|v| v.shift).collect();
    assert_eq!(shift.len(), 1);
    for clock in ["clk", "clk2"] {
        assert_eq!(value_of(shift[0], clock), Some(Value::Pulse), "{clock}");
    }
    assert_eq!(value_of(shift[0], "_si"), Some(Value::Scan));
    assert_eq!(value_of(shift[0], "_so"), Some(Value::Scan));
    // The scan enable is 1 before the shift vector and the chains are listed with their clocks.
    assert_eq!(value_of(&lu.vectors[0], "scan_en"), Some(Value::One));
    let clocks: Vec<&str> = p
        .chains
        .iter()
        .map(|c| c.master_clocks[0].as_str())
        .collect();
    assert_eq!(clocks, ["clk", "clk2"]);
}

#[test]
fn the_timing_of_a_vector_follows_the_period() {
    let w = two_chains(1);
    let p = proto_of(&w, StilOpts { period_ps: 10_001 });
    let t = &p.timing;
    assert_eq!(
        (t.period_ps, t.strobe_ps, t.rise_ps, t.fall_ps),
        (10_001, 2_500, 5_000, 7_500)
    );
    let text = write(&p);
    assert!(text.contains("Period '10001ps';"), "{text}");
}

#[test]
fn a_cell_in_a_submodule_is_named_by_its_path() {
    let mut w = hier();
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let p = proto_of(&w, PERIOD);
    let names: Vec<&str> = p.chains[0].cells.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["ua/ff0", "ua/ff1", "ub/ff0", "ub/ff1"]);
}

#[test]
fn a_deleted_chain_cell_is_an_error() {
    let mut w = World::new();
    let f = flops(&mut w, 2);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let mut t = w.db.begin();
    t.delete_inst(f[1]).unwrap();
    let _ = t.commit("delete");
    let snap = w.db.snapshot();
    let rec = ScanRecord::of(&snap.design).unwrap();
    let e = protocol(&snap.design, rec, &PERIOD).unwrap_err();
    assert_eq!(code(&e), "DFT0001");
    assert_eq!(e.message, "chain `chain0`, position 1: the cell is gone");
}

#[test]
fn a_scan_out_pin_that_does_not_show_the_state_is_an_error() {
    let mut w = World::new();
    w.nets(&["y"]);
    let g = w.cell("g0", "and2_1", &[("A", "d"), ("B", "d"), ("X", "y")]);
    let f = flops(&mut w, 2);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let snap = w.db.snapshot();
    let base = ScanRecord::of(&snap.design).unwrap().clone();
    // A cell whose scan out is a function of its inputs.
    let mut rec = base.clone();
    rec.chains[0].cells[1].inst = g;
    rec.chains[0].cells[1].so = w.pin(g, "X");
    let e = protocol(&snap.design, &rec, &PERIOD).unwrap_err();
    assert_eq!(code(&e), "DFT0062");
    assert_eq!(
        e.message,
        "chain `chain0`, position 1: the scan out pin `X` of `g0` shows neither the state nor its complement, so the protocol cannot say whether the cell inverts in front of its state or behind it"
    );
    // A scan out on an input pin, which has no function.
    let mut rec = base.clone();
    rec.chains[0].cells[0].so = w.pin(f[0], "D");
    let e = protocol(&snap.design, &rec, &PERIOD).unwrap_err();
    assert_eq!(code(&e), "DFT0062");
    assert_eq!(
        e.message,
        "chain `chain0`, position 0: the scan out pin `D` of `f00` has no function, so the protocol cannot say whether the cell inverts in front of its state or behind it"
    );
    // A scan out pin that is gone.
    let mut rec = base;
    rec.chains[0].cells[1].so = craft_core::id::PinId::new(u32::MAX);
    let e = protocol(&snap.design, &rec, &PERIOD).unwrap_err();
    assert_eq!(code(&e), "DFT0002");
    assert_eq!(
        e.message,
        "chain `chain0`, position 1: the scan out pin of `f01` is gone"
    );
}

#[test]
fn the_text_is_identical_at_1_and_8_threads() {
    let a = write(&proto_of(&two_chains(1), PERIOD));
    let b = write(&proto_of(&two_chains(8), PERIOD));
    assert_eq!(a, b);
}
