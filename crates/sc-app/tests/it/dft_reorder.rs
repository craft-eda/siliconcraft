//! `dft.reorder`, `dft.report` and the scan chains of `io.write_def` on the 20-cell sky130 DEF
//! (needs `SC_SKY130_HD`). The chain is made by hand through the four flops of the file.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use sc_core::id::{InstId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_dft::{Chain, ChainCell, DomainKey, Edge, ModeValues, ScanEnd, ScanRecord, TestPorts};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn session() -> Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for k in reg.knobs() {
        ctx.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": format!("{}/../sc-io/testdata/def/sky130_flat.def", crate::manifest_dir())}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn go(c: &mut Ctx, cmd: &str) -> Result<Value, Diagnostic> {
    run(&standard(), cmd, c, json!({}))
}

fn notes(c: &mut Ctx) -> Vec<(String, String)> {
    c.env
        .events
        .take_sorted()
        .0
        .iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

fn inst(d: &sc_db::Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

fn pin(d: &sc_db::Design, i: InstId, name: &str) -> PinId {
    d.pins_of(i)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == name)
        .unwrap()
}

fn port(d: &sc_db::Design, name: &str, bit: Option<&str>) -> PortId {
    let want = bit.map_or_else(|| name.to_owned(), |b| format!("{name}[{b}]"));
    PortId::new(
        (0..d.ports.len())
            .find(|&p| d.ports.is_alive(PortId::new(p)) && d.port_names(p).0 == want)
            .unwrap(),
    )
}

/// A chain `chain0` through the cells `order` (D to Q), from `d[0]` to `q[3]`; the cells in
/// `fixed` are fixed.
fn set_record(c: &mut Ctx, order: &[&str], fixed: &[&str]) {
    set_record_with_mux(c, order, fixed, &[]);
}

/// As [`set_record`]; the cells in `mux` have the buffer in front of their data pin (`b1` for
/// `f1`) standing for a scan multiplexer: their scan in pin is its `A`.
fn set_record_with_mux(c: &mut Ctx, order: &[&str], fixed: &[&str], mux: &[&str]) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let cells: Vec<ChainCell> = order
        .iter()
        .map(|n| {
            let i = inst(d, n);
            let si = if mux.contains(n) {
                pin(d, inst(d, &n.replace('f', "b")), "A")
            } else {
                pin(d, i, "D")
            };
            ChainCell {
                inst: i,
                si,
                so: pin(d, i, "Q"),
                inverted: false,
                fixed: fixed.contains(n),
            }
        })
        .collect();
    let rec = ScanRecord {
        ports: TestPorts {
            scan_enable: port(d, "d", Some("1")),
            gated: false,
            test_mode: None,
            held: vec![(
                port(d, "d", Some("2")),
                ModeValues {
                    functional: None,
                    shift: true,
                    capture: None,
                },
            )],
        },
        chains: vec![Chain {
            name: "chain0".into(),
            domain: DomainKey {
                clock: port(d, "clk", None),
                edge: Edge::Rising,
            },
            partition: "clk_rise".into(),
            scan_in: ScanEnd::Port(port(d, "d", Some("0"))),
            scan_out: ScanEnd::Port(port(d, "q", Some("3"))),
            cells,
        }],
        inserted: Vec::new(),
    };
    drop(snap);
    let mut t = c.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
}

fn order(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    ScanRecord::of(d).unwrap().chains[0]
        .cells
        .iter()
        .map(|x| d.name(*d.insts.name.get(x.inst.raw())).to_owned())
        .collect()
}

#[test]
fn reorder_shortens_the_scan_wires_of_a_placed_design() {
    let mut c = session();
    set_record(&mut c, &["f0", "f1", "f2", "f3"], &[]);
    let rep = go(&mut c, "dft.report").unwrap();
    assert_eq!(rep["chains"], 1);
    assert_eq!(rep["scan_flops"], 4);
    assert_eq!(rep["chain_len_max"], 4);
    let before = rep["scan_wl_um"].as_f64().unwrap();
    assert!(before > 0.0, "{rep}");
    let _ = notes(&mut c);
    let out = go(&mut c, "dft.reorder").unwrap();
    assert_eq!(out["ran"], true);
    assert_eq!(out["scan_wl_before_um"].as_f64().unwrap(), before, "{out}");
    let after = out["scan_wl_after_um"].as_f64().unwrap();
    assert!(after < before, "{out}");
    assert!(out["links_rewired"].as_u64().unwrap() > 0, "{out}");
    assert_ne!(order(&c), ["f0", "f1", "f2", "f3"]);
    // The report after agrees with the result of the command.
    let rep2 = go(&mut c, "dft.report").unwrap();
    assert_eq!(rep2["scan_wl_um"].as_f64().unwrap(), after, "{rep2}");
    assert_eq!(rep2["chain_list"][0]["length"], 4);
    // A second run finds nothing shorter.
    let again = go(&mut c, "dft.reorder").unwrap();
    assert_eq!(
        again["scan_wl_before_um"], again["scan_wl_after_um"],
        "{again}"
    );
    assert_eq!(again["links_rewired"], 0);
}

