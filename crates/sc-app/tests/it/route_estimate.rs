//! `route.estimate` on the 20-cell sky130 DEF: the pin layer note, the wirelength against the
//! half-perimeter, the map file, coarsening, the layer errors and the thread count.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test code")]

use sc_api::knob::{KnobValue, Knobs as _};
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn placed(dir: &std::path::Path) -> sc_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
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
    let _ = dir;
    ctx
}

fn estimate(ctx: &mut sc_kernel::Ctx, p: Value) -> Result<Value, sc_api::diag::Diagnostic> {
    run(&standard(), "route.estimate", ctx, p)
}

#[test]
fn the_estimate_routes_every_net_and_reports_its_layers() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let hpwl = run(
        &standard(),
        "place.check",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let map = dir.path().join("map.tsv");
    let out = estimate(
        &mut ctx,
        json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3",
               "map_out": map.display().to_string()}),
    )
    .unwrap();
    let layers = out["layers"].as_array().unwrap();
    let names: Vec<&str> = layers.iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["met1", "met2", "met3"]);
    assert_eq!(layers[1]["direction"], "vertical");
    // A Steiner tree is at least as long as the half-perimeter of its net; the wire of the
    // layers is the tree length, the demand the part of it that crosses grid cells.
    let wl = out["wirelength_um"].as_f64().unwrap();
    let sum: f64 = layers
        .iter()
        .map(|l| l["wirelength_um"].as_f64().unwrap())
        .sum();
    assert!((wl - sum).abs() < 1e-9, "{wl} {sum}");
    let hp = hpwl["hpwl_um"].as_f64().unwrap();
    assert!(wl >= hp - 1e-9 && wl < 2.0 * hp, "{wl} against {hp}");
    assert!(out["demand_um"].as_f64().unwrap() <= wl);
    assert!(out["vias"].as_u64().unwrap() > 0);
    assert!(out["nets_routed"].as_u64().unwrap() > 0);
    // The pins sit on `li1`, one layer under `met1`.
    let (diags, metrics) = ctx.env.events.take_sorted();
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    assert!(codes.contains(&"RTE0007"), "{codes:?}");
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "RTE0007")
        .unwrap();
    assert!(note.2.message.contains("`li1`"), "{}", note.2.message);
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"route.estimate.wirelength_um"), "{names:?}");
    assert!(names.contains(&"route.estimate.top_0_5"), "{names:?}");
    // The map: one line per grid cell, the demand of the layers summing to the demand column.
    let text = std::fs::read_to_string(&map).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let cells = out["columns"].as_u64().unwrap() * out["rows"].as_u64().unwrap();
    assert_eq!(lines.len() as u64, cells + 2);
    assert_eq!(
        lines[1],
        "column\trow\tx\ty\tdemand\tcapacity\tmet1\tmet2\tmet3\tmet1.demand\tmet2.demand\tmet3.demand"
    );
    let mut total = 0_i64;
    for l in &lines[2..] {
        let w: Vec<i64> = l.split('\t').map(|v| v.parse().unwrap()).collect();
        assert_eq!(w[4], w[9] + w[10] + w[11], "{l}");
        total += w[4];
    }
    let dbu = 1000.0;
    #[allow(clippy::cast_precision_loss, reason = "a length")]
    let total_um = total as f64 / dbu;
    assert!((total_um - out["demand_um"].as_f64().unwrap()).abs() < 1e-6);
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn coarsening_merges_grid_cells() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let p = json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3"});
    let fine = estimate(&mut ctx, p.clone()).unwrap();
    ctx.env
        .knobs
        .insert("route.estimate.coarsen".into(), KnobValue::Int(3));
    let coarse = estimate(&mut ctx, p).unwrap();
    let up = |v: &Value| v.as_u64().unwrap().div_ceil(3);
    assert_eq!(coarse["columns"].as_u64().unwrap(), up(&fine["columns"]));
    assert_eq!(coarse["rows"].as_u64().unwrap(), up(&fine["rows"]));
    assert_eq!(coarse["gcell_dbu"], 6000);
    // The trees do not change with the grid.
    let wl = |v: &Value| v["wirelength_um"].as_f64().unwrap();
    assert!((wl(&fine) - wl(&coarse)).abs() < 1e-9);
}

#[test]
fn layer_names_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let p = |lo: &str, hi: &str| json!({"tile_um": 2.0, "min_layer": lo, "max_layer": hi});
    let e = estimate(&mut ctx, p("met9", "met3")).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0011");
    // One layer cannot turn an L.
    let e = estimate(&mut ctx, p("met2", "met2")).unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0002");
    assert!(e.message.contains("no horizontal layer"), "{}", e.message);
}

/// The output and the map have the same bytes at 1 and 8 threads.
#[test]
fn the_estimate_does_not_depend_on_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let mut texts = Vec::new();
    for threads in [1, 8] {
        let mut ctx = placed(dir.path());
        let map = dir.path().join(format!("map{threads}.tsv"));
        let p = json!({"tile_um": 1.0, "min_layer": "met1", "max_layer": "met5",
                       "map_out": map.display().to_string()});
        let out = sc_kernel::run_at(threads, || estimate(&mut ctx, p.clone())).unwrap();
        texts.push((out.unwrap(), std::fs::read_to_string(&map).unwrap()));
    }
    assert_eq!(texts[0], texts[1]);
}
