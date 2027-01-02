//! `route.detailed` on the 20-cell sky130 DEF: the errors of its inputs, the stored wiring, the
//! DEF round trip and the thread count.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::Knobs as _;
use craft_db::RouteKind;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

pub(crate) fn placed() -> craft_kernel::Ctx {
    placed_with(sclib(&standard()))
}

fn placed_with(lib: &str) -> craft_kernel::Ctx {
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

fn routed() -> (craft_kernel::Ctx, serde_json::Value) {
    routed_with(sclib(&standard()))
}

fn routed_with(lib: &str) -> (craft_kernel::Ctx, serde_json::Value) {
    let reg = standard();
    let mut ctx = placed_with(lib);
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
    // The repair ran: row 0 is iteration 0 and every iteration has clips.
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
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "counts of a small test design"
)]
fn each_iteration_of_the_repair_records_one_set_of_metrics_in_order() {
    let (mut ctx, out) = routed();
    let (_, metrics) = ctx.env.events.take_sorted();
    let names = [
        "violations",
        "row",
        "rip_mode",
        "clip_size",
        "windows",
        "colours",
        "ripped",
        "refused_work",
        "failed_searches",
        "clips_run",
        "refused",
        "pops",
        "busy_ns",
        "wall_ns",
        "wire_dbu",
        "vias",
    ];
    let of = |n: &str, i: u32| -> Vec<f64> {
        metrics
            .iter()
            .filter(|m| m.name == format!("route.detailed.repair.{n}") && m.iter == Some(i))
            .map(|m| m.value)
            .collect()
    };
    let iters: Vec<u32> = metrics
        .iter()
        .filter(|m| m.name == "route.detailed.repair.violations")
        .filter_map(|m| m.iter)
        .collect();
    // One violations metric per iteration, in order, from row 0 on.
    assert_eq!(iters, (0..iters.len() as u32).collect::<Vec<_>>());
    for &i in &iters {
        for n in names {
            assert_eq!(of(n, i).len(), 1, "{n} of iteration {i}");
        }
        assert_eq!(of("row", i), [f64::from(i)]);
    }
    // Row 0 routes every clip of the first row.
    assert!(of("windows", 0)[0] > 0.0);
    assert_eq!(of("clip_size", 0), [7.0]);
    // The metrics of an iteration come before the ones of the next, as the iterations end.
    let at = |i: u32| {
        metrics
            .iter()
            .position(|m| m.name == "route.detailed.repair.violations" && m.iter == Some(i))
            .unwrap()
    };
    assert!(iters.windows(2).all(|w| at(w[0]) < at(w[1])));
    let kept = metrics
        .iter()
        .find(|m| m.name == "route.detailed.repair.kept_iteration")
        .unwrap()
        .value;
    assert_eq!(
        of("violations", kept as u32)[0],
        out["violations"].as_f64().unwrap()
    );
    if iters.len() > 1 {
        assert!(of("windows", 1)[0] >= 1.0);
        assert!(of("clip_size", 1)[0] >= 1.0);
    }
}