#[test]
fn reorder_off_changes_nothing_and_reports_the_wirelength() {
    let mut c = session();
    set_record(&mut c, &["f0", "f1", "f2", "f3"], &[]);
    c.env
        .knobs
        .insert("dft.reorder".into(), KnobValue::Bool(false));
    let epoch = c.db.snapshot().epoch;
    let out = go(&mut c, "dft.reorder").unwrap();
    assert_eq!(out["ran"], false);
    assert_eq!(out["scan_wl_before_um"], out["scan_wl_after_um"]);
    assert!(out["scan_wl_before_um"].as_f64().unwrap() > 0.0);
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert_eq!(order(&c), ["f0", "f1", "f2", "f3"]);
    let n: Vec<_> = notes(&mut c)
        .into_iter()
        .filter(|n| n.0 == "DFT0053")
        .collect();
    assert_eq!(
        n,
        [(
            "DFT0053".to_owned(),
            "`dft.reorder` is off: the chains stay as they are".to_owned()
        )]
    );
}

#[test]
fn a_design_without_a_record_has_no_reorder_and_no_report() {
    let mut c = session();
    for cmd in ["dft.reorder", "dft.report"] {
        let e = go(&mut c, cmd).unwrap_err();
        assert_eq!(e.code().as_str(), "DFT0050");
        assert_eq!(
            e.message,
            "the design has no scan record: run `dft.insert` first"
        );
    }
}

