//! The `scan` stage of `synthesize` through the registry: the flow from the test-ready mapping to a checked chain
//! (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use craft_bit::{BitIr, DffSpec, SetReset};
use craft_kernel::Ctx;
use sc_dft::ScanRecord;
use serde_json::{Value, json};

use crate::synth_check::{call, stage};
use crate::synth_map::{ctx, design, registry};

fn knob(c: &mut Ctx, name: &str, v: KnobValue) {
    c.env.knobs.insert(name.into(), v);
}

fn run(c: &mut Ctx, command: &str, params: Value) -> Result<Value, Diagnostic> {
    call(&registry(), c, command, params)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the params of a test call are a `json!` literal at every call site"
)]
fn insert(c: &mut Ctx, ports: Value) -> Result<Value, Diagnostic> {
    stage(
        &registry(),
        c,
        "scan",
        json!({ "scan": true, "scan_ports": ports }),
    )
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

fn mapped() -> Ctx {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    stage(&reg, &mut c, "map", json!({ "scan": true })).unwrap();
    c
}

#[test]
fn map_check_insert_check_is_clean() {
    let mut c = mapped();
    run(&mut c, "dft.check", json!({})).unwrap();
    let _ = notes(&mut c);
    let out = insert(&mut c, json!({})).unwrap();
    assert_eq!(out["scanned"], 1, "{out}");
    assert_eq!(out["chains"][0]["name"], "chain0");
    assert_eq!(out["chains"][0]["length"], 1);
    assert_eq!(out["chains"][0]["scan_in"], "scan_in_0");
    // The ports of the record, which the corpus flow reads for its constants.
    assert_eq!(out["scan_enable"], "scan_en");
    assert!(out["test_mode"].is_null(), "{out}");
    assert_eq!(
        out["ports_created"],
        json!(["scan_en", "scan_in_0", "scan_out_0"])
    );
    let got = notes(&mut c);
    let codes: Vec<&str> = got.iter().map(|n| n.0.as_str()).collect();
    assert!(codes.contains(&"DFT0024"), "{codes:?}");
    assert!(
        codes.contains(&"DFT0026") && codes.contains(&"DFT0027"),
        "{codes:?}"
    );
    assert!(ScanRecord::of(&c.db.snapshot().design).is_some());
    let chk = run(&mut c, "dft.check", json!({})).unwrap();
    assert_eq!(
        (chk["chains"].as_u64(), chk["chain_cells"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(chk["scannable"], 1);
}

#[test]
fn mix_clocks_is_an_error() {
    let mut c = mapped();
    knob(&mut c, "dft.mix", KnobValue::Str("clocks".into()));
    let epoch = c.db.snapshot().epoch;
    let e = insert(&mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0030");
    assert_eq!(
        e.message,
        "`dft.mix = clocks` is not offered: use `none` or `edges`"
    );
    assert_eq!(c.db.snapshot().epoch, epoch);
}

#[test]
fn named_ports_are_used_and_a_second_run_is_an_error() {
    let mut c = mapped();
    let out = insert(
        &mut c,
        json!({ "scan_enable": "se", "scan_in": ["si"], "scan_out": ["so"] }),
    )
    .unwrap();
    assert_eq!(out["ports_created"], json!(["se", "si", "so"]));
    assert_eq!(out["scan_enable"], "se");
    let e = insert(&mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0031");
    // The check takes the same names before the insertion: here the record holds them.
    run(&mut c, "dft.check", json!({ "scan_enable": "se" })).unwrap();
}

#[test]
fn the_check_names_the_port_it_misses() {
    let mut c = mapped();
    let _ = notes(&mut c);
    run(&mut c, "dft.check", json!({ "scan_enable": "se" })).unwrap();
    let got = notes(&mut c);
    let n = got
        .iter()
        .find(|n| n.0 == "DFT0019" && n.1.contains("`se`"))
        .unwrap();
    assert!(n.1.contains("scan enable port `se`"), "{}", n.1);
}

/// `q <= d` on `clk` with the asynchronous reset `rst` from a top port.
fn with_reset() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let rst = ir.add_input(m, "rst", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: Some((rst, SetReset::Reset)),
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir
}

#[test]
fn a_held_reset_port_is_listed_with_its_values() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(with_reset()));
    stage(&reg, &mut c, "map", json!({ "scan": true })).unwrap();
    let out = insert(&mut c, json!({})).unwrap();
    assert_eq!(out["held_ports"], 1, "{out}");
    assert_eq!(
        out["held"],
        json!([{"port": "rst", "shift": false, "functional": null}]),
        "{out}"
    );
    // Without a held port the list is empty.
    let mut c = mapped();
    let out = insert(&mut c, json!({})).unwrap();
    assert_eq!(out["held"], json!([]), "{out}");
}
