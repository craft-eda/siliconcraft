//! `route.detailed` on the 20-cell sky130 DEF with the routing layers blocked over one cell: a
//! net with two or more pins and fewer than two pins with access is open, named, counted and
//! left without wiring.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::Knobs as _;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The DEF of the 20-cell design with a blockage on `li1` and `met1` over the cell `b0`, the
/// only cell pin of the net `d[0]` (its other pin is the I/O pin `d[0]`).
fn blocked_def() -> String {
    let def =
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def");
    let text = std::fs::read_to_string(def).unwrap();
    let block = "BLOCKAGES 2 ;\n - LAYER li1 RECT ( 460 0 ) ( 1840 2720 ) ;\n - LAYER met1 RECT ( 460 0 ) ( 1840 2720 ) ;\nEND BLOCKAGES\n";
    assert!(text.contains("\nNETS "));
    text.replacen("\nNETS ", &format!("\n{block}NETS "), 1)
}

fn routed() -> (craft_kernel::Ctx, serde_json::Value, String) {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs()
        .into_iter()
        .chain(sc_route::RouteGlobalKnobs::defs())
        .chain(sc_route::RouteMazeKnobs::defs())
        .chain(sc_route::RoutePinAccessKnobs::defs())
        .chain(sc_route::RouteDetailedKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.knobs.insert(
        "run.effort".to_owned(),
        craft_api::knob::KnobValue::Str("normal".to_owned()),
    );
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("blocked.def");
    std::fs::write(&def, blocked_def()).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    let written = dir.path().join("routed.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": written.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&written).unwrap();
    (ctx, out, text)
}

#[test]
fn a_net_with_one_pin_with_access_of_two_is_open_named_and_not_routed() {
    let (mut ctx, out, def) = routed();
    assert_eq!(out["opens"].as_u64(), Some(1), "{out}");
    assert!(out["pins_without_access"].as_u64().unwrap() >= 1, "{out}");
    let diags: Vec<(String, String)> = ctx
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect();
    let open: Vec<_> = diags.iter().filter(|d| d.0 == "RTE0023").collect();
    assert_eq!(open.len(), 1, "{diags:?}");
    assert!(open[0].1.starts_with("1 nets open, "), "{}", open[0].1);
    assert!(open[0].1.ends_with("first: d[0]"), "{}", open[0].1);
    // The net keeps no wiring: no lone access via and no pad.
    let nets = def.split("\nNETS ").nth(1).unwrap();
    let block = nets
        .split("\n - ")
        .find(|b| b.starts_with("d[0] "))
        .unwrap();
    assert!(!block.contains("ROUTED"), "{block}");
}
