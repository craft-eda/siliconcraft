//! `io.write_sdc`: the written file reads back to the constraints that were read.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn strip(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.remove("at");
            m.remove("file");
            m.values_mut().for_each(strip);
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        _ => {}
    }
}

fn plain(ctx: &mut craft_kernel::Ctx) -> Value {
    let snap = ctx.db.snapshot();
    let mut v = serde_json::to_value(&snap.design.constraints.cmds).unwrap();
    strip(&mut v);
    v
}

fn read(sdc: &str) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    ctx
}

#[test]
fn the_written_file_reads_back_to_the_same_constraints() {
    let dir = tempfile::tempdir().unwrap();
    let src = format!("{}/help/data/flat.sdc", crate::manifest_dir());
    let mut a = read(&src);
    let out = dir.path().join("out.sdc");
    let reg = standard();
    let written = run(
        &reg,
        "io.write_sdc",
        &mut a,
        json!({"path": out.display().to_string()}),
    )
    .unwrap();
    assert_eq!(written["mode"], "default");
    assert_eq!(written["commands"], 6);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("create_clock -name clk -period 1 -waveform {0 0.5} [get_ports {clk}]"),
        "{text}"
    );
    let mut b = read(&out.display().to_string());
    assert_eq!(plain(&mut a), plain(&mut b));
}

#[test]
fn an_unknown_mode_is_app1442() {
    let dir = tempfile::tempdir().unwrap();
    let src = format!("{}/help/data/flat.sdc", crate::manifest_dir());
    let mut a = read(&src);
    let out = dir.path().join("out.sdc");
    let err = run(
        &standard(),
        "io.write_sdc",
        &mut a,
        json!({"path": out.display().to_string(), "mode": "fast"}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "APP1442");
    assert!(err.message.contains("`fast`") && err.message.contains("default"));
    assert!(!out.exists());
}
