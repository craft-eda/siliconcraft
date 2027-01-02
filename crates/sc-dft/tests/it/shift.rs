//! The shift proof on hand netlists: stitched chains, edits after the insertion, hierarchy.

use std::sync::Arc;

use craft_core::id::{InstId, NetId};
use craft_db::MasterRef;
use sc_dft::shift::{Part, ShiftReport, prove};
use sc_dft::{InsertOpts, ScanRecord};

use crate::common::World;
use crate::insert::{code, flops, hier, run, sflop_chain, shared_world};

pub(crate) fn report(w: &World, conflicts: u64, threads: usize) -> ShiftReport {
    let snap = w.db.snapshot();
    let d = &snap.design;
    let rec = ScanRecord::of(d).unwrap();
    prove(d, d.libs.as_deref().unwrap(), rec, conflicts, threads).unwrap()
}

fn stitched(n: usize) -> (World, Vec<InstId>) {
    let mut w = World::new();
    let f = flops(&mut w, n);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    (w, f)
}

pub(crate) fn clean(r: &ShiftReport) {
    assert!(r.refuted.is_empty(), "{:?}", r.refuted);
    assert!(r.undecided.is_empty(), "{:?}", r.undecided);
}

/// Puts `cell` (`buf_1` or `inv_1`) on the net of pin `pin` of `inst`: the pin then reads the
/// output of the new cell.
pub(crate) fn put_in_link(w: &mut World, inst: InstId, pin: &str, cell: &str) {
    let name = format!("lk_{cell}");
    let old: NetId = {
        let d = w.db.snapshot().design;
        let p = w.pin(inst, pin);
        d.pins.net.get(p.raw()).unwrap()
    };
    let mut t = w.db.begin();
    let onet = t
        .add_net(craft_db::ROOT_SCOPE, &format!("{name}_o"), w.top)
        .unwrap();
    let c = t.design().libs.as_deref().unwrap().cell(cell).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, &name, w.top, MasterRef::LibCell(c))
        .unwrap();
    let a = t.add_pin(i, "A").unwrap();
    t.connect(a, Some(old)).unwrap();
    let x = t.add_pin(i, "X").unwrap();
    t.connect(x, Some(onet)).unwrap();
    let p = {
        let d = t.design();
        d.pins_of(inst)
            .into_iter()
            .find(|&p| t.name(*d.pins.port.get(p.raw())) == pin)
            .unwrap()
    };
    t.connect(p, Some(onet)).unwrap();
    t.place(
        i,
        craft_core::geom::Point { x: 0, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("link");
}

#[test]
fn every_link_of_a_stitched_chain_proves() {
    let (w, _) = stitched(3);
    let r = report(&w, 1000, 1);
    clean(&r);
    // Three cells: the way into each, and the way to the scan out port.
    assert_eq!((r.chains, r.links, r.proved), (1, 4, 4));
}

#[test]
fn a_chain_through_a_multiplexer_and_qn_proves() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2"]);
    w.sflop("f0", "sdfqn_1", "clk", "d", "QN", "q0");
    w.pflop("f1", "dfxtp_1", "q0", "q1", &[]);
    w.sflop("f2", "sdfxtp_1", "clk", "q1", "Q", "q2");
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!(r.links, 4);
}

#[test]
fn a_chain_through_cells_that_invert_in_front_of_the_state_proves() {
    // Several `QN` cells in a row, a `Q` cell between them, plain flops behind multiplexers and
    // scan flops, inverting in front of the state (`dfqn_1`, `sdfhqn_1`) and behind it
    // (`sdfqn_1`).
    let mut w = World::new();
    sflop_chain(
        &mut w,
        &[
            "dfqn_1", "dfqn_1", "dfqn_1", "dfxtp_1", "dfqn_1", "sdfhqn_1", "sdfhqn_1", "sdfqn_1",
            "sdfxtp_1", "dfqn_1",
        ],
    );
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!((r.links, r.proved), (11, 11));
}

#[test]
fn a_multiplexer_cell_with_a_deep_functional_cone_proves() {
    // The data input of the multiplexer is a cone of more cells than the limit. In shift the
    // select is 1, so the cone is not part of the link.
    let mut w = World::new();
    let n = sc_dft::shift::MAX_CELLS + 8;
    let mut prev = "d".to_owned();
    for i in 0..n {
        let o = format!("c{i}");
        w.nets(&[&o]);
        w.cell(
            &format!("b{i}"),
            "and2_1",
            &[("A", &prev), ("B", "d"), ("X", &o)],
        );
        prev = o;
    }
    w.nets(&["q0", "q1"]);
    w.pflop("f0", "dfqn_1", &prev, "q0", &[]);
    w.pflop("f1", "dfxtp_1", &prev, "q1", &[]);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!((r.links, r.proved), (3, 3));
}

