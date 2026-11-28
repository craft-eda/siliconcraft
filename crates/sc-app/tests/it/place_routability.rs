//! The routability passes of `place.global` on the 20-cell sky130 netlist: the map they read is
//! the estimate of the router per layer on the usable capacity of the placement they measure,
//! and the run is the same at any thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::KnobValue;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn floorplanned() -> sc_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for (k, v) in [
        ("place.routability.enabled", KnobValue::Bool(true)),
        // Every pass runs: nothing in a design this small reaches the target.
        ("place.routability.target_rc", KnobValue::Float(0.001)),
        ("route.estimate.reserve_max", KnobValue::Float(1.0)),
        ("route.estimate.reserve_min", KnobValue::Float(1.0)),
    ] {
        ctx.env.knobs.insert(k.to_owned(), v);
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v =
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/verilog/sky130_flat.v");
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v.display().to_string()]}),
    )
    .unwrap();
    run(
        &reg,
        "floorplan.init",
        &mut ctx,
        json!({"utilisation": 0.3, "aspect_ratio": 1.0, "core_margin_um": 2.0, "site": "unithd",
               "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"]}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn global(ctx: &mut sc_kernel::Ctx) -> Value {
    run(
        &standard(),
        "place.global",
        ctx,
        json!({"init": "center", "tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap()
}

#[test]
fn the_passes_read_the_per_layer_estimate_of_the_router() {
    let mut ctx = floorplanned();
    let out = global(&mut ctx);
    let (diags, metrics) = ctx.env.events.take_sorted();
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    assert!(codes.contains(&"PLC0412"), "{codes:?}");
    assert!(!codes.contains(&"PLC0411"), "the note is gone: {codes:?}");
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "PLC0412")
        .unwrap();
    assert!(
        note.2.message.contains("routing cost"),
        "{}",
        note.2.message
    );
    // The routing cost of a pass is the wire cost of the layers of the router: a number per
    // pass, from the first.
    let cost: Vec<_> = metrics
        .iter()
        .filter(|m| m.name == "place.routability.cost")
        .collect();
    assert!(!cost.is_empty() && cost[0].iter == Some(1));
    assert!(cost.iter().all(|m| m.value >= 0.0));
    assert!(out["hpwl_dbu"].as_f64().unwrap() > 0.0);
}

#[test]
fn the_run_is_the_same_at_one_and_eight_threads() {
    let at = |threads: usize| {
        sc_kernel::run_at(threads, || {
            let mut ctx = floorplanned();
            let out = global(&mut ctx);
            let (diags, _) = ctx.env.events.take_sorted();
            let note = diags
                .iter()
                .find(|d| d.2.code().as_str() == "PLC0412")
                .map(|d| d.2.message.clone())
                .unwrap();
            (
                out["hpwl_dbu"].as_f64().unwrap().to_bits(),
                out["iters"].clone(),
                note,
            )
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

#[test]
fn the_result_overflow_reads_the_capacity_of_the_result() {
    // `congestion_overflow` is given with the three params: the usable capacity at the result.
    let mut ctx = floorplanned();
    let out = global(&mut ctx);
    assert!(out["congestion_overflow"].as_f64().unwrap() >= 0.0, "{out}");
}
