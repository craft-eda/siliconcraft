//! `route.detailed` on the 20-cell sky130 DEF: the errors of its inputs, the stored wiring, the
//! DEF round trip and the thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::Knobs as _;
use sc_db::RouteKind;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

pub(crate) fn placed() -> sc_kernel::Ctx {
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

fn routed() -> (sc_kernel::Ctx, serde_json::Value) {
    let reg = standard();
    let mut ctx = placed();
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    (ctx, out)
}

#[test]
fn it_stores_regular_wiring_with_no_net_open() {
    let (ctx, out) = routed();
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["pins_without_access"].as_u64(), Some(0), "{out}");
    assert!(out["windows"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["colours"].as_u64().unwrap() >= 1, "{out}");
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let wires = (0..d.segs.len())
        .filter(|&r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular)
        .count() as u64;
    let vias = (0..d.vias.len())
        .filter(|&r| *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular)
        .count() as u64;
    assert_eq!(out["wires"].as_u64(), Some(wires));
    assert_eq!(out["vias"].as_u64(), Some(vias));
    assert!(wires > 0 && vias > 0, "{out}");
    // The grid goes with the wiring, one pattern per axis, the form the reference tool reads.
    let g = &d.gcell_grid;
    assert_eq!((0..g.len()).filter(|&i| *g.alive.get(i)).count(), 2);
}

#[test]
fn the_kept_iteration_of_the_repair_counts_what_the_step_reports() {
    let (mut ctx, out) = routed();
    let (_, metrics) = ctx.env.events.take_sorted();
    let get = |name: &str, iter: Option<u32>| {
        metrics
            .iter()
            .find(|m| m.name == name && m.iter == iter)
            .map(|m| m.value)
    };
    let kept = get("route.detailed.repair.kept_iteration", None).unwrap();
    let first = get("route.detailed.repair.violations", Some(0)).unwrap();
    // The repair ran: the first pass is iteration 0 and later iterations have windows.
    let iters: Vec<u32> = metrics
        .iter()
        .filter(|m| m.name == "route.detailed.repair.violations")
        .filter_map(|m| m.iter)
        .collect();
    assert_eq!(iters[0], 0, "{iters:?}");
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count"
    )]
    let at_kept = get("route.detailed.repair.violations", Some(kept as u32)).unwrap();
    assert!(at_kept <= first, "{at_kept} {first}");
    assert_eq!(Some(at_kept), out["violations"].as_f64(), "{out}");
    if first > 0.0 {
        assert!(
            get("route.detailed.repair.windows", Some(1)).unwrap() >= 1.0,
            "{iters:?}"
        );
    }
}

#[test]
fn the_rule_engine_sees_what_the_step_reports() {
    let reg = standard();
    let (mut ctx, out) = routed();
    let check = run(
        &reg,
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "routed"}),
    )
    .unwrap();
    assert_eq!(check["violations"], out["violations"], "{check} {out}");
}

#[test]
fn without_a_global_route_it_names_the_step_to_run() {
    let reg = standard();
    let mut ctx = placed();
    let epoch = ctx.db.snapshot().epoch;
    let err = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap_err();
    assert!(
        format!("{err:?}").contains("global_routed") || format!("{err:?}").contains("RTE0022"),
        "{err:?}"
    );
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn a_routed_design_is_refused_and_keeps_its_wiring() {
    let reg = standard();
    let (mut ctx, _) = routed();
    let epoch = ctx.db.snapshot().epoch;
    let err = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0025");
    assert!(err.message.contains("regular wiring"), "{}", err.message);
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn the_def_it_writes_reads_back_with_the_same_wiring() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, out) = routed();
    let def = dir.path().join("routed.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": def.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&def).unwrap();
    assert!(
        text.contains("+ ROUTED met") || text.contains("ROUTED met"),
        "{text:.400}"
    );
    assert!(text.contains("GCELLGRID X 0 DO"), "{text:.400}");
    let mut again = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut again,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut again,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let check = run(
        &reg,
        "route.check",
        &mut again,
        json!({"require": "report", "scope": "routed"}),
    )
    .unwrap();
    assert_eq!(check["violations"], out["violations"], "{check}");
}

#[test]
fn the_route_is_the_same_at_any_thread_count() {
    let wiring = |threads| {
        sc_kernel::run_at(threads, || {
            let (ctx, out) = routed();
            let snap = ctx.db.snapshot();
            let d = &snap.design;
            let segs: Vec<_> = (0..d.segs.len())
                .map(|r| (*d.segs.net.get(r), *d.segs.a.get(r), *d.segs.b.get(r)))
                .collect();
            (segs, out["violations"].as_u64(), out["vias"].as_u64())
        })
        .unwrap()
    };
    let one = wiring(1);
    assert!(one.0.len() > 1, "{one:?}");
    assert_eq!(one, wiring(8));
}