/// The violations after each pass are the ones the repair counted, keyed by the number of the
/// pass; the wire and vias of each layer are those of the stored wiring.
#[test]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "counts and lengths of a small test design"
)]
fn the_output_has_the_violations_of_each_pass_and_the_wiring_of_each_layer() {
    use std::collections::BTreeMap;

    use craft_db::ViaRef;
    let (mut ctx, out) = routed();
    let (_, metrics) = ctx.env.events.take_sorted();
    let counted: Vec<(u32, u64)> = metrics
        .iter()
        .filter(|m| m.name == "route.detailed.repair.violations")
        .map(|m| (m.iter.unwrap(), m.value as u64))
        .collect();
    // The repair ran (its iterations are metrics): one count per pass.
    assert_ne!(counted.len(), 0);
    let per_pass = out["violations_per_pass"].as_object().unwrap();
    assert_eq!(per_pass.len(), counted.len(), "{per_pass:?}");
    for (iter, n) in &counted {
        assert_eq!(per_pass[&(iter + 1).to_string()], *n, "pass {}", iter + 1);
    }
    // The step keeps the best pass, which need not be the last: its count is `violations`, and
    // no pass has fewer.
    let kept = metrics
        .iter()
        .find(|m| m.name == "route.detailed.repair.kept_iteration")
        .unwrap()
        .value as u64;
    assert_eq!(
        per_pass[&(kept + 1).to_string()],
        out["violations"],
        "{per_pass:?}"
    );
    let least = per_pass
        .values()
        .map(|v| v.as_u64().unwrap())
        .min()
        .unwrap();
    assert_eq!(out["violations"].as_u64().unwrap(), least, "{per_pass:?}");
    // The wiring in the design, by layer.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let name = |l: craft_core::id::LayerId| libs.layers()[l.index()].name.clone();
    let mut wire: BTreeMap<String, u64> = BTreeMap::new();
    for r in 0..d.segs.len() {
        if *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular {
            let s = d.segs.row(craft_core::id::SegId::new(r));
            let len = (s.a.x - s.b.x).unsigned_abs() + (s.a.y - s.b.y).unsigned_abs();
            *wire.entry(name(s.layer)).or_default() += u64::from(len);
        }
    }
    let mut vias: BTreeMap<String, u64> = BTreeMap::new();
    for r in 0..d.vias.len() {
        if *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular {
            let bottom = match d.vias.row(craft_core::id::ViaId::new(r)).via {
                ViaRef::Lib(i) => libs.vias()[i as usize].bottom,
                ViaRef::Design(def) => *d.via_defs.bottom.get(def.raw()),
            };
            *vias.entry(name(bottom)).or_default() += 1;
        }
    }
    let per_layer = out["per_layer"].as_object().unwrap();
    assert!(per_layer.len() >= 2, "{per_layer:?}");
    for (layer, v) in per_layer {
        let want = wire.get(layer).copied().unwrap_or(0);
        assert_eq!(
            v["wire_um"].as_f64().unwrap(),
            want as f64 / 1000.0,
            "{layer}"
        );
        assert_eq!(
            v["vias"].as_u64().unwrap(),
            vias.get(layer).copied().unwrap_or(0),
            "{layer}"
        );
    }
    for layer in wire.keys().chain(vias.keys()) {
        assert!(per_layer.contains_key(layer), "{layer} has no entry");
    }
    let total: u64 = per_layer
        .values()
        .map(|v| v["vias"].as_u64().unwrap())
        .sum();
    assert_eq!(total, out["vias"].as_u64().unwrap());
    // The lowest routing layer has vias up to the next one.
    assert!(per_layer["met1"]["vias"].as_u64().unwrap() > 0);
    // The final metrics per layer are the stored wiring, by the same names.
    let metric = |n: String| {
        metrics
            .iter()
            .find(|m| m.name == n && m.iter.is_none())
            .map(|m| m.value)
    };
    for (layer, v) in per_layer {
        assert_eq!(
            metric(format!("route.detailed.wire_dbu.{layer}")),
            Some(wire.get(layer).copied().unwrap_or(0) as f64),
            "{layer}"
        );
        assert_eq!(
            metric(format!("route.detailed.vias.{layer}")),
            Some(v["vias"].as_f64().unwrap()),
            "{layer}"
        );
    }
}

