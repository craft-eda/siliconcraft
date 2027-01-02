//! `route.global` and `io.write_guides` on the 20-cell sky130 DEF: the stored route, the
//! iterations, undo, the guide file and the thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::Knobs as _;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

pub(crate) fn placed() -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs()
        .into_iter()
        .chain(sc_route::RouteGlobalKnobs::defs())
        .chain(sc_route::RouteMazeKnobs::defs())
    {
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
    ctx
}

/// Small grid cells on two layers, so the 20 cells congest it.
pub(crate) fn params() -> Value {
    json!({"tile_um": 0.7, "min_layer": "met1", "max_layer": "met2"})
}

#[test]
fn global_routing_stores_its_routes_and_writes_guides() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed();
    let epoch = ctx.db.snapshot().epoch;
    let out = run(&standard(), "route.global", &mut ctx, params()).unwrap();
    let its = out["iterations"].as_array().unwrap();
    let ov = |v: &Value| v["overflow_um"].as_f64().unwrap();
    // The estimate overflows; the kept state has less or none.
    assert!(ov(&its[0]) > 0.0, "{its:?}");
    let kept = usize::try_from(out["kept_iteration"].as_u64().unwrap()).unwrap();
    assert!(ov(&its[kept]) < ov(&its[0]), "{its:?}");
    assert!((ov(&its[kept]) - out["overflow_um"].as_f64().unwrap()).abs() < 1e-6);
    assert!(out["nets_maze"].as_u64().unwrap() > 0);
    // The via levels of the layers (maze routes among them) add up to the total.
    let layers = out["layers"].as_array().unwrap();
    let by_layer: u64 = layers.iter().map(|l| l["vias"].as_u64().unwrap()).sum();
    assert_eq!(by_layer, out["vias"].as_u64().unwrap());
    assert!(layers[0]["vias"].as_u64().unwrap() > 0);
    let (diags, metrics) = ctx.env.events.take_sorted();
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    assert!(codes.contains(&"RTE0011"), "{codes:?}");
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    for n in [
        "route.global.wirelength_um",
        "route.global.iter.overflow_um",
        "route.global.maze_nets",
    ] {
        assert!(names.contains(&n), "{n}: {names:?}");
    }
    // One commit, which undo takes back.
    let snap = ctx.db.snapshot();
    assert_ne!(snap.epoch, epoch);
    assert!(
        snap.design.extensions.contains_key("groute"),
        "the design holds the global route"
    );
    // The guides: one block per stored net with two or more pins.
    let guide = dir.path().join("design.guide");
    let g = run(
        &standard(),
        "io.write_guides",
        &mut ctx,
        json!({"out": guide.display().to_string()}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&guide).unwrap();
    let blocks = text.lines().filter(|l| *l == "(").count() as u64;
    assert_eq!(blocks, g["nets"].as_u64().unwrap());
    let rects = text.lines().filter(|l| l.split(' ').count() == 5).count() as u64;
    assert_eq!(rects, g["rects"].as_u64().unwrap());
    assert!(text.starts_with("clk\n(\n") || text.contains("\nclk\n(\n"));
    for l in text.lines().filter(|l| l.split(' ').count() == 5) {
        let w: Vec<&str> = l.split(' ').collect();
        let v: Vec<i64> = w[..4].iter().map(|x| x.parse().unwrap()).collect();
        assert!(v[0] < v[2] && v[1] < v[3], "{l}");
        assert!(w[4] == "met1" || w[4] == "met2", "{l}");
    }
    assert_eq!(
        ctx.db.snapshot().epoch,
        snap.epoch,
        "writing guides changes nothing"
    );
    // Undo takes the global route back out.
    ctx.db.undo().unwrap();
    assert!(!ctx.db.snapshot().design.extensions.contains_key("groute"));
}

/// The output and the guides have the same bytes at 1 and 8 threads.
#[test]
fn global_routing_does_not_depend_on_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let mut texts = Vec::new();
    for threads in [1, 8] {
        let mut ctx = placed();
        let guide = dir.path().join(format!("g{threads}.guide"));
        let out = craft_kernel::run_at(threads, || {
            run(&standard(), "route.global", &mut ctx, params())
        })
        .unwrap()
        .unwrap();
        run(
            &standard(),
            "io.write_guides",
            &mut ctx,
            json!({"out": guide.display().to_string()}),
        )
        .unwrap();
        texts.push((out, std::fs::read_to_string(&guide).unwrap()));
    }
    assert_eq!(texts[0], texts[1]);
}
