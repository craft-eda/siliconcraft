//! `io.read_guides` on the 20-cell sky130 DEF: the guides of `route.global` read back, the route
//! that `route.detailed` follows, the errors with their locations and the notes.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the corners of a rectangle"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::Knobs as _;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const SIDE: i64 = 6900;

fn placed() -> craft_kernel::Ctx {
    placed_from(&Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def"))
}

fn placed_from(def: &Path) -> craft_kernel::Ctx {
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

/// The guides of `route.global` on the DEF.
fn written(dir: &Path) -> String {
    written_of(&mut placed(), dir)
}

/// The guides of `route.global` on the placed design of `ctx`.
fn written_of(ctx: &mut craft_kernel::Ctx, dir: &Path) -> String {
    let reg = standard();
    run(
        &reg,
        "route.global",
        ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let path = dir.join("first.guide");
    run(
        &reg,
        "io.write_guides",
        ctx,
        json!({"out": path.display().to_string()}),
    )
    .unwrap();
    std::fs::read_to_string(path).unwrap()
}

/// Per net and layer the `GCell`s a guide text covers.
fn cells(text: &str) -> BTreeMap<(String, String), BTreeSet<(i64, i64)>> {
    let mut out: BTreeMap<(String, String), BTreeSet<(i64, i64)>> = BTreeMap::new();
    let mut net = String::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f[..] {
            [n] if n != "(" && n != ")" => n.clone_into(&mut net),
            [a, b, c, d, l] => {
                let v: Vec<i64> = [a, b, c, d].iter().map(|x| x.parse().unwrap()).collect();
                let e = out.entry((net.clone(), l.to_owned())).or_default();
                for x in (v[0] / SIDE)..=((v[2] - 1) / SIDE) {
                    for y in (v[1] / SIDE)..=((v[3] - 1) / SIDE) {
                        e.insert((x, y));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn read(
    ctx: &mut craft_kernel::Ctx,
    path: &Path,
) -> Result<serde_json::Value, craft_api::diag::Diagnostic> {
    run(
        &standard(),
        "io.read_guides",
        ctx,
        json!({"guides": path.display().to_string(), "tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
}

#[test]
fn guides_read_back_cover_the_same_gcells_and_route_with_no_open() {
    let dir = tempfile::tempdir().unwrap();
    let text = written(dir.path());
    let path = dir.path().join("in.guide");
    std::fs::write(&path, &text).unwrap();
    let reg = standard();
    let mut ctx = placed();
    let out = read(&mut ctx, &path).unwrap();
    let blocks = text.lines().filter(|l| *l == "(").count() as u64;
    assert_eq!(out["nets"].as_u64(), Some(blocks));
    assert_eq!(out["missing"].as_u64(), Some(0), "{out}");
    assert_eq!(out["split"].as_u64(), Some(0), "{out}");
    assert_eq!(out["below"].as_u64(), Some(0), "{out}");
    let again = dir.path().join("again.guide");
    run(
        &reg,
        "io.write_guides",
        &mut ctx,
        json!({"out": again.display().to_string()}),
    )
    .unwrap();
    assert_eq!(
        cells(&std::fs::read_to_string(&again).unwrap()),
        cells(&text)
    );
    let routed = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    assert_eq!(routed["opens"].as_u64(), Some(0), "{routed}");
    assert_eq!(routed["pins_without_access"].as_u64(), Some(0), "{routed}");
}

#[test]
fn the_stored_route_is_the_same_at_one_and_eight_threads() {
    let dir = tempfile::tempdir().unwrap();
    let text = written(dir.path());
    let path = dir.path().join("in.guide");
    std::fs::write(&path, &text).unwrap();
    let reg = standard();
    let mut texts = Vec::new();
    for threads in [1, 8] {
        let out = dir.path().join(format!("t{threads}.guide"));
        let t = craft_kernel::run_at(threads, || {
            let mut ctx = placed();
            read(&mut ctx, &path).unwrap();
            run(
                &reg,
                "io.write_guides",
                &mut ctx,
                json!({"out": out.display().to_string()}),
            )
            .unwrap();
            std::fs::read_to_string(&out).unwrap()
        });
        texts.push(t);
    }
    assert_eq!(texts[0], texts[1]);
}

/// The first net of the guide text, with its rectangles replaced by `rects`.
fn with_first_net(text: &str, rects: &str) -> (String, String) {
    let name = text.lines().next().unwrap().to_owned();
    (format!("{name}\n(\n{rects})\n"), name)
}

fn refused(file: &str, code: &str, parts: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.guide");
    std::fs::write(&path, file).unwrap();
    let mut ctx = placed();
    let epoch = ctx.db.snapshot().epoch;
    let err = read(&mut ctx, &path).unwrap_err();
    assert_eq!(err.code().as_str(), code, "{}", err.message);
    for p in parts {
        assert!(err.message.contains(p), "{}: {p}", err.message);
    }
    assert_eq!(
        ctx.db.snapshot().epoch,
        epoch,
        "a failed read changes nothing"
    );
}

#[test]
fn a_net_the_design_does_not_have_is_rte0026() {
    refused(
        "no_such_net\n(\n0 0 6900 6900 met1\n)\n",
        "RTE0026",
        &["`no_such_net`"],
    );
}

#[test]
fn a_layer_outside_the_range_is_rte0027() {
    let dir = tempfile::tempdir().unwrap();
    let (file, name) = with_first_net(&written(dir.path()), "0 0 6900 6900 poly_no\n");
    refused(
        &file,
        "RTE0027",
        &[&format!("`{name}`"), "`poly_no`", "`met1`", "`met5`"],
    );
}

#[test]
fn a_rectangle_outside_the_die_is_rte0028() {
    let dir = tempfile::tempdir().unwrap();
    let (file, name) = with_first_net(&written(dir.path()), "-6900 0 6900 6900 met1\n");
    refused(
        &file,
        "RTE0028",
        &[&format!("`{name}`"), "(-6900, 0)", "leaves the die"],
    );
}

#[test]
fn a_rectangle_off_the_grid_is_rte0032() {
    let dir = tempfile::tempdir().unwrap();
    let (file, name) = with_first_net(&written(dir.path()), "100 0 6900 6900 met1\n");
    refused(
        &file,
        "RTE0032",
        &[&format!("`{name}`"), "(100, 0)", "6.9 um"],
    );
}

#[test]
fn a_net_named_twice_is_gde0003() {
    let dir = tempfile::tempdir().unwrap();
    let (file, name) = with_first_net(&written(dir.path()), "0 0 6900 6900 met1\n");
    refused(
        &format!("{file}{file}"),
        "GDE0003",
        &[&format!("`{name}` has two guides")],
    );
}

#[test]
fn nets_without_a_guide_and_the_pin_stack_give_their_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let text = written(dir.path());
    let nets = text.lines().filter(|l| *l == "(").count() as u64;
    // One net only, with a stack below `met1`, a pin cell and a cell that joins nothing.
    let (file, _) = with_first_net(
        &text,
        "0 0 6900 6900 li1\n0 0 6900 6900 met1\n0 0 6900 6900 met3\n",
    );
    let path = dir.path().join("one.guide");
    std::fs::write(&path, file).unwrap();
    let mut ctx = placed();
    let out = read(&mut ctx, &path).unwrap();
    assert_eq!(out["nets"].as_u64(), Some(1));
    assert_eq!(out["missing"].as_u64(), Some(nets - 1), "{out}");
    assert_eq!(out["below"].as_u64(), Some(1), "{out}");
    assert_eq!(out["split"].as_u64(), Some(1), "{out}");
    let (diags, _) = ctx.env.events.take_sorted();
    let message = |code: &str| {
        diags
            .iter()
            .map(|(_, _, d)| d)
            .find(|d| d.code().as_str() == code)
            .map_or_else(|| panic!("no {code}: {diags:?}"), |d| d.message.clone())
    };
    assert!(
        message("RTE0029").starts_with(&format!("{} nets with two or more connections", nets - 1)),
    );
    assert!(message("RTE0052").starts_with("1 nets have a guide that does not join their pins"));
    assert!(message("RTE0031").contains("below `met1`"));
}

/// The stored route of the database.
fn stored(ctx: &craft_kernel::Ctx) -> sc_route::groute::Groute {
    let snap = ctx.db.snapshot();
    snap.design
        .ext::<sc_route::groute::Groute>(&sc_route::groute::GROUTE)
        .unwrap()
        .clone()
}

/// The length of a net's wires in `GCell`s.
fn length(g: &sc_route::groute::Groute, net: u32) -> u32 {
    let r = g.routes().find(|r| r.net == net).unwrap();
    r.wires.iter().map(|w| u32::from(w.3 - w.2)).sum()
}

/// The guide file of `route.global` on the DEF, and the context that wrote it.
fn written_in(dir: &Path) -> (craft_kernel::Ctx, std::path::PathBuf) {
    let reg = standard();
    let mut a = placed();
    run(
        &reg,
        "route.global",
        &mut a,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let path = dir.join("a.guide");
    run(
        &reg,
        "io.write_guides",
        &mut a,
        json!({"out": path.display().to_string()}),
    )
    .unwrap();
    (a, path)
}

#[test]
fn the_guides_of_route_global_read_back_as_the_route_they_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let (a, path) = written_in(dir.path());
    let mut b = placed();
    read(&mut b, &path).unwrap();
    assert_eq!(stored(&a).nets, stored(&b).nets);
}

#[test]
fn patches_around_the_pins_add_no_wire() {
    let dir = tempfile::tempdir().unwrap();
    let (a, path) = written_in(dir.path());
    let text = std::fs::read_to_string(&path).unwrap();
    let g = stored(&a);
    // The net with the most pins and wire; its guide gets a 3x3 patch on met1 and met2 around
    // every pin.
    let net = g
        .routes()
        .max_by_key(|r| (r.pins.len(), r.wires.len()))
        .unwrap();
    let mut b = placed();
    read(&mut b, &path).unwrap();
    let plain = length(&stored(&b), net.net);
    let name = {
        let snap = a.db.snapshot();
        sc_io::def::write::net_name(&snap.design, craft_core::id::NetId::new(net.net)).unwrap()
    };
    let mut rects = String::new();
    let mut take = false;
    for line in text.lines() {
        if line == name {
            take = true;
        } else if take && line == ")" {
            break;
        } else if take && line != "(" {
            rects.push_str(line);
            rects.push('\n');
        }
    }
    let (cols, rows) = (g.grid.xs.len() - 1, g.grid.ys.len() - 1);
    for &(x, y) in net.pins {
        let (x, y) = (usize::from(x), usize::from(y));
        for layer in ["met1", "met2"] {
            let (x0, y0) = (
                g.grid.xs[x.saturating_sub(1)],
                g.grid.ys[y.saturating_sub(1)],
            );
            let (x1, y1) = (g.grid.xs[(x + 2).min(cols)], g.grid.ys[(y + 2).min(rows)]);
            writeln!(rects, "{x0} {y0} {x1} {y1} {layer}").unwrap();
        }
    }
    let patched = dir.path().join("patched.guide");
    std::fs::write(&patched, format!("{name}\n(\n{rects})\n")).unwrap();
    let mut c = placed();
    read(&mut c, &patched).unwrap();
    let got = stored(&c);
    assert_eq!(got.routes().count(), 1);
    assert!(
        length(&got, net.net) <= plain,
        "{} against {plain}",
        length(&got, net.net)
    );
    assert!(got.routes().next().unwrap().wires.len() <= net.wires.len() + net.pins.len());
}

#[test]
fn a_guide_that_misses_a_pin_is_rte0052_and_names_the_pins_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let text = written(dir.path());
    let (file, _) = with_first_net(&text, "0 0 6900 6900 met1\n");
    let path = dir.path().join("one.guide");
    std::fs::write(&path, file).unwrap();
    let mut ctx = placed();
    read(&mut ctx, &path).unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let d = diags
        .iter()
        .map(|(_, _, d)| d)
        .find(|d| d.code().as_str() == "RTE0052")
        .unwrap();
    assert!(d.message.contains("pins left out"), "{}", d.message);
}

/// A port on a layer above the first routing layer has its guide on every layer from there down,
/// in the `GCell` of the pin, so that a router that keeps to the guides reaches it.
#[test]
fn the_guide_of_a_port_reaches_the_layer_of_its_pin() {
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(
        Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def"),
    )
    .unwrap();
    let (head, rest) = text.split_once("\nPINS ").unwrap();
    let (pins, tail) = rest.split_once("\nEND PINS").unwrap();
    assert_eq!(pins.matches("LAYER met2").count(), 10);
    let pins = pins.replace("LAYER met2", "LAYER met3");
    let def = dir.path().join("met3.def");
    std::fs::write(&def, format!("{head}\nPINS {pins}\nEND PINS{tail}")).unwrap();
    let guides = cells(&written_of(&mut placed_from(&def), dir.path()));
    for layer in ["met1", "met2", "met3"] {
        // `clk` is at (230, 0) and `q[3]` at (3910, 0), both in the first `GCell`.
        for net in ["clk", "q[3]"] {
            let c = guides.get(&(net.to_owned(), layer.to_owned()));
            assert!(c.is_some_and(|c| c.contains(&(0, 0))), "{net} on {layer}");
        }
    }
}
