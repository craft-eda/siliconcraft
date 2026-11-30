//! `dft.check`: the rule check after the test-ready mapping, and the chain record (needs
//! `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common::RunId as _;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use sc_core::id::{InstId, PortId};
use sc_dft::{Chain, ChainCell, DomainKey, Edge, ScanEnd, ScanRecord, TestPorts};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::synth_map::{ctx, design, registry};

fn knob(c: &mut Ctx, name: &str, v: KnobValue) {
    c.env.knobs.insert(name.into(), v);
}

fn run(c: &mut Ctx, command: &str) -> Result<Value, Diagnostic> {
    registry().run_id(command, c, json!({}))
}

fn codes(c: &mut Ctx) -> Vec<String> {
    c.env
        .events
        .take_sorted()
        .0
        .iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

fn mapped(scan: bool, exclude: &[&str]) -> Ctx {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    knob(&mut c, "dft.scan", KnobValue::Bool(scan));
    knob(
        &mut c,
        "dft.exclude",
        KnobValue::List(exclude.iter().map(|s| (*s).to_owned()).collect()),
    );
    run(&mut c, "synth.map").unwrap();
    c
}

fn port(c: &Ctx, name: &str) -> PortId {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let top = d.top.unwrap();
    PortId::new(
        d.module_ports(top)
            .into_iter()
            .find(|&p| d.port_names(p).0 == name)
            .unwrap(),
    )
}

fn flop(c: &Ctx) -> (InstId, sc_core::id::PinId, sc_core::id::PinId) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let inst = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| {
            d.insts.is_alive(i)
                && matches!(*d.insts.master.get(i.raw()), sc_db::MasterRef::LibCell(m) if libs.master(m).seq.is_some())
        })
        .unwrap();
    let pin = |n: &str| {
        d.pins_of(inst)
            .into_iter()
            .find(|&p| c.db.name(*d.pins.port.get(p.raw())) == n)
            .unwrap()
    };
    (inst, pin("D"), pin("Q"))
}

#[test]
fn a_scan_mapped_flop_is_scannable_and_the_missing_test_ports_are_notes() {
    let mut c = mapped(true, &[]);
    let _ = codes(&mut c);
    let out = run(&mut c, "dft.check").unwrap();
    assert_eq!(out["scannable"], 1, "{out}");
    assert_eq!(out["flops"], 1);
    assert_eq!(out["unscanned"], json!([]));
    assert_eq!(out["gates"]["total"], 0);
    assert_eq!(out["chains"], 0);
    let got = codes(&mut c);
    assert_eq!(got.iter().filter(|c| *c == "DFT0019").count(), 2, "{got:?}");
}

#[test]
fn a_flop_left_out_by_the_user_is_counted_with_its_class() {
    let mut c = mapped(true, &["*"]);
    let _ = codes(&mut c);
    let out = run(&mut c, "dft.check").unwrap();
    assert_eq!(out["scannable"], 0, "{out}");
    assert_eq!(out["flops"], 1);
    assert_eq!(out["unscanned"][0]["class"], "excluded_by_user");
    assert_eq!(out["unscanned"][0]["count"], 1);
    assert_eq!(out["unscanned"][0]["first"].as_array().unwrap().len(), 1);
    assert!(codes(&mut c).contains(&"DFT0011".to_owned()));
}

#[test]
fn a_bad_exclude_pattern_is_the_error_of_the_mapping() {
    let mut c = mapped(true, &[]);
    knob(&mut c, "dft.exclude", KnobValue::List(vec!["\\".into()]));
    let err = run(&mut c, "dft.check").unwrap_err();
    assert_eq!(err.code().as_str(), "SYN1305");
}

#[test]
fn a_deleted_chain_cell_fails_the_next_check() {
    let mut c = mapped(true, &[]);
    let (inst, si, so) = flop(&c);
    let rec = ScanRecord {
        ports: TestPorts {
            scan_enable: port(&c, "a"),
            gated: false,
            test_mode: None,
            held: Vec::new(),
        },
        chains: vec![Chain {
            name: "chain0".into(),
            domain: DomainKey {
                clock: port(&c, "clk"),
                edge: Edge::Rising,
            },
            partition: "p0".into(),
            scan_in: ScanEnd::Port(port(&c, "b")),
            scan_out: ScanEnd::Port(port(&c, "q")),
            cells: vec![ChainCell {
                inst,
                si,
                so,
                inverted: false,
                fixed: false,
            }],
        }],
        inserted: Vec::new(),
    };
    let mut t = c.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
    let out = run(&mut c, "dft.check").unwrap();
    assert_eq!(
        (out["chains"].as_u64(), out["chain_cells"].as_u64()),
        (Some(1), Some(1)),
        "{out}"
    );
    let name = {
        let snap = c.db.snapshot();
        c.db.name(*snap.design.insts.name.get(inst.raw()))
            .to_owned()
    };
    let mut t = c.db.begin();
    t.delete_inst(inst).unwrap();
    let _ = t.commit("delete");
    let err = run(&mut c, "dft.check").unwrap_err();
    assert_eq!(err.code().as_str(), "DFT0001");
    assert_eq!(
        err.message,
        format!(
            "chain `chain0`: the cell was deleted at 1 position (counted from 0): 0 (`{name}`)"
        )
    );
}