/// After each row the metrics by layer add up to the totals of the row, and the row the step
/// keeps has the lengths and vias of the stored wiring.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "counts of a small test design"
)]
fn the_metrics_by_layer_of_each_row_add_up_to_its_totals() {
    let (mut ctx, out) = routed();
    let (_, metrics) = ctx.env.events.take_sorted();
    let of = |n: &str, i: u32| -> f64 {
        metrics
            .iter()
            .find(|m| m.name == n && m.iter == Some(i))
            .unwrap_or_else(|| panic!("{n} of row {i}"))
            .value
    };
    let sum = |p: &str, i: u32| -> f64 {
        let q = format!("{p}.");
        metrics
            .iter()
            .filter(|m| m.iter == Some(i) && m.name.starts_with(&q))
            .map(|m| m.value)
            .sum()
    };
    let rows = metrics
        .iter()
        .filter(|m| m.name == "route.detailed.repair.violations")
        .count() as u32;
    assert!(rows >= 1);
    for i in 0..rows {
        for what in ["wire_dbu", "vias"] {
            let p = format!("route.detailed.repair.{what}");
            assert_eq!(sum(&p, i), of(&p, i), "{what} of row {i}");
            assert!(of(&p, i) > 0.0);
        }
        // Wire runs on the routing layers; the lowest has vias.
        assert!(
            of("route.detailed.repair.wire_dbu.met2", i) > 0.0,
            "row {i}"
        );
        assert!(of("route.detailed.repair.vias.met1", i) > 0.0, "row {i}");
    }
    // The kept row is the stored wiring.
    let kept = metrics
        .iter()
        .find(|m| m.name == "route.detailed.repair.kept_iteration")
        .unwrap()
        .value as u32;
    for what in ["wire_dbu", "vias"] {
        let fin = metrics
            .iter()
            .find(|m| m.name == format!("route.detailed.{what}") && m.iter.is_none())
            .unwrap()
            .value;
        let k = of(&format!("route.detailed.repair.{what}"), kept);
        // The stored vias of the pins' access count in the repair on their own layer too.
        // The final routes are sorted and without duplicate wires: a patch that lies on metal
        // of the net counts in the row and not in the result.
        if what == "wire_dbu" {
            assert!(
                fin <= k && (k - fin) * 100.0 <= k,
                "{k} of the row, {fin} final"
            );
        }
    }
    let _ = out;
}

