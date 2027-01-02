//! The `USE` of nets and pins: read, kept in the design, written again.

use std::fmt::Write as _;

use craft_core::id::{NetId, PortId};
use craft_core::names::NameLookup;
use craft_db::{Db, Design, Extension, ROOT_SCOPE};

use crate::def::load::tests::{body, db_with_libs, opts, parse};
use crate::def::use_record::{DEF_USE, DefUse, UseClass};
use crate::def::{Version, WriteOptions, load, write_opts};

const USES: [&str; 8] = [
    "ANALOG", "CLOCK", "GROUND", "POWER", "RESET", "SCAN", "SIGNAL", "TIEOFF",
];

/// One net with one pin for each `USE` value, and one net and pin with none.
fn source() -> String {
    let mut pins = String::from("PINS 9 ;\n");
    let mut nets = String::from("NETS 9 ;\n");
    for u in USES {
        let l = u.to_lowercase();
        let _ = writeln!(pins, " - p_{l} + NET n_{l} + DIRECTION INPUT + USE {u} ;");
        let _ = writeln!(nets, " - n_{l} ( PIN p_{l} ) + USE {u} ;");
    }
    pins += " - p_none + NET n_none + DIRECTION INPUT ;\nEND PINS\n";
    nets += " - n_none ( PIN p_none ) ;\nEND NETS\n";
    body(&(pins + &nets))
}

