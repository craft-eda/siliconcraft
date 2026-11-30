//! Why this file is Rust: the netlist side is built by the mapper and the stitcher from an in-memory library, and the check is a SAT proof.
//!
//! The check of a netlist that holds a scan record: the test ports read in functional mode, the
//! inserted cells resolved (`SYN1307`), the test ports left out of the comparison.

#![allow(
    clippy::unwrap_used,
    clippy::similar_names,
    reason = "tests; the fixtures are long designs"
)]

use std::sync::Arc;

use sc_bit::{BitIr, DffSpec};
use sc_core::id::InstId;
use sc_core::names::NameLookup;
use sc_db::{Db, LibSet};
use sc_dft::{InsertOpts, RuleOpts, ScanRecord, TestConstants};
use sc_kernel::Job;
use sc_synth::{
    DatapathKnobs, LowerOpts, NoScanTwin, check_golden, check_netlist, lower,
    propagate_port_constants,
};

use crate::check::{design_ir, opts};
use crate::common::fixture::{asap7_libs, libs, match_lib};
use crate::scan_map::{asap7_lib, map_in, register, scan};

/// The stage `scan` on the mapped design in `db`.
fn stitch(db: &mut Db, libs: &LibSet) {
    stitch_with(db, libs, &InsertOpts::default());
}

fn stitch_with(db: &mut Db, libs: &LibSet, opts: &InsertOpts) {
    let snap = db.snapshot();
    // The RTL ports named as test ports are held as the stage `scan` holds them: the scan enable
    // (unless it is shared) and the test mode.
    let mut consts = TestConstants::default();
    let named = [
        (
            opts.scan_enable
                .as_deref()
                .filter(|_| opts.shared_scan_enable.is_none()),
            (true, false),
        ),
        (opts.test_mode.as_deref(), (true, true)),
    ];
    for (name, (shift, capture)) in named {
        if let Some(name) = name
            && let Some(port) = sc_dft::existing_test_port(&snap.design, name, true)
        {
            consts.functional.push((port, false));
            consts.shift.push((port, shift));
            consts.capture.push((port, capture));
        }
    }
    let r = sc_dft::check(&snap.design, libs, &consts, &RuleOpts::default(), 1).unwrap();
    let mut t = db.begin();
    sc_dft::insert(&mut t, libs, &r, opts, &|_| true, 1).unwrap_or_else(|d| panic!("{d:?}"));
    let _ = t.commit("dft.insert");
}

#[test]
fn synth_check_proves_a_stitched_netlist() {
    let ir = design_ir(false);
    let l = lower(&ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut bit = l.bit;
    propagate_port_constants(&mut bit, &[], &[]).unwrap();
    let registers = |scanned: bool| {
        let s = scanned.then(|| scan(NoScanTwin::Mux, &[]));
        let (mut db, _) = map_in(&bit, match_lib(), libs(), s.flatten()).unwrap();
        if scanned {
            stitch(&mut db, libs());
            assert!(ScanRecord::of(&db.snapshot().design).is_some());
        }
        let snap = db.snapshot();
        let c = check_golden(
            &ir.golden(),
            &snap.design,
            libs(),
            match_lib(),
            DatapathKnobs::default(),
            &opts(200_000),
            &Job::default(),
        )
        .unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(c.unproved, 0, "{:?}", c.notes);
        c.registers
    };
    assert_eq!(registers(true), registers(false));
}

fn mux_netlist() -> (sc_bit::BitIr, Db) {
    let ir = register(2, true, false);
    let (mut db, out) = map_in(&ir, asap7_lib(), asap7_libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    assert_eq!(out.scan.mux, 2);
    stitch(&mut db, asap7_libs());
    (ir, db)
}

#[test]
fn a_stitched_netlist_with_multiplexers_is_proved() {
    let (ir, db) = mux_netlist();
    let snap = db.snapshot();
    let rec = ScanRecord::of(&snap.design).unwrap();
    // The AND-OR multiplexers, the select inverter and the like: all inserted cells.
    assert!(rec.inserted.len() >= 2, "{:?}", rec.inserted);
    let c = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
}

#[test]
fn an_inserted_cell_on_a_functional_cone_is_an_error() {
    let (ir, mut db) = mux_netlist();
    // The select of the first multiplexer (the scan enable) moves onto the data
    // input `d[0]`: the multiplexer no longer reduces to a wire, and it feeds a flop.
    let (pin, net, name) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let mux = (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| {
                d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())).ends_with("_scanmux")
            })
            .unwrap();
        let name = d.name(*d.insts.name.get(mux.raw())).to_owned();
        let pin = d
            .pins_of(mux)
            .into_iter()
            .find(|&p| {
                d.pins
                    .net
                    .get(p.raw())
                    .is_some_and(|n| d.name(*d.nets.name.get(n.raw())) == "scan_en")
            })
            .unwrap();
        let net = (0..d.nets.len())
            .map(sc_core::id::NetId::new)
            .find(|&n| {
                d.nets.is_alive(n)
                    && d.name(*d.nets.name.get(n.raw())) == "d"
                    && d.nets.bit_of(n) == Some(0)
            })
            .unwrap();
        (pin, net, name)
    };
    let mut t = db.begin();
    t.connect(pin, Some(net)).unwrap();
    let _ = t.commit("mutate");
    let snap = db.snapshot();
    let e = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default()).unwrap_err();
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code().as_str(), "SYN1307");
    assert!(
        e[0].message.starts_with(&format!(
            "inserted scan cell `{name}` does not resolve in functional mode: an output is not a constant or a wire under the functional constants and is read by "
        )),
        "{}",
        e[0].message
    );
}