#[test]
fn a_buffered_link_still_proves() {
    let (mut w, f) = stitched(3);
    put_in_link(&mut w, f[1], "SCD", "buf_1");
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!(r.proved, 4);
}

#[test]
fn an_inverter_in_a_link_flips_the_recorded_inversion_check() {
    let (mut w, f) = stitched(3);
    put_in_link(&mut w, f[1], "SCD", "inv_1");
    let r = report(&w, 1000, 1);
    assert_eq!(r.refuted.len(), 1, "{:?}", r.refuted);
    let l = &r.refuted[0];
    assert_eq!(
        (l.chain.as_str(), l.position, l.part),
        ("chain0", 1, Part::Data)
    );
    assert_eq!(l.cell, "f01");
    assert!(l.why.ends_with("the value arrives inverted"), "{}", l.why);
    let e = r.errors();
    assert_eq!(code(&e[0]), "DFT0046");
    assert_eq!(
        e[0].message,
        "chain `chain0`: the scan data does not pass the link as recorded at 1 position (counted from 0): 1 (`f01`); first: the scan in pin does not carry the scan out pin of the previous cell: the value arrives inverted"
    );
}

#[test]
fn a_swapped_link_is_refuted() {
    let (mut w, f) = stitched(3);
    // The scan in pins of f01 and f02 swapped.
    let (p1, p2) = (w.pin(f[1], "SCD"), w.pin(f[2], "SCD"));
    let d = w.db.snapshot().design;
    let (n1, n2) = (
        d.pins.net.get(p1.raw()).unwrap(),
        d.pins.net.get(p2.raw()).unwrap(),
    );
    let mut t = w.db.begin();
    t.connect(p1, Some(n2)).unwrap();
    t.connect(p2, Some(n1)).unwrap();
    let _ = t.commit("swap");
    let r = report(&w, 1000, 1);
    let at: Vec<(usize, Part)> = r.refuted.iter().map(|l| (l.position, l.part)).collect();
    assert_eq!(at, [(1, Part::Data), (2, Part::Data)]);
    let e = r.errors();
    assert_eq!(code(&e[0]), "DFT0046");
    assert!(
        e[0].message.starts_with(
            "chain `chain0`: the scan data does not pass the link as recorded at 2 positions (counted from 0): 1 (`f01`), 2 (`f02`)"
        ),
        "{}",
        e[0].message
    );
}

#[test]
fn a_scan_out_port_that_the_last_cell_does_not_drive_is_refuted() {
    let (mut w, f) = stitched(2);
    w.nets(&["elsewhere"]);
    let q = w.pin(f[1], "Q");
    let n = w.net("elsewhere");
    let mut t = w.db.begin();
    t.connect(q, Some(n)).unwrap();
    let _ = t.commit("cut");
    let r = report(&w, 1000, 1);
    assert_eq!(r.refuted.len(), 1, "{:?}", r.refuted);
    assert_eq!((r.refuted[0].position, r.refuted[0].cell.as_str()), (2, ""));
    assert_eq!(code(&r.errors()[0]), "DFT0046");
    assert!(r.errors()[0].message.contains("2 (scan out port)"));
}

#[test]
fn a_wrong_recorded_inversion_is_refuted() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    w.sflop("f0", "sdfqn_1", "clk", "d", "QN", "q0");
    w.sflop("f1", "sdfxtp_1", "clk", "d", "Q", "q1");
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let mut rec = ScanRecord::of(&w.db.snapshot().design).unwrap().clone();
    assert!(rec.chains[0].cells[0].inverted);
    rec.chains[0].cells[0].inverted = false;
    let mut t = w.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
    let r = report(&w, 1000, 1);
    assert_eq!(r.refuted.len(), 1, "{:?}", r.refuted);
    assert_eq!((r.refuted[0].position, r.refuted[0].part), (0, Part::Cell));
    let e = r.errors();
    assert_eq!(code(&e[0]), "DFT0047");
    assert!(
        e[0].message.contains(
            "0 (`f0`); first: the scan out pin after a clock edge shows the scan in pin inverted while the record says not inverted"
        ),
        "{}",
        e[0].message
    );
}

#[test]
fn a_resized_scan_flop_keeps_its_chain() {
    let (mut w, f) = stitched(3);
    let c =
        w.db.snapshot()
            .design
            .libs
            .as_deref()
            .unwrap()
            .cell("sdfxtp_2")
            .unwrap();
    let mut t = w.db.begin();
    t.set_master(f[1], MasterRef::LibCell(c)).unwrap();
    let _ = t.commit("resize");
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!(r.proved, 4);
}

