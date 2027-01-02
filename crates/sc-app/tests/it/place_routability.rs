//! The routability passes of `place.global` on the 20-cell sky130 netlist: the map they read is
//! the estimate of the router per layer on the usable capacity of the placement they measure,
//! and the run is the same at any thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::{KnobValue, Knobs};
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The side of a tile in um: small, so that tiles of the 20-cell design overflow.
const TILE: f64 = 2.0;

fn floorplanned() -> craft_kernel::Ctx {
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

fn global(ctx: &mut craft_kernel::Ctx) -> Value {
    run(
        &standard(),
        "place.global",
        ctx,
        json!({"init": "center", "tile_um": TILE, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap()
}

/// The fixture with a hundredth of the tracks kept: its tiles overflow.
fn tight() -> craft_kernel::Ctx {
    let mut ctx = floorplanned();
    for k in ["route.estimate.reserve_max", "route.estimate.reserve_min"] {
        ctx.env.knobs.insert(k.to_owned(), KnobValue::Float(0.01));
    }
    ctx
}

#[test]
fn the_passes_read_the_per_layer_estimate_of_the_router() {
    let mut ctx = tight();
    let out = global(&mut ctx);
    let (diags, metrics) = ctx.env.events.take_sorted();
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    assert!(codes.contains(&"PLC0412"), "{codes:?}");
    let passes = metrics
        .iter()
        .filter(|m| m.name == "place.routability.rc")
        .count() as u64;
    assert!(passes >= 1, "{passes} passes");
    // The note lists the routing cost of every pass: the numbers of the metrics, in order.
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "PLC0412")
        .unwrap();
    let listed: Vec<f64> = note
        .2
        .message
        .split("routing cost by pass ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .map(|w| w.parse().unwrap())
        .collect();
    let cost: Vec<f64> = metrics
        .iter()
        .filter(|m| m.name == "place.routability.cost")
        .map(|m| m.value)
        .collect();
    assert_eq!(cost.len() as u64, passes);
    assert_eq!(listed, cost, "{}", note.2.message);
    // The cost is the overflow of the edges of the layers of the router: a map of tiles (RUDY)
    // has no edge capacity and costs 0.
    assert!(
        cost.iter().any(|c| *c > 0.0),
        "a hundredth of the tracks overflow on some edge: {cost:?}"
    );
    assert!(out["hpwl_dbu"].as_f64().unwrap() > 0.0);
}

#[test]
fn the_run_is_the_same_at_one_and_eight_threads() {
    let at = |threads: usize| {
        craft_kernel::run_at(threads, || {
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
fn the_result_overflow_is_the_overflow_of_place_congestion_on_the_result() {
    // `congestion_overflow` is the RUDY demand above the usable capacity at the pins of the
    // result; `place.congestion` on the committed placement says the same: the obstructions of
    // the cells are put where the cells are, by the passes and by the command alike.
    let mut ctx = tight();
    let out = global(&mut ctx);
    let reg = standard();
    let cong = run(
        &reg,
        "place.congestion",
        &mut ctx,
        json!({"tile_um": TILE, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let (a, b) = (
        out["congestion_overflow"].as_f64().unwrap(),
        cong["overflow_um"].as_f64().unwrap(),
    );
    assert!(a > 0.0, "the fixture overflows: {a}");
    assert_eq!(a.to_bits(), b.to_bits(), "{a} against {b}");
}

/// The routability passes are on by default: a step with a grid runs them, a step without one
/// goes without and says so (`PLC0419`), and a value given to the knob is an error without one.
#[test]
fn an_unset_routability_knob_is_on_where_the_run_can_take_it() {
    let defs = sc_place::knobs::PlaceRoutabilityKnobs::defs();
    let on = defs
        .iter()
        .find(|d| d.name == "place.routability.enabled")
        .unwrap();
    assert_eq!(on.default, KnobValue::Bool(true));
    let codes = |ctx: &mut craft_kernel::Ctx| -> Vec<String> {
        let (diags, _) = ctx.env.events.take_sorted();
        diags
            .iter()
            .map(|d| d.2.code().as_str().to_owned())
            .collect()
    };
    // Not given, with a grid: the passes run.
    let mut ctx = tight();
    global(&mut ctx);
    let c = codes(&mut ctx);
    assert!(
        c.contains(&"PLC0412".to_owned()) && !c.contains(&"PLC0419".to_owned()),
        "{c:?}"
    );
    // Not given, no grid: the run goes without the passes and says why.
    let mut ctx = tight();
    let reg = standard();
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "PLC0419")
        .unwrap();
    assert!(note.2.message.contains("`tile_um`"), "{}", note.2.message);
    assert!(diags.iter().all(|d| d.2.code().as_str() != "PLC0412"));
    // Given, no grid: the error stays.
    let mut ctx = tight();
    ctx.env.knobs.mark_given("place.routability.enabled");
    let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0410");
}