#[test]
fn a_gone_inserted_cell_is_syn1308() {
    let (ir, mut db) = mux_netlist();
    let mut rec = ScanRecord::of(&db.snapshot().design).unwrap().clone();
    rec.inserted.push(InstId::new(u32::MAX));
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("mutate");
    let snap = db.snapshot();
    let e = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default()).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN1308");
    assert_eq!(
        e[0].message,
        "inserted scan cell `(row 4294967295)` does not resolve in functional mode: it is not a library cell in a module that the top reaches"
    );
}

/// A register behind a clock gate whose test pin is the RTL port `test_en`.
fn gated_register() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let te = ir.add_input(m, "test_en", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let (_, gclk) = ir.clock_gate(m, clk, en, te, "icg", None).unwrap();
    let spec = DffSpec {
        clk: gclk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q_o", 0, q).unwrap();
    ir
}

#[test]
fn a_shared_rtl_test_port_is_held_on_both_sides() {
    let ir = gated_register();
    let (mut db, _) = map_in(&ir, match_lib(), libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    // The RTL test enable is the scan enable.
    let insert = InsertOpts {
        scan_enable: Some("test_en".to_owned()),
        ..InsertOpts::default()
    };
    stitch_with(&mut db, libs(), &insert);
    let snap = db.snapshot();
    let c = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
    let held: Vec<_> = c
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "SYN1310")
        .collect();
    assert_eq!(held.len(), 1, "{:?}", c.notes);
    assert!(
        held[0]
            .message
            .ends_with("1 test port held at the functional value on both sides: top.test_en = 0"),
        "{}",
        held[0].message
    );
}

#[test]
fn a_netlist_only_test_port_is_held_on_the_netlist_side_only() {
    let (ir, db) = mux_netlist();
    let snap = db.snapshot();
    let c = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
    assert!(
        c.notes.iter().all(|n| n.code().as_str() != "SYN1310"),
        "{:?}",
        c.notes
    );
}

/// Two registers behind a clock gate whose test pin is the RTL test enable `test_en`; the input
/// `x` also feeds logic, `d` is the data in and `q_o` the data out.
fn shared_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let te = ir.add_input(m, "test_en", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let x = ir.add_input(m, "x", 0).unwrap();
    let (_, gclk) = ir.clock_gate(m, clk, en, te, "icg", None).unwrap();
    let mut q = d;
    for i in 0..2 {
        let spec = DffSpec {
            clk: gclk,
            d: q,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        q = ir.dff(m, spec, &format!("q{i}"), None).unwrap().1;
    }
    ir.add_output(m, "q_o", 0, q).unwrap();
    let both = ir.and(m, x, q, None).unwrap();
    ir.add_output(m, "p_o", 0, both).unwrap();
    ir
}

fn shared_opts() -> InsertOpts {
    InsertOpts {
        test_mode: Some("test_en".to_owned()),
        shared_scan_enable: Some("x".to_owned()),
        shared_scan_in: vec!["d".to_owned()],
        shared_scan_out: vec!["q_o".to_owned()],
        ..InsertOpts::default()
    }
}

#[test]
fn a_shared_scan_enable_proves_in_functional_mode() {
    let ir = shared_design();
    let (mut db, _) = map_in(&ir, match_lib(), libs(), scan(NoScanTwin::Mux, &[])).unwrap();
    let before = db.snapshot().design.ports.len();
    stitch_with(&mut db, libs(), &shared_opts());
    let snap = db.snapshot();
    assert_eq!(snap.design.ports.len(), before, "no top port is added");
    let rec = ScanRecord::of(&snap.design).unwrap();
    assert!(rec.ports.gated);
    let c = check_netlist(&ir, &snap.design, &opts(200_000), &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
    // Only the test mode is held, on both sides; the shared ports are free.
    let held: Vec<_> = c
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "SYN1310")
        .collect();
    assert_eq!(held.len(), 1, "{:?}", c.notes);
    assert!(
        held[0]
            .message
            .ends_with("1 test port held at the functional value on both sides: top.test_en = 0"),
        "{}",
        held[0].message
    );
}