#[test]
fn a_flop_that_does_not_shift_is_refuted() {
    let (mut w, f) = stitched(2);
    // The scan enable pin of f01 on a free input: the cell does not shift in shift mode.
    let p = w.pin(f[1], "SCE");
    let n = w.net("d");
    let mut t = w.db.begin();
    t.connect(p, Some(n)).unwrap();
    let _ = t.commit("sce");
    let r = report(&w, 1000, 1);
    assert_eq!(r.refuted.len(), 1, "{:?}", r.refuted);
    assert_eq!((r.refuted[0].position, r.refuted[0].part), (1, Part::Cell));
    assert_eq!(code(&r.errors()[0]), "DFT0047");
}

#[test]
fn a_link_the_budget_cannot_decide_is_a_warning() {
    let (mut w, f) = stitched(2);
    // The scan in pin of f01 behind and2(q0, or2(q0, d)): equal to q0 by absorption, which the
    // solver must prove.
    w.nets(&["or", "dbl"]);
    w.cell("o", "or2_1", &[("A", "q0"), ("B", "d"), ("X", "or")]);
    w.cell("dup", "and2_1", &[("A", "q0"), ("B", "or"), ("X", "dbl")]);
    let p = w.pin(f[1], "SCD");
    let n = w.net("dbl");
    let mut t = w.db.begin();
    t.connect(p, Some(n)).unwrap();
    let _ = t.commit("dup");
    let proved = report(&w, 1000, 1);
    clean(&proved);
    assert!(proved.solved >= 1);
    let r = report(&w, 0, 1);
    assert!(r.refuted.is_empty(), "{:?}", r.refuted);
    assert_eq!(r.undecided.len(), 1, "{:?}", r.undecided);
    assert_eq!(r.undecided[0].position, 1);
    assert_eq!(r.proved, r.links - 1);
    let wn = r.warnings();
    assert_eq!(code(&wn[0]), "DFT0048");
    assert!(
        wn[0]
            .message
            .starts_with("chain `chain0`: the proof is not decided within the budget of `sat.inproc_conflicts` at 1 position (counted from 0): 1 (`f01`)"),
        "{}",
        wn[0].message
    );
}

#[test]
fn a_chain_across_modules_proves() {
    let mut w = hier();
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!(r.links, 5);
}

#[test]
fn a_chain_to_a_shared_scan_out_proves_through_its_multiplexer() {
    let mut w = World::new();
    flops(&mut w, 2);
    {
        let mut t = w.db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dout", w.top).unwrap();
        let p = t
            .add_port(w.top, "dout", None, craft_db::PortDir::Output)
            .unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    w.cell("drv", "buf_1", &[("A", "q1"), ("X", "dout")]);
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    clean(&report(&w, 1000, 1));
}

#[test]
fn shift_proof_is_identical_at_1_and_8_threads() {
    let make = || {
        let mut w = hier();
        let o = InsertOpts {
            chains: 2,
            ..InsertOpts::default()
        };
        run(&mut w, &o, 1).unwrap();
        w
    };
    let (a, b) = (make(), make());
    let one = report(&a, 1000, 1);
    let eight = report(&b, 1000, 8);
    assert_eq!(one, eight);
    assert_eq!(one.errors().len(), eight.errors().len());
    let (mut c, mut d) = (stitched(5), stitched(5));
    put_in_link(&mut c.0, c.1[2], "SCD", "inv_1");
    put_in_link(&mut d.0, d.1[2], "SCD", "inv_1");
    let (r1, r8) = (report(&c.0, 1000, 1), report(&d.0, 1000, 8));
    assert_eq!(r1.refuted.len(), 1);
    assert_eq!(r1, r8);
}

#[test]
fn a_scan_out_pin_on_another_cell_is_refuted() {
    let (mut w, f) = stitched(2);
    let mut rec = ScanRecord::of(&w.db.snapshot().design).unwrap().clone();
    rec.chains[0].cells[0].so = w.pin(f[1], "Q");
    let mut t = w.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
    let r = report(&w, 1000, 1);
    let cell = r
        .refuted
        .iter()
        .find(|l| l.part == Part::Cell && l.position == 0)
        .unwrap_or_else(|| panic!("{:?}", r.refuted));
    assert_eq!(
        cell.why,
        "the scan out pin of the record is not a pin of the cell"
    );
    assert_eq!(r.undecided, []);
}

#[test]
fn a_chain_with_a_shared_scan_enable_in_and_out_proves() {
    let (mut w, o, _) = shared_world();
    run(&mut w, &o, 1).unwrap();
    let r = report(&w, 1000, 1);
    clean(&r);
    assert_eq!(r.links, 4);
}
