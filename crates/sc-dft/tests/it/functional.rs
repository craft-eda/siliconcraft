//! The record in functional mode: constants of the ports and the resolution of the cells that
//! the insertion added.

use std::sync::Arc;

use sc_core::id::InstId;
use sc_dft::functional::{FunctionalMode, functional_mode};
use sc_dft::{InsertOpts, ScanRecord};

use crate::common::{World, record, set_record};
use crate::insert::{flops, run, shared_world};

fn mode(w: &World) -> FunctionalMode {
    let snap = w.db.snapshot();
    let d = &snap.design;
    functional_mode(d, d.libs.as_deref().unwrap(), ScanRecord::of(d).unwrap()).unwrap()
}

#[test]
fn the_scan_enable_net_is_constant_and_the_multiplexers_are_wires() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    w.pflop("f0", "dfxtp_1", "d", "q0", &[]);
    w.pflop("f1", "dfxtp_1", "q0", "q1", &[]);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let m = mode(&w);
    assert!(m.unresolved.is_empty(), "{:?}", m.unresolved);
    assert_eq!((m.cells, m.wires, m.constants, m.scan_only), (2, 2, 0, 0));
    let se = w.net("scan_en");
    assert!(m.net_consts.contains(&(se, false)), "{:?}", m.net_consts);
    assert!(!m.net_consts.iter().any(|c| c.0 == w.net("d")));
}

#[test]
fn a_scan_cell_chain_has_nothing_to_resolve() {
    let mut w = World::new();
    flops(&mut w, 2);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let m = mode(&w);
    assert_eq!(m.unresolved, []);
    assert_eq!(m.cells, 0);
}

/// Two flops in a row, `n` between them, and a record with `inserted` as given.
fn pair(inserted: &[&str]) -> World {
    let mut w = World::new();
    w.nets(&["q0", "q1", "n", "o"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    w.cell("and", "and2_1", &[("A", "q0"), ("B", "d"), ("X", "n")]);
    let f1 = w.cell("ff1", "dfxtp_1", &[("CLK", "clk"), ("D", "n"), ("Q", "q1")]);
    let mut rec = record(&w, &[f0, f1]);
    let d = w.db.snapshot().design;
    rec.inserted = inserted
        .iter()
        .map(|n| {
            (0..d.insts.len())
                .map(InstId::new)
                .find(|&i| w.db.name(*d.insts.name.get(i.raw())) == *n)
                .unwrap()
        })
        .collect();
    set_record(&mut w, rec);
    w
}

#[test]
fn a_cell_that_drives_only_scan_in_pins_resolves() {
    let w = pair(&["and"]);
    // The output of `and` is read by the scan in pin of ff1 only.
    let m = mode(&w);
    assert!(m.unresolved.is_empty(), "{:?}", m.unresolved);
    assert_eq!((m.scan_only, m.wires, m.constants), (1, 0, 0));
}

#[test]
fn an_inserted_cell_on_a_functional_cone_is_unresolved() {
    let mut w = pair(&["and"]);
    // The output of `and` is also read by a functional gate (a buffer would be a wire that
    // passes the reader on, and its output goes nowhere).
    w.cell("g", "and2_1", &[("A", "n"), ("B", "n"), ("X", "o")]);
    let m = mode(&w);
    assert_eq!(m.unresolved.len(), 1);
    assert_eq!(m.unresolved[0].name, "and");
    assert_eq!(
        m.unresolved[0].why,
        "an output is not a constant or a wire under the functional constants and is read by pin `A` of `g`, which is no scan in pin or scan out port"
    );
    assert_eq!(m.scan_only, 0);
}

#[test]
fn a_reader_behind_a_buffer_is_still_a_reader() {
    let mut w = pair(&["and"]);
    // The buffer passes the net on; the gate behind it is functional logic.
    w.nets(&["o", "p"]);
    w.cell("b", "buf_1", &[("A", "n"), ("X", "o")]);
    w.cell("g", "and2_1", &[("A", "o"), ("B", "o"), ("X", "p")]);
    let m = mode(&w);
    assert_eq!(m.unresolved.len(), 1, "{:?}", m.unresolved);
    assert_eq!(m.unresolved[0].name, "and");
    assert_eq!(
        m.unresolved[0].why,
        "an output is not a constant or a wire under the functional constants and is read by pin `A` of `g`, which is no scan in pin or scan out port"
    );
}

#[test]
fn a_gone_inserted_cell_is_unresolved() {
    let w = pair(&["and"]);
    let mut rec = ScanRecord::of(&w.db.snapshot().design).unwrap().clone();
    rec.inserted = vec![InstId::new(u32::MAX)];
    let mut w = w;
    let mut t = w.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
    let m = mode(&w);
    // The scan data port is now read by a cell that is no longer listed as inserted.
    let gone: Vec<_> = m.unresolved.iter().filter(|u| !u.port).collect();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].gone);
    assert_eq!(
        gone[0].why,
        "it is not a library cell in a module that the top reaches"
    );
}

#[test]
fn a_scan_data_input_read_by_functional_logic_is_unresolved() {
    let mut w = World::new();
    flops(&mut w, 2);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    // A functional gate reads the scan in port.
    w.nets(&["leak"]);
    w.cell(
        "g",
        "and2_1",
        &[("A", "scan_in_0"), ("B", "scan_in_0"), ("X", "leak")],
    );
    let m = mode(&w);
    assert_eq!(m.unresolved.len(), 1, "{:?}", m.unresolved);
    assert!(m.unresolved[0].port);
    assert_eq!(m.unresolved[0].name, "port `scan_in_0`");
    assert_eq!(
        m.unresolved[0].why,
        "an input that only carries test signals is read by pin `A` of `g`, which is no scan in pin, inserted cell or test port"
    );
}

#[test]
fn a_shared_scan_enable_is_gated_by_test_mode() {
    let (mut w, o, _) = shared_world();
    run(&mut w, &o, 1).unwrap();
    let m = mode(&w);
    assert_eq!(m.unresolved, []);
    // The AND is 0 with the test mode at 0, whatever the pin does; the output multiplexer
    // is then a wire from the functional net.
    assert_eq!((m.constants, m.wires, m.scan_only), (1, 1, 0));
    // The shared ports are functional ports: none is a port that only carries test signals.
    assert_eq!(m.test_ports, [w.port("test_mode")]);
}
