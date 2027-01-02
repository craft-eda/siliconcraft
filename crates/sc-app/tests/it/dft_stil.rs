//! `io.write_stil` through the registry (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::synth_check::{call, stage};
use crate::synth_map::{ctx, design, registry};

fn knob(c: &mut Ctx, name: &str, v: KnobValue) {
    c.env.knobs.insert(name.into(), v);
}

fn run(c: &mut Ctx, command: &str, params: Value) -> Result<Value, Diagnostic> {
    call(&registry(), c, command, params)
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

fn out_path(dir: &tempfile::TempDir) -> String {
    dir.path().join("p.stil").display().to_string()
}

#[test]
fn a_default_test_period_is_a_note() {
    let mut c = mapped();
    stage(&registry(), &mut c, "scan", json!({ "scan": true })).unwrap();
    let _ = notes(&mut c);
    let dir = tempfile::tempdir().unwrap();
    let out = run(&mut c, "io.write_stil", json!({ "out": out_path(&dir) })).unwrap();
    assert_eq!(out["period_ps"], 100_000);
    assert_eq!(out["chains"], 1);
    let n: Vec<_> = notes(&mut c)
        .into_iter()
        .filter(|n| n.0 == "DFT0049")
        .collect();
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(
        n[0].1,
        "`dft.test_period_ns` is not given: the test period is the default, 100 ns"
    );
    let text = std::fs::read_to_string(out_path(&dir)).unwrap();
    assert!(text.starts_with("STIL 1.0 { Design 2005; }\n"), "{text}");
    assert!(text.contains("Period '100ns';"), "{text}");
    assert!(text.contains("ScanLength 1;"), "{text}");
    assert_eq!(out["bytes"], text.len());
}

#[test]
fn a_given_test_period_is_used_without_a_note() {
    let mut c = mapped();
    stage(&registry(), &mut c, "scan", json!({ "scan": true })).unwrap();
    let _ = notes(&mut c);
    knob(&mut c, "dft.test_period_ns", KnobValue::Float(12.5));
    c.env.knobs.mark_given("dft.test_period_ns");
    let dir = tempfile::tempdir().unwrap();
    let out = run(&mut c, "io.write_stil", json!({ "out": out_path(&dir) })).unwrap();
    assert_eq!(out["period_ps"], 12_500);
    assert!(notes(&mut c).iter().all(|n| n.0 != "DFT0049"));
    let text = std::fs::read_to_string(out_path(&dir)).unwrap();
    assert!(text.contains("Period '12500ps';"), "{text}");
}

#[test]
fn a_design_without_a_record_has_no_protocol() {
    let mut c = mapped();
    let dir = tempfile::tempdir().unwrap();
    let e = run(&mut c, "io.write_stil", json!({ "out": out_path(&dir) })).unwrap_err();
    assert_eq!(e.code().as_str(), "DFT0050");
    assert_eq!(
        e.message,
        "the design has no scan record: run `synthesize` with `scan` first"
    );
    assert!(!dir.path().join("p.stil").exists());
}
