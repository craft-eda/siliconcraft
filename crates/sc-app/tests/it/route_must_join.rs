//! Pins with `LEF58_MUSTJOINALLPORTS`: invented cells on the sky130 technology LEF whose output
//! pin has 2 or 4 ports that the cell does not join. `route.detailed` and `route.eco` connect
//! every port and `route.check` reports the ports that no routed metal joins.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_api::knob::Knobs as _;
use craft_core::geom::Rect;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, standard};

const PROPERTY: &str = "  PROPERTY LEF58_MUSTJOINALLPORTS \"MUSTJOINALLPORTS ;\" ;\n";

/// The left edge of each port of a cell, in DBU: bars 170 wide from y 400 to 2300.
const BARS2: [i32; 2] = [920, 2300];
const BARS4: [i32; 4] = [920, 1840, 2760, 3680];

fn um(v: i32) -> String {
    format!("{:.3}", f64::from(v) / 1000.0)
}

/// A cell with an input `A` and an output `Y` of one port per bar of `bars` on `layer`.
/// `property` is the text of the pin property, `obs` more obstructions.
fn cell(name: &str, width: i32, layer: &str, bars: &[i32], property: &str, obs: &str) -> String {
    let mut out = format!(
        "MACRO {name}\n CLASS CORE ;\n ORIGIN 0 0 ;\n SIZE {} BY 2.720 ;\n SYMMETRY X Y ;\n SITE unithd ;\n PIN A\n  DIRECTION INPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER li1 ;\n    RECT 0.145 1.000 0.315 1.700 ;\n  END\n END A\n PIN Y\n  DIRECTION OUTPUT ;\n  USE SIGNAL ;\n{property}",
        um(width)
    );
    for &x in bars {
        let _ = write!(
            out,
            "  PORT\n   LAYER {layer} ;\n    RECT {} 0.400 {} 2.300 ;\n  END\n",
            um(x),
            um(x + 170)
        );
    }
    let _ = write!(out, " END Y\n{obs}END {name}\n");
    out
}

/// A library of the invented cells: `two` (li1), `four` (li1), `bars` (two ports on met1) and
/// `shut`, whose second port lies under an obstruction on met1.
fn library(dir: &Path, name: &str, property: &str) -> String {
    let hd = craft_testdata::sky130_hd();
    let obs = " OBS\n  LAYER met1 ;\n   RECT 2.000 0.200 2.760 2.500 ;\n END\n";
    let cells = [
        cell("two", 3220, "li1", &BARS2, property, ""),
        cell("four", 4600, "li1", &BARS4, property, ""),
        cell("bars", 3220, "met1", &BARS2, property, ""),
        cell("shut", 3220, "li1", &BARS2, property, obs),
    ];
    let lef = dir.join(format!("{name}.lef"));
    std::fs::write(
        &lef,
        format!("VERSION 5.7 ;\n{}END LIBRARY\n", cells.concat()),
    )
    .unwrap();
    let out = dir.join(format!("{name}.sclib")).display().to_string();
    let p = json!({
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": [lef],
        "out": out,
    });
    run(&standard(), "lib.build", &mut new_ctx(), p).unwrap();
    out
}

/// `strong` drives two loads; `weak`, `met` drive one each or none: every output has several
/// ports. The net `lone` has one pin, the output of `u2`.
const DESIGN: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN joins ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 23000 10880 ) ;\nROW r0 unithd 0 0 N DO 50 BY 1 STEP 460 0 ;\nROW r1 unithd 0 2720 FS DO 50 BY 1 STEP 460 0 ;\nROW r2 unithd 0 5440 N DO 50 BY 1 STEP 460 0 ;\nROW r3 unithd 0 8160 FS DO 50 BY 1 STEP 460 0 ;\nCOMPONENTS 4 ;\n- u1 four + PLACED ( 2300 2720 ) FS ;\n- u2 two + PLACED ( 13800 2720 ) FS ;\n- u3 bars + PLACED ( 2300 8160 ) FS ;\n- u4 two + PLACED ( 13800 8160 ) FS ;\nEND COMPONENTS\nNETS 3 ;\n- big ( u1 Y ) ( u2 A ) ( u4 A ) + USE SIGNAL ;\n- lone ( u2 Y ) + USE SIGNAL ;\n- met ( u3 Y ) ( u1 A ) + USE SIGNAL ;\nEND NETS\nEND DESIGN\n";