fn build(src: &str) -> Db {
    let mut db = db_with_libs();
    let mut txn = db.begin();
    load(&mut parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("def");
    db
}

fn design(db: &Db) -> Design {
    db.snapshot().design
}

fn net(d: &Design, name: &str) -> NetId {
    (0..d.nets.len())
        .find(|&i| d.nets.is_alive(NetId::new(i)) && d.net_name(i) == name)
        .map_or_else(|| panic!("no net {name}"), NetId::new)
}

fn port(d: &Design, name: &str) -> PortId {
    (0..d.ports.len())
        .map(PortId::new)
        .find(|&p| d.name(*d.ports.name.get(p.raw())) == name)
        .unwrap_or_else(|| panic!("no port {name}"))
}

fn text(d: &Design, clocks: Option<&[NetId]>) -> String {
    let o = WriteOptions {
        clock_nets: clocks,
        ..WriteOptions::default()
    };
    write_opts(d, Version::V5_8, &[], o, None)
        .unwrap_or_else(|e| panic!("{e:#?}"))
        .text
}

/// The `NETS` lines of a text, by net name, without the dash.
fn net_line(text: &str, name: &str) -> String {
    let at = text.find("\nNETS ").expect("a NETS section");
    let tail = &text[at..];
    let want = format!("\n - {name} ");
    let from = tail
        .find(&want)
        .unwrap_or_else(|| panic!("no net {name}\n{text}"));
    tail[from + 1..].lines().next().unwrap().to_owned()
}

fn pin_line(text: &str, name: &str) -> String {
    let at = text.find("\nPINS ").expect("a PINS section");
    let tail = &text[at..];
    let want = format!("\n - {name} ");
    let from = tail
        .find(&want)
        .unwrap_or_else(|| panic!("no pin {name}\n{text}"));
    tail[from + 1..].lines().next().unwrap().to_owned()
}

fn record(d: &Design) -> Option<&DefUse> {
    d.ext::<DefUse>(&DEF_USE)
}

#[test]
fn every_use_is_kept_and_written_again() {
    let db = build(&source());
    let d = design(&db);
    let out = text(&d, None);
    for u in USES {
        let l = u.to_lowercase();
        assert_eq!(
            net_line(&out, &format!("n_{l}")),
            format!(" - n_{l} ( PIN p_{l} ) + USE {u} ;")
        );
        assert_eq!(
            pin_line(&out, &format!("p_{l}")),
            format!(" - p_{l} + NET n_{l} + DIRECTION INPUT + USE {u} ;")
        );
    }
    assert_eq!(net_line(&out, "n_none"), " - n_none ( PIN p_none ) ;");
    assert_eq!(
        pin_line(&out, "p_none"),
        " - p_none + NET n_none + DIRECTION INPUT ;"
    );
    // Read again: the same uses, the same text.
    let again = build(&out);
    let d2 = design(&again);
    assert_eq!(text(&d2, None), out);
    assert_eq!(record(&d2).unwrap().counts(), (8, 8));
    assert_eq!(
        record(&d2).unwrap().net(net(&d2, "n_scan")),
        Some(UseClass::Scan)
    );
    assert_eq!(record(&d2).unwrap().net(net(&d2, "n_none")), None);
    assert_eq!(record(&d2).unwrap().port(port(&d2, "p_none")), None);
    assert!(record(&d).unwrap().content_eq(record(&d2).unwrap()));
}

#[test]
fn a_file_without_use_has_no_record() {
    let db = build(&body(
        "PINS 1 ;\n - a + NET n + DIRECTION INPUT ;\nEND PINS\nNETS 1 ;\n - n ( PIN a ) ;\nEND NETS\n",
    ));
    assert!(record(&design(&db)).is_none());
}

#[test]
fn the_live_clock_record_decides_what_is_a_clock() {
    let db = build(&source());
    let d = design(&db);
    let (clock, scan, none) = (net(&d, "n_clock"), net(&d, "n_scan"), net(&d, "n_none"));
    // No record of a clock tree: the file's CLOCK stays.
    let out = text(&d, None);
    assert!(net_line(&out, "n_clock").ends_with(" + USE CLOCK ;"));
    // A record without the net: the file's CLOCK is a SIGNAL, the other uses stay.
    let out = text(&d, Some(&[]));
    assert!(net_line(&out, "n_clock").ends_with(" + USE SIGNAL ;"));
    assert!(net_line(&out, "n_scan").ends_with(" + USE SCAN ;"));
    assert_eq!(net_line(&out, "n_none"), " - n_none ( PIN p_none ) ;");
    // A record with other nets: they are CLOCK whatever the file said.
    let out = text(&d, Some(&[scan, none]));
    assert!(net_line(&out, "n_clock").ends_with(" + USE SIGNAL ;"));
    assert_eq!(
        net_line(&out, "n_scan"),
        " - n_scan ( PIN p_scan ) + USE CLOCK ;"
    );
    assert_eq!(
        net_line(&out, "n_none"),
        " - n_none ( PIN p_none ) + USE CLOCK ;"
    );
    // The record keeps the net it names.
    let out = text(&d, Some(&[clock]));
    assert!(net_line(&out, "n_clock").ends_with(" + USE CLOCK ;"));
    // A pin keeps its own use, the record is about nets.
    assert!(pin_line(&out, "p_clock").ends_with(" + USE CLOCK ;"));
    assert!(pin_line(&text(&d, Some(&[])), "p_clock").ends_with(" + USE CLOCK ;"));
}

#[test]
fn a_removed_net_leaves_no_row_in_the_text_and_no_panic() {
    let mut db = build(&source());
    let d = design(&db);
    let gone = net(&d, "n_scan");
    let port = port(&d, "p_scan");
    let mut txn = db.begin();
    txn.connect_port(port, Some(net(&d, "n_none"))).unwrap();
    txn.delete_nets(&[gone]).unwrap();
    let _ = txn.commit("delete");
    let d = design(&db);
    // The stale row stays in the record and is not written.
    assert_eq!(record(&d).unwrap().net(gone), Some(UseClass::Scan));
    let out = text(&d, None);
    assert!(!out.contains("n_scan"), "{out}");
    // A compaction renumbers the rows and drops the stale one.
    db.compact().unwrap();
    let d = design(&db);
    assert_eq!(record(&d).unwrap().counts(), (7, 8));
    let out = text(&d, None);
    assert!(
        net_line(&out, "n_tieoff").ends_with(" + USE TIEOFF ;"),
        "{out}"
    );
    assert!(net_line(&out, "n_clock").ends_with(" + USE CLOCK ;"));
    assert_eq!(
        net_line(&out, "n_none"),
        " - n_none ( PIN p_scan ) ( PIN p_none ) ;"
    );
}

#[test]
fn a_net_made_after_the_read_has_no_use() {
    let mut db = build(&source());
    let d = design(&db);
    let top = d.top.unwrap();
    let port = port(&d, "p_clock");
    let old = net(&d, "n_clock");
    let mut txn = db.begin();
    let split = txn.add_net(ROOT_SCOPE, "n_clock_split", top).unwrap();
    txn.connect_port(port, Some(split)).unwrap();
    let _ = txn.commit("split");
    let d = design(&db);
    let split = net(&d, "n_clock_split");
    assert_eq!(record(&d).unwrap().net(split), None);
    assert_eq!(record(&d).unwrap().net(old), Some(UseClass::Clock));
    let out = text(&d, None);
    assert_eq!(
        net_line(&out, "n_clock_split"),
        " - n_clock_split ( PIN p_clock ) ;"
    );
    // The record of the clock tree names the new net.
    let out = text(&d, Some(&[split]));
    assert_eq!(
        net_line(&out, "n_clock_split"),
        " - n_clock_split ( PIN p_clock ) + USE CLOCK ;"
    );
    assert!(net_line(&out, "n_clock").ends_with(" + USE SIGNAL ;"));
}

#[test]
fn a_read_without_use_removes_the_record_that_the_design_had() {
    let old = design(&build(&source())).extensions.get("def_use").cloned();
    let old = old.expect("a record");
    let mut db = db_with_libs();
    let mut txn = db.begin();
    txn.set_extension(old).unwrap();
    let src = body(
        "PINS 1 ;\n - a + NET n DIRECTION INPUT ;\nEND PINS\nNETS 1 ;\n - n ( PIN a ) ;\nEND NETS\n",
    )
    .replace("NET n DIRECTION", "NET n + DIRECTION");
    load(&mut parse(&src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("def");
    assert!(record(&design(&db)).is_none());
}
