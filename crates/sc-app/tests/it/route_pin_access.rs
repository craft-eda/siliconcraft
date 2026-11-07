//! `route.pin_access` on the 20-cell sky130 DEF: the counts, the report and data files, that it
//! changes nothing, the selection knob and the thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::KnobValue;
use sc_api::knob::Knobs as _;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn placed(selection: &str) -> sc_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RoutePinAccessKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.knobs.insert(
        "route.pin_access.selection".to_owned(),
        KnobValue::Str(selection.to_owned()),
    );
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def =
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def");
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn access(ctx: &mut sc_kernel::Ctx, params: Value) -> Value {
    run(&standard(), "route.pin_access", ctx, params).unwrap()
}

#[test]
fn every_pin_of_the_placed_cells_has_a_point_and_nothing_changes() {
    let mut ctx = placed("sat");
    let before = ctx.db.snapshot().epoch;
    let out = access(&mut ctx, json!({"min_layer": "met1", "max_layer": "met5"}));
    assert_eq!(out["pins_without_access"], json!(0), "{out}");
    assert_eq!(out["conflicts"], json!(0), "{out}");
    assert_eq!(out["blocked"], json!(0), "{out}");
    assert!(out["pins"].as_u64().unwrap() > 20, "{out}");
    assert!(out["unique_instances"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        out["pins_with_net"].as_u64().unwrap() <= out["pins"].as_u64().unwrap(),
        "{out}"
    );
    assert_eq!(ctx.db.snapshot().epoch, before);
}

#[test]
fn a_layer_that_is_not_a_routing_layer_is_refused() {
    let mut ctx = placed("sat");
    let e = run(
        &standard(),
        "route.pin_access",
        &mut ctx,
        json!({"min_layer": "mcon", "max_layer": "met5"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0011", "{}", e.message);
}

#[test]
fn the_report_and_the_data_name_the_same_points() {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("access.tsv");
    let data = dir.path().join("access.bin");
    let mut ctx = placed("sat");
    let out = access(
        &mut ctx,
        json!({
            "min_layer": "met1",
            "max_layer": "met5",
            "report_out": report.display().to_string(),
            "access_out": data.display().to_string(),
        }),
    );
    let text = std::fs::read_to_string(&report).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "instance\tmaster\tpin\tnet\tx\ty\tlayer\tvia\tt0\tt1\treason"
    );
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len() as u64, out["pins"].as_u64().unwrap());
    let with_net = rows.iter().filter(|r| r[3] == "1").count() as u64;
    assert!(with_net >= out["pins_with_net"].as_u64().unwrap());
    // Every pin has a point on li1 reached by the via to met1, or an I/O pin on a higher layer.
    assert!(rows.iter().all(|r| !r[4].is_empty()), "{text}");
    let cell_pin = rows.iter().find(|r| r[6] == "li1").unwrap();
    assert!(cell_pin[7].starts_with("L1M1"), "{cell_pin:?}");
    let d = sc_route::access::AccessData::decode(&std::fs::read(&data).unwrap()).unwrap();
    assert_eq!(
        d.uniques.len() as u64,
        out["unique_instances"].as_u64().unwrap()
    );
    assert!(d.chosen(0, 0).is_some() || d.choice.iter().any(|&c| c != u16::MAX));
}

#[test]
fn the_selection_knob_changes_the_method_and_both_are_clean() {
    let mut sat = placed("sat");
    let a = access(&mut sat, json!({"min_layer": "met1", "max_layer": "met5"}));
    let mut dp = placed("dp");
    let b = access(&mut dp, json!({"min_layer": "met1", "max_layer": "met5"}));
    assert_eq!(a["patterns"], json!(0), "SAT makes no patterns");
    assert!(b["patterns"].as_u64().unwrap() > 0, "{b}");
    assert_eq!(a["pins"], b["pins"]);
    assert_eq!(b["conflicts"], json!(0), "{b}");
}

#[test]
fn the_data_are_the_same_at_any_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let once = |t: usize| {
        let data = dir.path().join(format!("access{t}.bin"));
        let mut ctx = placed("sat");
        let out = sc_kernel::run_at(t, || {
            access(
                &mut ctx,
                json!({
                    "min_layer": "met1",
                    "max_layer": "met5",
                    "access_out": data.display().to_string(),
                }),
            )
        });
        (out, std::fs::read(&data).unwrap())
    };
    let base = once(1);
    for t in [2, 8] {
        assert!(once(t) == base, "{t} threads");
    }
}

#[test]
fn asking_for_the_times_writes_a_file_and_changes_no_result() {
    let dir = tempfile::tempdir().unwrap();
    let times = dir.path().join("times.tsv");
    let mut ctx = placed("sat");
    let a = access(&mut ctx, json!({"min_layer": "met1", "max_layer": "met5"}));
    let b = access(
        &mut ctx,
        json!({
            "min_layer": "met1",
            "max_layer": "met5",
            "times_out": times.display().to_string(),
        }),
    );
    assert_eq!(a, b);
    let text = std::fs::read_to_string(&times).unwrap();
    assert!(
        text.starts_with("phase\twall_ms\tbusy_ms\tone_ms\n"),
        "{text}"
    );
    for phase in ["unique", "points", "tables", "select"] {
        assert!(text.contains(&format!("{phase}\t")), "{phase}: {text}");
    }
}