/// The ports of the outputs of the instances of [`DESIGN`]: net, layer and rectangles.
fn ports() -> Vec<(&'static str, &'static str, Rect)> {
    let mut out = Vec::new();
    let mut add = |net, layer, at: (i32, i32), bars: &[i32]| {
        for &x in bars {
            // `FS` mirrors in y inside the cell box, which the bars are symmetric in but for
            // 20 DBU.
            let r = Rect::new(
                craft_core::geom::Point {
                    x: at.0 + x,
                    y: at.1 + 420,
                },
                craft_core::geom::Point {
                    x: at.0 + x + 170,
                    y: at.1 + 2320,
                },
            );
            out.push((net, layer, r));
        }
    };
    add("big", "li1", (2300, 2720), &BARS4);
    add("lone", "li1", (13800, 2720), &BARS2);
    add("met", "met1", (2300, 8160), &BARS2);
    out
}

pub(crate) fn ctx_of(lib: &str, def: &Path) -> craft_kernel::Ctx {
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
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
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

pub(crate) fn step(ctx: &mut craft_kernel::Ctx, command: &str, params: Value) -> Value {
    run(&standard(), command, ctx, params).unwrap()
}

pub(crate) fn global(ctx: &mut craft_kernel::Ctx) {
    step(ctx, "floorplan.tracks", json!({}));
    step(
        ctx,
        "route.global",
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    );
}

/// [`DESIGN`] routed with `lib` at `threads` threads: the session, the output of the step, the
/// warnings and notes of it and the DEF text.
fn routed(
    dir: &Path,
    lib: &str,
    threads: usize,
) -> (craft_kernel::Ctx, Value, Vec<String>, PathBuf) {
    let placed = dir.join("placed.def");
    std::fs::write(&placed, DESIGN).unwrap();
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
        .install(|| {
            let mut ctx = ctx_of(lib, &placed);
            global(&mut ctx);
            let _ = ctx.env.events.take_sorted();
            let out = step(&mut ctx, "route.detailed", json!({}));
            let (said, _) = ctx.env.events.take_sorted();
            let said = said
                .iter()
                .map(|d| format!("{} {}", d.2.code().as_str(), d.2.message))
                .collect();
            let def = dir.join(format!("routed{threads}.def"));
            step(
                &mut ctx,
                "io.write_def",
                json!({"out": def.display().to_string(), "def_version": "5.8"}),
            );
            (ctx, out, said, def)
        })
}

/// The violations of `route.check` by code.
pub(crate) fn check(ctx: &mut craft_kernel::Ctx, code: &str) -> u64 {
    let out = step(
        ctx,
        "route.check",
        json!({"require": "report", "scope": "routed"}),
    );
    out["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["code"] == code)
        .map_or(0, |r| r["count"].as_u64().unwrap())
}

/// Per port of [`ports`], whether a routed shape of its net meets it on its layer.
fn reached(ctx: &craft_kernel::Ctx) -> Vec<bool> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let (shapes, _) = sc_drc::extract::shapes_of(d, libs, &|_, _| None).unwrap();
    ports()
        .iter()
        .map(|&(net, layer, rect)| {
            shapes.iter().any(|s| {
                let sc_drc::Owner::Net(n) = s.owner else {
                    return false;
                };
                s.class == sc_drc::Class::Routed
                    && sc_io::def::write::net_name(d, craft_core::id::NetId::new(n)).unwrap() == net
                    && libs.layers()[usize::from(s.layer)].name == layer
                    && sc_drc::antenna::union::touches(s.rect, rect)
            })
        })
        .collect()
}

#[test]
fn every_port_is_routed_and_the_result_does_not_depend_on_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(dir.path(), "joined", PROPERTY);
    let (mut ctx, out, said, def) = routed(dir.path(), &lib, 1);
    assert_eq!(out["opens"].as_u64(), Some(0), "{out} {said:?}");
    assert_eq!(
        out["pins_without_access"].as_u64(),
        Some(0),
        "{out} {said:?}"
    );
    assert_eq!(reached(&ctx), [true; 8]);
    assert_eq!(check(&mut ctx, "DRC0112"), 0);
    assert_eq!(out["violations"].as_u64(), Some(0), "{out} {said:?}");
    let (_, _, _, def8) = routed(dir.path(), &lib, 8);
    assert_eq!(
        std::fs::read_to_string(def).unwrap(),
        std::fs::read_to_string(def8).unwrap()
    );
}