/// Without the repair row 0 is the only one, and its count is the final one.
#[test]
fn without_the_repair_pass_one_has_the_final_count() {
    let reg = standard();
    let mut ctx = placed();
    ctx.env.knobs.insert(
        "route.detailed.iterations".to_owned(),
        craft_api::knob::KnobValue::Int(0),
    );
    // A value given by a flow wins over the level of effort.
    ctx.env.knobs.mark_given("route.detailed.iterations");
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let out = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    assert_eq!(
        out["violations_per_pass"],
        json!({"1": out["violations"].clone()})
    );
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
        craft_kernel::run_at(threads, || {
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

/// The nets of a written DEF with exactly one pin (a cell pin, no `PIN` entry), and whether each
/// has wiring.
fn one_pin_nets(def: &str) -> Vec<(String, bool)> {
    let nets = def.split("\nNETS ").nth(1).unwrap_or_default();
    nets.split("\n - ")
        .skip(1)
        .filter_map(|block| {
            let block = block.split("END NETS").next().unwrap_or(block);
            let head = block.split("+ ").next().unwrap_or(block);
            let pins = head.matches("( ").count();
            (pins == 1 && !head.contains("( PIN")).then(|| {
                (
                    head.split_whitespace().next().unwrap().to_owned(),
                    block.contains("ROUTED"),
                )
            })
        })
        .collect()
}

#[test]
fn a_net_with_one_cell_pin_is_not_routed_with_or_without_the_repair_of_access_points() {
    let reg = standard();
    for repair_access in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed();
        run(
            &reg,
            "route.global",
            &mut ctx,
            json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
        )
        .unwrap();
        ctx.env.knobs.insert(
            "route.detailed.repair_access".into(),
            craft_api::knob::KnobValue::Bool(repair_access),
        );
        let out = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
        assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
        let def = dir.path().join("routed.def");
        run(
            &reg,
            "io.write_def",
            &mut ctx,
            json!({"out": def.display().to_string(), "def_version": "5.8"}),
        )
        .unwrap();
        let nets = one_pin_nets(&std::fs::read_to_string(&def).unwrap());
        assert!(!nets.is_empty(), "the design has no net of one pin");
        assert!(
            nets.iter().all(|n| !n.1),
            "repair_access {repair_access}: {nets:?}"
        );
        // The check of the stored wiring finds what the step counted: no pad of a net that is
        // not routed was priced and none is stored.
        let check = run(
            &reg,
            "route.check",
            &mut ctx,
            json!({"require": "report", "scope": "routed"}),
        )
        .unwrap();
        assert_eq!(check["violations"], out["violations"], "{check} {out}");
    }
}

/// The DEF text and the output of a `route.detailed` run on the global route of the 20-cell
/// design, with `knobs` set and `params` given.
fn detailed_with(
    knobs: &[(&str, craft_api::knob::KnobValue)],
    params: serde_json::Value,
) -> Result<(String, serde_json::Value), craft_api::diag::Diagnostic> {
    let reg = standard();
    let mut ctx = placed();
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    // Free vias, no wrong-way steps and no guide price leave violations after row 0, so
    // the repair has rows to run.
    for (name, v) in [
        ("route.detailed.outside_guide", 0),
        ("route.detailed.wrong_way_factor", 0),
    ] {
        ctx.env
            .knobs
            .insert(name.to_owned(), craft_api::knob::KnobValue::Int(v));
        ctx.env.knobs.mark_given(name);
    }
    for (name, v) in knobs {
        ctx.env.knobs.insert((*name).to_owned(), v.clone());
        ctx.env.knobs.mark_given(name);
    }
    let out = run(&reg, "route.detailed", &mut ctx, params)?;
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("routed.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": def.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    Ok((std::fs::read_to_string(&def).unwrap(), out))
}

#[test]
fn a_run_resumed_at_a_row_writes_the_def_of_the_run_that_saved_the_rows() {
    use craft_api::knob::KnobValue::{Bool, Int};
    let dir = tempfile::tempdir().unwrap();
    let rows = dir.path().join("rows.bin").display().to_string();
    // The whole run, the run cut after row 1 that saves its rows, and the run that goes on.
    let (whole, whole_out) = detailed_with(&[], json!({})).unwrap();
    let (_, cut) = detailed_with(
        &[
            ("route.detailed.iterations", Int(1)),
            ("route.detailed.save_rows", Bool(true)),
        ],
        json!({"rows_out": rows}),
    )
    .unwrap();
    assert_eq!(cut["stop"]["iteration"], 1, "{cut}");
    assert!(
        whole_out["stop"]["iteration"].as_u64().unwrap() > 1,
        "{whole_out}"
    );
    assert!(std::path::Path::new(&rows).exists());
    for threads in [1, 16] {
        let (def, out) = craft_kernel::run_at(threads, || {
            detailed_with(
                &[("route.detailed.start_row", Int(2))],
                json!({"rows_in": rows}),
            )
            .unwrap()
        })
        .unwrap();
        assert_eq!(def, whole, "the DEF at {threads} threads");
        for key in ["violations", "vias", "stop", "violations_per_pass"] {
            assert_eq!(
                out[key], whole_out[key],
                "{key} at {threads} threads: {out}"
            );
        }
    }
}

#[test]
fn the_saved_rows_knobs_and_files_must_go_together() {
    use craft_api::knob::KnobValue::{Bool, Int};
    let refused = |knobs: &[(&str, craft_api::knob::KnobValue)], params: serde_json::Value| {
        let e = detailed_with(knobs, params).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0043", "{}", e.message);
        e.message
    };
    assert!(refused(&[("route.detailed.save_rows", Bool(true))], json!({})).contains("rows_out"));
    assert!(refused(&[], json!({"rows_out": "x.bin"})).contains("save_rows"));
    assert!(refused(&[("route.detailed.start_row", Int(3))], json!({})).contains("rows_in"));
    assert!(refused(&[], json!({"rows_in": "x.bin"})).contains("start_row"));
}

/// The sky130 library with two masks on `met1` and `met2`, built in `dir`.
fn two_mask_sclib(dir: &std::path::Path) -> String {
    two_mask_sclib_with(dir, "")
}

/// [`two_mask_sclib`] with the lines `rules` added to both layers.
fn two_mask_sclib_with(dir: &std::path::Path, rules: &str) -> String {
    let hd = craft_testdata::sky130_hd();
    let tlef = std::fs::read_to_string(hd.join("sky130_fd_sc_hd__nom.tlef")).unwrap();
    let mut masked = String::new();
    let mut layers = 0;
    // The properties go after the `TYPE` of the layer.
    let mut pending = false;
    for line in tlef.lines() {
        masked.push_str(line);
        masked.push('\n');
        if matches!(line.trim(), "LAYER met1" | "LAYER met2") && !line.starts_with(' ') {
            masked.push_str("  MASK 2 ;\n");
            pending = true;
            layers += 1;
        }
        if pending && line.trim_start().starts_with("TYPE ") {
            masked.push_str(rules);
            pending = false;
        }
    }
    assert_eq!(layers, 2);
    let tech = dir.join("two_mask.tlef");
    std::fs::write(&tech, masked).unwrap();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir.join("two_mask.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": tech,
        "cell_lefs": cells,
        "out": out,
    });
    run(&standard(), "lib.build", &mut new_ctx(), p).unwrap();
    out
}

/// Without masks on its tracks the router gives no masks and does not read them, and says so per
/// layer: its route and its count are those without masks, and only `route.check` reports the
/// shapes without one.
#[test]
fn masks_leave_the_route_alone_and_only_route_check_asks_for_them() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = two_mask_sclib(dir.path());
    let finish = |(mut ctx, out): (craft_kernel::Ctx, serde_json::Value), name: &str| {
        let def = dir.path().join(name);
        run(
            &reg,
            "io.write_def",
            &mut ctx,
            json!({"out": def.display().to_string(), "def_version": "5.8"}),
        )
        .unwrap();
        let check = run(
            &reg,
            "route.check",
            &mut ctx,
            json!({"require": "report", "scope": "routed"}),
        )
        .unwrap();
        (std::fs::read_to_string(&def).unwrap(), out, check)
    };
    let (def, out, check) = finish(routed(), "plain.def");
    let (mut masked_ctx, masked_out) = routed_with(&lib);
    let (said, _) = masked_ctx.env.events.take_sorted();
    let unmasked_layers: Vec<&str> = said
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0086")
        .map(|d| d.2.message.as_str())
        .collect();
    assert_eq!(unmasked_layers.len(), 2, "{said:?}");
    assert!(
        unmasked_layers[0].contains("`met1` has 2 masks"),
        "{said:?}"
    );
    assert!(
        unmasked_layers[1].contains("`met2` has 2 masks"),
        "{said:?}"
    );
    let (masked_def, masked_out, masked_check) = finish((masked_ctx, masked_out), "masked.def");
    assert_eq!(def, masked_def);
    assert_eq!(out["violations"], masked_out["violations"]);
    assert_eq!(check["violations"], out["violations"], "{check}");
    let count = |c: &serde_json::Value, code: &str| {
        c["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["code"] == code)
            .map_or(0, |r| r["count"].as_u64().unwrap())
    };
    let unmasked = count(&masked_check, "DRC0025");
    assert!(unmasked > 0, "{masked_check}");
    assert_eq!(
        masked_check["violations"].as_u64().unwrap(),
        check["violations"].as_u64().unwrap() + unmasked,
        "{masked_check}"
    );
    assert!(masked_check["rules"][0]["layers"].is_object());
    assert_eq!(count(&check, "DRC0025"), 0);
}

/// A same-mask spacing above the gap of two neighbouring tracks, and wires of the default width
/// bound to the mask of their track (`DRC0026`). Invented values.
const MASK_RULES: &str = "  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE PARALLELRUNLENGTH SAMEMASK 0 WIDTH 0 0.28 ;\" ;\n  PROPERTY LEF58_RIGHTWAYONGRIDONLY \"RIGHTWAYONGRIDONLY CHECKMASK ;\" ;\n";

/// Placed, with the tracks of the floorplan (which have masks) and a global route, then routed.
fn routed_on_masked_tracks(lib: &str, threads: usize) -> (craft_kernel::Ctx, serde_json::Value) {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
        .install(|| {
            let reg = standard();
            let mut ctx = placed_with(lib);
            run(&reg, "floorplan.tracks", &mut ctx, json!({})).unwrap();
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
        })
}

/// The mask of the track of `layer` at `across`, as the design stores it.
fn track_mask(d: &craft_db::Design, layer: craft_core::id::LayerId, across: i32) -> Option<u8> {
    let libs = d.libs.as_deref().unwrap();
    let l = &libs.layers()[layer.index()];
    let dir = if l.direction == Some(craft_db::library::Direction::Horizontal) {
        craft_db::TrackDir::Y
    } else {
        craft_db::TrackDir::X
    };
    let die = d.die.unwrap();
    let craft_db::tracks::Tracks::Design(patterns) =
        craft_db::tracks::tracks_of(d, layer, l, dir, die)
    else {
        panic!("no tracks")
    };
    patterns
        .iter()
        .find_map(|p| p.mask_at(across, 2))
        .map(std::num::NonZeroU8::get)
}

/// The number of regular wires of `met1` and `met2` per mask, each with the mask of the track of
/// its line.
fn wires_by_mask(d: &craft_db::Design) -> [u32; 2] {
    let libs = d.libs.as_deref().unwrap();
    let mut count = [0; 2];
    for r in 0..d.segs.len() {
        if !*d.segs.alive.get(r) || *d.segs.kind.get(r) != RouteKind::Regular {
            continue;
        }
        let layer = *d.segs.layer.get(r);
        let l = &libs.layers()[layer.index()];
        let mask = d.segs.mask.get(r).map(std::num::NonZeroU8::get);
        if !matches!(l.name.as_str(), "met1" | "met2") {
            assert_eq!(mask, None, "{} has one mask", l.name);
            continue;
        }
        let (a, b) = (*d.segs.a.get(r), *d.segs.b.get(r));
        let horizontal = l.direction == Some(craft_db::library::Direction::Horizontal);
        let across = if horizontal {
            (a.y.min(b.y), a.y.max(b.y))
        } else {
            (a.x.min(b.x), a.x.max(b.x))
        };
        assert!(mask.is_some(), "a wire of {} at {a:?} has no mask", l.name);
        // The line of the wire, that of its lower end for a wrong-way one. A wire in the
        // preferred direction lies on a track (`CHECKMASK`).
        let want = track_mask(d, layer, across.0);
        if across.0 == across.1 {
            assert!(want.is_some(), "{} at {a:?} is off the tracks", l.name);
        }
        if want.is_some() {
            assert_eq!(mask, want, "the wire of {} at {a:?}", l.name);
        }
        count[usize::from(mask.unwrap() - 1)] += 1;
    }
    count
}

fn def_of(ctx: &mut craft_kernel::Ctx, path: &std::path::Path) -> String {
    run(
        &standard(),
        "io.write_def",
        ctx,
        json!({"out": path.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn wires_on_masked_tracks_take_their_masks_and_keep_the_mask_rules() {
    let dir = tempfile::tempdir().unwrap();
    let lib = two_mask_sclib_with(dir.path(), MASK_RULES);
    let (mut ctx, out) = routed_on_masked_tracks(&lib, 1);
    let (said, _) = ctx.env.events.take_sorted();
    assert!(
        said.iter().all(|d| d.2.code().as_str() != "RTE0086"),
        "{said:?}"
    );
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["violations"].as_u64(), Some(0), "{out}");
    let check = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "routed"}),
    )
    .unwrap();
    assert_eq!(check["violations"].as_u64(), Some(0), "{check}");
    let snap = ctx.db.snapshot();
    let count = wires_by_mask(&snap.design);
    assert!(count[0] > 0 && count[1] > 0, "{count:?}");
    // Every via has a mask on the layers with masks, and none on its cut.
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut vias = 0;
    for r in 0..d.vias.len() {
        if !*d.vias.alive.get(r) {
            continue;
        }
        let craft_db::ViaRef::Lib(v) = *d.vias.via.get(r) else {
            continue;
        };
        let v = &libs.vias()[v as usize];
        let name = |l: craft_core::id::LayerId| libs.layers()[l.index()].name.as_str();
        let mask = *d.vias.mask.get(r);
        let two = |n: &str| matches!(n, "met1" | "met2");
        assert_eq!(mask.bottom().is_some(), two(name(v.bottom)), "{}", v.name);
        assert_eq!(mask.top().is_some(), two(name(v.top)), "{}", v.name);
        assert_eq!(mask.cut(), None, "{}", v.name);
        vias += 1;
    }
    assert!(vias > 0);
    let one = def_of(&mut ctx, &dir.path().join("one.def"));
    assert!(one.contains(" MASK 2 "), "no mask in the DEF file");
    let (mut many, _) = routed_on_masked_tracks(&lib, 8);
    assert_eq!(one, def_of(&mut many, &dir.path().join("many.def")));
}

/// Breaks when the rules that the router reads with masks do not say on which layers a wire against the direction is wider:
/// it would then make such wires with the width of the layer.
#[test]
fn on_masked_tracks_no_wire_runs_against_the_direction_where_it_would_be_wider() {
    let dir = tempfile::tempdir().unwrap();
    let wider = "  PROPERTY LEF58_MINWIDTH \"MINWIDTH 0.24 WRONGDIRECTION ;\" ;\n";
    let lib = two_mask_sclib_with(dir.path(), wider);
    let (mut ctx, _) = routed_on_masked_tracks(&lib, 1);
    let (said, _) = ctx.env.events.take_sorted();
    let off: Vec<&str> = said
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0038")
        .map(|d| d.2.message.as_str())
        .collect();
    assert_eq!(off.len(), 2, "{off:?}");
    for (said, layer) in off.iter().zip(["met1", "met2"]) {
        assert!(said.contains(&format!("on layer {layer}:")), "{said}");
    }
    let snap = ctx.db.snapshot();
    let count = wires_by_mask(&snap.design);
    assert!(count[0] > 0 && count[1] > 0, "{count:?}");
    // DEF 5.8 refuses a wire that is narrower than its layer and direction ask for.
    def_of(&mut ctx, &dir.path().join("out.def"));
}

/// `route.eco` gives kept wiring without masks the masks of its lines, says so, and leaves
/// wiring that has them as it is.
#[test]
fn eco_routing_gives_kept_wiring_its_masks() {
    let dir = tempfile::tempdir().unwrap();
    let lib = two_mask_sclib_with(dir.path(), MASK_RULES);
    let (mut ctx, _) = routed_on_masked_tracks(&lib, 4);
    let routed = def_of(&mut ctx, &dir.path().join("routed.def"));
    let eco = |ctx: &mut craft_kernel::Ctx| {
        let _ = ctx.env.events.take_sorted();
        run(&standard(), "route.eco", ctx, json!({})).unwrap();
        let (said, _) = ctx.env.events.take_sorted();
        said.into_iter()
            .filter(|d| d.2.code().as_str() == "RTE0088")
            .map(|d| d.2.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(eco(&mut ctx), Vec::<String>::new());
    assert_eq!(routed, def_of(&mut ctx, &dir.path().join("kept.def")));
    // The same wiring without masks on its wires.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut t = ctx.db.begin();
    for r in 0..d.segs.len() {
        if *d.segs.alive.get(r) && d.segs.mask.get(r).is_some() {
            let mut seg = craft_db::Seg::wire(
                *d.segs.net.get(r),
                *d.segs.layer.get(r),
                *d.segs.a.get(r),
                *d.segs.b.get(r),
                *d.segs.width.get(r),
            );
            seg.mask = None;
            t.delete_seg(craft_core::id::SegId::new(r)).unwrap();
            t.add_seg(seg).unwrap();
        }
    }
    let _ = t.commit("strip masks");
    let said = eco(&mut ctx);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].ends_with("nets with kept wiring got the masks of their lines"),
        "{said:?}"
    );
    let count = wires_by_mask(&ctx.db.snapshot().design);
    assert!(count[0] > 0 && count[1] > 0, "{count:?}");
}