fn def_text(c: &mut Ctx, name: &str) -> (String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join(name).display().to_string();
    run(
        &standard(),
        "io.write_def",
        c,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap();
    (std::fs::read_to_string(out).unwrap(), dir)
}

#[test]
fn scan_def_written_from_the_record_reads_back_to_the_same_chains() {
    let mut c = session();
    let (plain, _d) = def_text(&mut c, "plain.def");
    assert!(!plain.contains("SCANCHAINS"));
    set_record(&mut c, &["f0", "f1", "f2", "f3"], &["f2"]);
    let (text, _d2) = def_text(&mut c, "scan.def");
    let (def, _) = sc_io::def::read(text.as_bytes(), "scan.def").unwrap();
    let chains = def.scan_chains.unwrap().chains;
    // The fixed cell is a DEF chain of its own: three chains.
    assert_eq!(
        chains.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
        ["chain0_0", "chain0_1", "chain0_2"]
    );
    let comps: Vec<Vec<&str>> = chains
        .iter()
        .map(|x| x.floating.iter().map(|i| i.comp.as_str()).collect())
        .collect();
    assert_eq!(comps, [vec!["f0", "f1"], vec!["f2"], vec!["f3"]]);
    for (k, ch) in chains.iter().enumerate() {
        // The fixed cell has a partition of its own.
        let part = if k == 1 { "clk_rise_fixed" } else { "clk_rise" };
        assert_eq!(ch.partition, Some((part.to_owned(), Some(4))));
        assert_eq!(
            ch.common,
            Some((Some("D".to_owned()), Some("Q".to_owned())))
        );
        assert!(ch.ordered.is_empty());
    }
    assert_eq!(chains[0].start, ("PIN".to_owned(), Some("d[0]".to_owned())));
    assert_eq!(chains[0].stop, ("f2".to_owned(), Some("D".to_owned())));
    assert_eq!(chains[1].start, ("f1".to_owned(), Some("Q".to_owned())));
    assert_eq!(chains[1].stop, ("f3".to_owned(), Some("D".to_owned())));
    assert_eq!(chains[2].start, ("f2".to_owned(), Some("Q".to_owned())));
    assert_eq!(chains[2].stop, ("PIN".to_owned(), Some("q[3]".to_owned())));
    // Without the section the file is the one a design with no record gets.
    let start = text.find("SCANCHAINS").unwrap();
    let mut end = text.find("END SCANCHAINS\n").unwrap() + "END SCANCHAINS\n".len();
    // The sections are separated by one empty line.
    if text[end..].starts_with('\n') {
        end += 1;
    }
    assert_eq!(format!("{}{}", &text[..start], &text[end..]), plain);
}

/// Every component and pin that the `SCANCHAINS` of `def` name exists in the design.
fn check_names(d: &sc_db::Design, chains: &[sc_io::def::DefScanChain]) {
    let comp_pins = |comp: &str| -> Vec<String> {
        let i = inst(d, comp);
        d.pins_of(i)
            .into_iter()
            .map(|p| d.name(*d.pins.port.get(p.raw())).to_owned())
            .collect()
    };
    let has_pin = |comp: &str, pin: &str| comp_pins(comp).iter().any(|p| p == pin);
    for ch in chains {
        let common = ch.common.clone().unwrap_or((None, None));
        let mut ends = vec![&ch.start, &ch.stop];
        ends.retain(|e| e.0 != "PIN");
        for (comp, pin) in ends {
            assert!(has_pin(comp, pin.as_ref().unwrap()), "{comp} {pin:?}");
        }
        for it in ch.floating.iter().chain(ch.ordered.iter().flatten()) {
            for p in [
                it.in_pin.as_ref().or(common.0.as_ref()),
                it.out_pin.as_ref().or(common.1.as_ref()),
            ] {
                assert!(has_pin(&it.comp, p.unwrap()), "{} {p:?}", it.comp);
            }
        }
    }
}

#[test]
fn scan_def_names_only_pins_of_the_component() {
    let mut c = session();
    set_record_with_mux(&mut c, &["f0", "f1", "f2", "f3"], &[], &["f1"]);
    let (text, _d) = def_text(&mut c, "mux.def");
    let (def, _) = sc_io::def::read(text.as_bytes(), "mux.def").unwrap();
    let chains = def.scan_chains.unwrap().chains;
    let snap = c.db.snapshot();
    check_names(&snap.design, &chains);
    assert_eq!(chains.len(), 1, "{text}");
    let ch = &chains[0];
    // The plain cells float with their own pins, the pair is an ordered list: the multiplexer,
    // then the flop.
    assert_eq!(
        ch.floating
            .iter()
            .map(|i| i.comp.as_str())
            .collect::<Vec<_>>(),
        ["f0", "f2", "f3"]
    );
    let item = |comp: &str, i: &str, o: &str| sc_io::def::ScanItem {
        comp: comp.to_owned(),
        in_pin: Some(i.to_owned()),
        out_pin: Some(o.to_owned()),
        bits: None,
    };
    assert_eq!(
        ch.ordered,
        [vec![item("b1", "A", "X"), item("f1", "D", "Q")]]
    );
    // The round trip reads back and writes the same text.
    assert!(text.contains("b1 ( IN A ) ( OUT X )"), "{text}");
    assert!(text.contains("f1 ( IN D ) ( OUT Q )"), "{text}");
}

#[test]
fn a_multiplexer_that_does_not_drive_its_cell_is_dft0059() {
    let mut c = session();
    // `b2` drives `f2`, not `f1`.
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let (f1, b2) = (inst(d, "f1"), inst(d, "b2"));
        let rec = ScanRecord {
            ports: TestPorts {
                scan_enable: port(d, "d", Some("1")),
                gated: false,
                test_mode: None,
                held: Vec::new(),
            },
            chains: vec![Chain {
                name: "chain0".into(),
                domain: DomainKey {
                    clock: port(d, "clk", None),
                    edge: Edge::Rising,
                },
                partition: "clk_rise".into(),
                scan_in: ScanEnd::Port(port(d, "d", Some("0"))),
                scan_out: ScanEnd::Port(port(d, "q", Some("3"))),
                cells: vec![ChainCell {
                    inst: f1,
                    si: pin(d, b2, "A"),
                    so: pin(d, f1, "Q"),
                    inverted: false,
                    fixed: false,
                }],
            }],
            inserted: Vec::new(),
        };
        drop(snap);
        let mut t = c.db.begin();
        t.set_extension(Arc::new(rec)).unwrap();
        let _ = t.commit("record");
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("x.def").display().to_string();
    let e = run(
        &standard(),
        "io.write_def",
        &mut c,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0059");
    assert_eq!(
        e.message,
        "chain `chain0` position 0: the multiplexer of the cell does not drive the cell; run `dft.check`"
    );
}

#[test]
fn report_counts_the_cells_it_leaves_out_of_the_wirelength() {
    let mut c = session();
    set_record(&mut c, &["f0", "f1", "f2", "f3"], &[]);
    let _ = notes(&mut c);
    let rep = go(&mut c, "dft.report").unwrap();
    assert_eq!(rep["scan_wl_left_out_cells"], 0);
    assert_eq!(rep["unscanned_classes"], serde_json::json!({}), "{rep}");
    assert!(notes(&mut c).iter().all(|n| n.0 != "DFT0058"));
    // An unplaced cell: the wirelength is left out for the report, and the report says so.
    let f2 = inst(&c.db.snapshot().design, "f2");
    {
        let mut t = c.db.begin();
        t.place(
            f2,
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Orient::N,
            sc_db::PlaceStatus::Unplaced,
        )
        .unwrap();
        let _ = t.commit("unplace");
    }
    let rep = go(&mut c, "dft.report").unwrap();
    assert!(rep["scan_wl_um"].is_null(), "{rep}");
    assert_eq!(rep["scan_wl_left_out_cells"], 4);
    let n: Vec<_> = notes(&mut c)
        .into_iter()
        .filter(|n| n.0 == "DFT0058")
        .collect();
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(
        n[0].1.starts_with(
            "the scan wirelength of 4 chain cells is left out of the report (DFT0052: "
        ),
        "{}",
        n[0].1
    );
}
