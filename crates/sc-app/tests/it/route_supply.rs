//! The detailed router and its supply nets: a supply net with I/O pins belongs to the power
//! grid, so `route.detailed` gives it no route and keeps its metal as an obstacle.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::Knobs as _;
use craft_db::RouteKind;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The strap of the supply net: a vertical wire on `met2` through the middle of the design.
const STRAP_X: i32 = 12_000;
const STRAP_HALF: i32 = 200;

/// The 20-cell design with the power net `VPWR`: two I/O pins, and with `grid` a strap and the
/// connections of the cell pins.
fn supply_def(grid: bool, tied: bool) -> String {
    let def = std::fs::read_to_string(
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def"),
    )
    .unwrap();
    let pins = " - VPWR + NET VPWR + DIRECTION INOUT + USE POWER + LAYER met2 ( -70 0 ) ( 70 140 ) + PLACED ( 5000 0 ) N ;\n - VPWR_1 + NET VPWR + DIRECTION INOUT + USE POWER + LAYER met2 ( -70 0 ) ( 70 140 ) + PLACED ( 6000 0 ) N ;\nEND PINS";
    let special = if grid {
        format!(
            "SPECIALNETS 1 ;\n - VPWR ( * VPWR ) + USE POWER\n  + ROUTED met2 {} ( {STRAP_X} 0 ) ( {STRAP_X} 10880 ) ;\nEND SPECIALNETS\nEND DESIGN",
            2 * STRAP_HALF
        )
    } else {
        "END DESIGN".to_owned()
    };
    let (def, conn) = if tied {
        (
            def.replace(" ( f1 D ) ( u_nor B ) ;", " ( f1 D ) ;"),
            " ( u_nor B )",
        )
    } else {
        (def, "")
    };
    def.replace("PINS 10 ;", "PINS 12 ;")
        .replace("END PINS", pins)
        .replace("NETS 26 ;", "NETS 27 ;")
        .replace(
            "END NETS",
            &format!(" - VPWR ( PIN VPWR ) ( PIN VPWR_1 ){conn} ;\nEND NETS"),
        )
        .replace("END DESIGN", &special)
}

fn design(grid: bool, tied: bool) -> craft_kernel::Ctx {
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
    let path = dir.path().join("supply.def");
    std::fs::write(&path, supply_def(grid, tied)).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": path.display().to_string()}),
    )
    .unwrap();
    ctx
}

/// Runs the global and the detailed route, returns the output and the diagnostics of the last.
fn routed(ctx: &mut craft_kernel::Ctx) -> (serde_json::Value, Vec<craft_api::diag::Diagnostic>) {
    let reg = standard();
    run(
        &reg,
        "route.global",
        ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = run(&reg, "route.detailed", ctx, json!({})).unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    (out, diags.into_iter().map(|x| x.2).collect())
}

/// The regular wires and vias of the design; none belongs to `VPWR`. Gives the wire count.
fn only_signal_wiring(ctx: &craft_kernel::Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut wires = 0;
    for r in 0..d.segs.len() {
        if *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular {
            assert_ne!(
                d.net_name(d.segs.net.get(r).raw()),
                "VPWR",
                "a wire of VPWR"
            );
            wires += 1;
        }
    }
    for r in 0..d.vias.len() {
        if *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular {
            assert_ne!(d.net_name(d.vias.net.get(r).raw()), "VPWR", "a via of VPWR");
        }
    }
    wires
}

fn supply_note(diags: &[craft_api::diag::Diagnostic]) -> &craft_api::diag::Diagnostic {
    diags
        .iter()
        .find(|x| x.code().as_str() == "RTE0084")
        .unwrap()
}

#[test]
fn a_supply_net_with_io_pins_is_not_routed_and_its_strap_blocks_the_signals() {
    let mut ctx = design(true, false);
    let (out, diags) = routed(&mut ctx);
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert!(
        only_signal_wiring(&ctx) > 0,
        "the signals are routed: {out}"
    );
    assert_eq!(supply_note(&diags).payload["nets"], 1);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let layers = d.libs.as_ref().unwrap().layers();
    for r in 0..d.segs.len() {
        if !*d.segs.alive.get(r)
            || *d.segs.kind.get(r) != RouteKind::Regular
            || layers[d.segs.layer.get(r).index()].name != "met2"
        {
            continue;
        }
        let (a, b) = (*d.segs.a.get(r), *d.segs.b.get(r));
        let half = *d.segs.width.get(r) / 2;
        let (lo, hi) = (a.x.min(b.x) - half, a.x.max(b.x) + half);
        assert!(
            hi <= STRAP_X - STRAP_HALF || lo >= STRAP_X + STRAP_HALF,
            "a wire on met2 over the strap: x {lo}..{hi}"
        );
    }
}

#[test]
fn supply_io_pins_without_a_power_grid_stay_unrouted_with_the_note() {
    let mut ctx = design(false, false);
    let (out, diags) = routed(&mut ctx);
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert!(
        only_signal_wiring(&ctx) > 0,
        "the signals are routed: {out}"
    );
    assert_eq!(supply_note(&diags).payload["nets"], 1);
}

#[test]
fn a_signal_pin_tied_to_a_supply_net_leaves_the_net_open_and_unrouted() {
    let mut ctx = design(true, true);
    let (out, diags) = routed(&mut ctx);
    only_signal_wiring(&ctx);
    assert_eq!(out["opens"].as_u64(), Some(1), "{out}");
    let open = diags
        .iter()
        .find(|x| x.code().as_str() == "RTE0023")
        .unwrap();
    assert!(open.message.starts_with("1 nets open"), "{}", open.message);
    assert!(open.message.contains("VPWR"), "{}", open.message);
}