/// The routes of a library without the property leave ports open; `route.check` with the
/// property reports each of them and `route.eco` connects them.
#[test]
fn route_check_reports_the_open_ports_and_route_eco_connects_them() {
    let dir = tempfile::tempdir().unwrap();
    let plain = library(dir.path(), "plain", "");
    let joined = library(dir.path(), "joined", PROPERTY);
    let (mut ctx, _, _, def) = routed(dir.path(), &plain, 1);
    // Without the property the router takes the ports as one target and nothing reports them.
    let open = reached(&ctx).iter().filter(|r| !**r).count();
    assert!(open >= 4, "{:?}", reached(&ctx));
    assert_eq!(check(&mut ctx, "DRC0112"), 0);

    let mut ctx = ctx_of(&joined, &def);
    // `lone` has no wire at all, so both its ports are open; of the others, all but the one
    // that holds the route. These are the ports no routed shape meets.
    assert_eq!(
        check(&mut ctx, "DRC0112"),
        open as u64,
        "{:?}",
        reached(&ctx)
    );
    global(&mut ctx);
    let out = step(&mut ctx, "route.eco", json!({}));
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(reached(&ctx), [true; 8]);
    assert_eq!(check(&mut ctx, "DRC0112"), 0);
}

/// A routing blockage on the strap of the ports makes the repair rip the net: the ports stay
/// connected.
#[test]
fn a_repair_that_rips_the_net_keeps_every_port_connected() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(dir.path(), "joined", PROPERTY);
    let (ctx, _, _, def) = routed(dir.path(), &lib, 1);
    // A wire of `big` between the first and the last bar of `u1`.
    let (layer, x, y) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_deref().unwrap();
        (0..d.segs.len())
            .filter(|&r| *d.segs.alive.get(r))
            .find_map(|r| {
                let net = sc_io::def::write::net_name(d, *d.segs.net.get(r)).unwrap();
                let (a, b) = (*d.segs.a.get(r), *d.segs.b.get(r));
                let x = i32::midpoint(a.x, b.x);
                let inside = x > 2300 + BARS4[0] + 170 && x < 2300 + BARS4[3];
                (net == "big" && a.y == b.y && inside && (2720..5440).contains(&a.y)).then(|| {
                    (
                        libs.layers()[d.segs.layer.get(r).index()].name.clone(),
                        x,
                        a.y,
                    )
                })
            })
            .expect("a strap")
    };
    let blocked = std::fs::read_to_string(&def).unwrap().replace(
        "END NETS\n",
        &format!(
            "END NETS\nBLOCKAGES 1 ;\n- LAYER {layer} RECT ( {} {} ) ( {} {} ) ;\nEND BLOCKAGES\n",
            x - 50,
            y - 50,
            x + 50,
            y + 50
        ),
    );
    let def = dir.path().join("blocked.def");
    std::fs::write(&def, blocked).unwrap();
    let mut ctx = ctx_of(&lib, &def);
    let shorts = check(&mut ctx, "DRC0001");
    assert!(shorts > 0, "the blockage meets the strap");
    global(&mut ctx);
    let out = step(&mut ctx, "route.eco", json!({}));
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["violations"].as_u64(), Some(0), "{out}");
    assert_eq!(reached(&ctx), [true; 8]);
    assert_eq!(check(&mut ctx, "DRC0112"), 0);
}

#[test]
fn a_port_without_access_is_warned_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(dir.path(), "joined", PROPERTY);
    // `lone` gets a load, so the port of `u2` that has access is routed to it.
    let design = DESIGN
        .replace("- u2 two ", "- u2 shut ")
        .replace(" ( u4 A )", "")
        .replace("( u2 Y )", "( u2 Y ) ( u4 A )");
    let placed = dir.path().join("shut.def");
    std::fs::write(&placed, design).unwrap();
    let mut ctx = ctx_of(&lib, &placed);
    step(
        &mut ctx,
        "route.pin_access",
        json!({"min_layer": "met1", "max_layer": "met5"}),
    );
    let (said, _) = ctx.env.events.take_sorted();
    let named: Vec<&str> = said
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0089")
        .map(|d| d.2.message.as_str())
        .collect();
    assert_eq!(named.len(), 1, "{said:?}");
    assert!(
        named[0].contains("pin `Y (port 2 of 2)` of instance `u2`"),
        "{named:?}"
    );
    global(&mut ctx);
    let _ = ctx.env.events.take_sorted();
    let out = step(&mut ctx, "route.detailed", json!({}));
    assert_eq!(out["pins_without_access"].as_u64(), Some(1), "{out}");
    let (said, _) = ctx.env.events.take_sorted();
    let warned: Vec<&str> = said
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0089")
        .map(|d| d.2.message.as_str())
        .collect();
    assert_eq!(warned.len(), 1, "{said:?}");
    assert!(warned[0].contains("u2/Y (port 2 of 2)"), "{warned:?}");
    assert_eq!(check(&mut ctx, "DRC0112"), 1);
}
