//! `route.estimate` on the 20-cell sky130 DEF: the pin layer note, the wirelength against the
//! half-perimeter, the map file, coarsening, the layer errors and the thread count.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test code")]

use craft_api::knob::{KnobValue, Knobs as _};
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn placed(dir: &std::path::Path) -> craft_kernel::Ctx {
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

fn estimate(ctx: &mut craft_kernel::Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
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
    let by_layer: u64 = layers.iter().map(|l| l["vias"].as_u64().unwrap()).sum();
    assert_eq!(by_layer, out["vias"].as_u64().unwrap());
    // Every net has a pin stack up to met1 (the pins are on li1), the lowest layer.
    assert!(layers[0]["vias"].as_u64().unwrap() >= out["nets_routed"].as_u64().unwrap());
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
    let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    let cells = out["columns"].as_u64().unwrap() * out["rows"].as_u64().unwrap();
    assert_eq!(lines.len() as u64, cells + 1);
    assert!(text.contains("\n# directions\th\tv\th\n"), "{text}");
    assert_eq!(
        lines[0],
        "column\trow\tx\ty\tdemand\tcapacity\tmet1\tmet2\tmet3\tmet1.demand\tmet2.demand\tmet3.demand"
    );
    let mut total = 0_i64;
    for l in &lines[1..] {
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

/// The output, the map and the net file have the same bytes at 1 and 8 threads.
#[test]
fn the_estimate_does_not_depend_on_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let mut texts = Vec::new();
    for threads in [1, 8] {
        let mut ctx = placed(dir.path());
        let map = dir.path().join(format!("map{threads}.tsv"));
        let nets = dir.path().join(format!("nets{threads}.tsv"));
        let p = json!({"tile_um": 1.0, "min_layer": "met1", "max_layer": "met5",
                       "map_out": map.display().to_string(),
                       "nets_out": nets.display().to_string()});
        let out = craft_kernel::run_at(threads, || estimate(&mut ctx, p.clone())).unwrap();
        texts.push((
            out.unwrap(),
            std::fs::read_to_string(&map).unwrap(),
            std::fs::read_to_string(&nets).unwrap(),
        ));
    }
    assert_eq!(texts[0], texts[1]);
}

/// The net file has one line per net with a tree edge, its columns sum to the totals of the
/// output, and the run length is the grid length plus one grid cell side per run.
#[test]
fn the_net_file_lists_every_routed_net_and_sums_to_the_totals() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let nets = dir.path().join("nets.tsv");
    let out = estimate(
        &mut ctx,
        json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3",
               "nets_out": nets.display().to_string()}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&nets).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "# lengths in DBU at 1000 per um; grid cell side 2000 DBU"
    );
    assert_eq!(
        lines[1],
        "net\tpins\tedges\tlength\tgrid_length\truns\tvias\tmet1\tmet2\tmet3"
    );
    let rows = &lines[2..];
    assert_eq!(rows.len() as u64, out["nets_routed"].as_u64().unwrap());
    let mut sums = [0_u64; 9];
    for l in rows {
        let w: Vec<&str> = l.split('\t').collect();
        assert_eq!(w.len(), 10, "{l}");
        let v: Vec<u64> = w[1..].iter().map(|x| x.parse().unwrap()).collect();
        // The layers of the grid length sum to it.
        assert_eq!(v[3], v[6] + v[7] + v[8], "{l}");
        for (s, x) in sums.iter_mut().zip(&v) {
            *s += x;
        }
    }
    let clk = rows.iter().find(|l| l.starts_with("clk\t")).unwrap();
    assert!(clk.starts_with("clk\t5\t"), "{clk}");
    #[allow(clippy::cast_precision_loss, reason = "lengths in DBU")]
    let um = |v: u64| v as f64 / 1000.0;
    assert_eq!(sums[1], out["tree_edges"].as_u64().unwrap());
    assert!((um(sums[2]) - out["wirelength_um"].as_f64().unwrap()).abs() < 1e-9);
    assert!((um(sums[3]) - out["grid_wirelength_um"].as_f64().unwrap()).abs() < 1e-9);
    assert_eq!(sums[4], out["runs"].as_u64().unwrap());
    assert!(sums[4] > 0);
    assert_eq!(sums[5], out["vias"].as_u64().unwrap());
    let run = out["run_wirelength_um"].as_f64().unwrap();
    assert!((run - um(sums[3] + 2000 * sums[4])).abs() < 1e-9, "{run}");
    let (_, metrics) = ctx.env.events.take_sorted();
    let get = |n: &str| metrics.iter().find(|m| m.name == n).unwrap().value;
    assert_eq!(get("route.estimate.runs"), out["runs"].as_f64().unwrap());
    assert_eq!(get("route.estimate.run_wirelength_um"), run);
}

#[test]
fn the_weight_of_a_layer_moves_wire_up_and_a_dear_via_keeps_it_low() {
    let layer_wire = |weight: f64, via: f64| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(dir.path());
        ctx.env.knobs.insert(
            "route.estimate.layer_r_weight".into(),
            KnobValue::Float(weight),
        );
        ctx.env
            .knobs
            .insert("route.estimate.via_gcells".into(), KnobValue::Float(via));
        let out = estimate(
            &mut ctx,
            json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
        )
        .unwrap();
        let (diags, _) = ctx.env.events.take_sorted();
        assert!(
            !diags.iter().any(|d| d.2.code().as_str() == "RTE0033"),
            "the library has every resistance: {diags:?}"
        );
        out["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["wirelength_um"].as_f64().unwrap())
            .collect::<Vec<f64>>()
    };
    let upper = |v: &[f64]| v[2..].iter().sum::<f64>();
    let flat = layer_wire(0.0, 0.1);
    let weighted = layer_wire(50.0, 0.1);
    // `met1` carries the static demand of the pins, so the flat wire may use `met3` too, never
    // the two layers above it.
    assert_eq!(flat[3..].iter().sum::<f64>(), 0.0, "{flat:?}");
    assert!(upper(&weighted) > 100.0, "{weighted:?}");
    assert!(weighted[0] < flat[0], "{weighted:?} {flat:?}");
    // A via that costs more than the wire saves keeps the same wire low.
    let dear = layer_wire(50.0, 100.0);
    assert_eq!(dear[3..].iter().sum::<f64>(), 0.0, "{dear:?}");
}

#[test]
fn the_reserve_takes_free_tracks_from_the_chosen_layers_and_notes_it() {
    let p = json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"});
    let run_with = |max: f64, layers: &[&str]| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(dir.path());
        let k = &mut ctx.env.knobs;
        k.insert("route.estimate.reserve_max".into(), KnobValue::Float(max));
        k.insert(
            "route.estimate.reserve_min".into(),
            KnobValue::Float(if max >= 1.0 { 1.0 } else { 0.5 }),
        );
        k.insert(
            "route.estimate.reserve_layers".into(),
            KnobValue::List(layers.iter().map(|s| (*s).to_owned()).collect()),
        );
        let out = estimate(&mut ctx, p.clone());
        let (diags, _) = ctx.env.events.take_sorted();
        let codes: Vec<String> = diags
            .iter()
            .map(|d| d.2.code().as_str().to_owned())
            .collect();
        (out, codes)
    };
    let cap = |v: &Value, l: usize| v["layers"][l]["capacity_um"].as_f64().unwrap();
    let (off, codes) = run_with(1.0, &[]);
    let off = off.unwrap();
    assert!(!codes.iter().any(|c| c == "RTE0034"), "{codes:?}");
    let (all, codes) = run_with(0.9, &[]);
    let all = all.unwrap();
    assert!(codes.iter().any(|c| c == "RTE0034"), "{codes:?}");
    for l in 1..5 {
        assert!(cap(&all, l) < cap(&off, l), "layer {l}");
        assert!(cap(&all, l) >= 0.5 * cap(&off, l), "layer {l}");
    }
    // The layer pins land on takes static demand instead of the reserve.
    assert_eq!(cap(&all, 0), cap(&off, 0));
    // Only met2 and met3: the others keep every free track.
    let (some, _) = run_with(0.9, &["met2", "met3"]);
    let some = some.unwrap();
    for l in [0, 3, 4] {
        assert_eq!(cap(&some, l), cap(&off, l), "layer {l}");
    }
    for l in [1, 2] {
        assert!(cap(&some, l) < cap(&off, l), "layer {l}");
    }
    let (bad, _) = run_with(0.9, &["met9"]);
    let e = bad.unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0035");
    assert!(e.message.contains("met9"), "{}", e.message);
}

#[test]
fn the_reserve_derates_the_gcells_once_and_the_edges_come_after() {
    // A uniform reserve of 0.5 on every layer: each free track count is halved once, then the
    // edge takes the smaller of its two GCells. Applied twice the capacity would be a quarter.
    let p = |map: &std::path::Path| {
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5",
               "map_out": map.display().to_string()})
    };
    let run_with = |max: f64| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(dir.path());
        let k = &mut ctx.env.knobs;
        k.insert("route.estimate.reserve_max".into(), KnobValue::Float(max));
        k.insert("route.estimate.reserve_min".into(), KnobValue::Float(max));
        let map = dir.path().join("map.tsv");
        let out = estimate(&mut ctx, p(&map)).unwrap();
        (out, std::fs::read_to_string(&map).unwrap())
    };
    let cap = |v: &Value, l: usize| v["layers"][l]["capacity_um"].as_f64().unwrap();
    let (off, off_map) = run_with(1.0);
    let (half, half_map) = run_with(0.5);
    for l in 1..5 {
        let ratio = cap(&half, l) / cap(&off, l);
        assert!((ratio - 0.5).abs() < 0.01, "layer {l}: {ratio}");
    }
    assert_eq!(
        cap(&half, 0),
        cap(&off, 0),
        "met1 takes static demand, no reserve"
    );
    // The map holds the edge view: the free tracks of every edge, 0 in the first column of a
    // horizontal layer; each edge of the derated map is a half of the edge without reserve, to
    // a rounding step.
    let rows = |t: &str| -> Vec<Vec<f64>> {
        t.lines()
            .filter(|l| !l.starts_with('#'))
            .skip(1)
            .map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect())
            .collect()
    };
    let (a, b) = (rows(&off_map), rows(&half_map));
    assert_eq!(a.len(), b.len());
    let mut first_col = 0;
    for (x, y) in a.iter().zip(&b) {
        if x[0] == 0.0 {
            first_col += 1;
            // Layer 0 (met1) is horizontal: its first column holds no edge.
            assert_eq!(x[6], 0.0);
            assert_eq!(y[6], 0.0);
        }
        assert_eq!(y[6], x[6], "met1 has no reserve");
        for l in 7..11 {
            assert!(y[l] <= x[l] / 2.0 + 1.0, "{} {}", y[l], x[l]);
            assert!(y[l] >= x[l] / 2.0 - 2.0, "{} {}", y[l], x[l]);
        }
    }
    assert!(first_col > 0);
}

#[test]
fn a_reserve_minimum_above_the_maximum_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let k = &mut ctx.env.knobs;
    k.insert("route.estimate.reserve_max".into(), KnobValue::Float(0.6));
    k.insert("route.estimate.reserve_min".into(), KnobValue::Float(0.8));
    let e = estimate(
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0036");
    assert!(
        e.message.contains("(0.8)") && e.message.contains("(0.6)"),
        "{}",
        e.message
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one run checked against the map file; small counts"
)]
fn the_estimate_reports_the_ratios_and_the_use_of_each_layer() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let hp = run(
        &standard(),
        "place.check",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    let map = dir.path().join("map.tsv");
    let _ = ctx.env.events.take_sorted();
    let out = estimate(
        &mut ctx,
        json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met2",
               "map_out": map.display().to_string()}),
    )
    .unwrap();
    let (diags, metrics) = ctx.env.events.take_sorted();
    // The wire is the HPWL of `place.check`; the ratios are lengths over the usable capacity.
    let hpwl = out["hpwl_um"].as_f64().unwrap();
    assert_eq!(hpwl, hp["hpwl_um"].as_f64().unwrap());
    let (cap, demand) = (
        out["capacity_um"].as_f64().unwrap(),
        out["demand_um"].as_f64().unwrap(),
    );
    assert_eq!(out["wire_ratio"].as_f64().unwrap(), hpwl / cap);
    assert_eq!(out["demand_ratio"].as_f64().unwrap(), demand / cap);
    assert_eq!(out["detour_factor"].as_f64().unwrap(), demand / hpwl);
    // 32 met1 tracks over 29.9 um and 65 met2 tracks over 10.88 um (the TRACKS lines).
    let raw = out["raw_capacity_um"].as_f64().unwrap();
    assert!((raw - (32.0 * 29.9 + 65.0 * 10.88)).abs() < 1e-9, "{raw}");
    // The per-layer use from the map file: demand over the free track length of each edge.
    let text = std::fs::read_to_string(&map).unwrap();
    let extent: Vec<i64> = text
        .lines()
        .find(|l| l.starts_with("# extent"))
        .unwrap()
        .split('\t')
        .nth(1)
        .unwrap()
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    let side = out["gcell_dbu"].as_i64().unwrap();
    let frac = f64::from(1_u32 << sc_grid::capacity::TRACK_FRAC_BITS);
    let rows: Vec<Vec<i64>> = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .skip(1)
        .map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect())
        .collect();
    for (l, horizontal) in [(0_usize, true), (1, false)] {
        let mut uses: Vec<f64> = Vec::new();
        for r in &rows {
            let (x, y) = (r[2], r[3]);
            let along = if horizontal {
                side.min(extent[0] - x)
            } else {
                side.min(extent[1] - y)
            };
            let free = r[6 + l] as f64 / frac * along as f64;
            if free > 0.0 {
                uses.push(r[8 + l] as f64 / free);
            }
        }
        uses.sort_by(f64::total_cmp);
        let n = uses.len();
        let layer = &out["layers"][l];
        assert_eq!(layer["peak_use"].as_f64().unwrap(), uses[n - 1]);
        // The smallest value that at least 95 percent of the GCells do not exceed.
        let p95 = uses[(n * 95).div_ceil(100) - 1];
        assert!(
            (layer["p95_use"].as_f64().unwrap() - p95).abs() < 1e-12,
            "layer {l}"
        );
        let (d, c) = (
            layer["demand_um"].as_f64().unwrap(),
            layer["capacity_um"].as_f64().unwrap(),
        );
        assert_eq!(layer["demand_ratio"].as_f64().unwrap(), d / c);
    }
    // One summary note and one note per layer, with the metric of each ratio.
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0045")
        .collect();
    assert_eq!(n.len(), 1);
    assert!(
        n[0].2.message.starts_with(&format!(
            "wire ratio {:.4} (HPWL {hpwl:.0} um), demand ratio {:.4}",
            hpwl / cap,
            demand / cap
        )),
        "{}",
        n[0].2.message
    );
    let layers: Vec<_> = diags
        .iter()
        .filter(|d| d.2.code().as_str() == "RTE0046")
        .map(|d| d.2.message.clone())
        .collect();
    assert_eq!(layers.len(), 2);
    assert!(layers[0].starts_with("met1 (h): demand "), "{}", layers[0]);
    assert!(layers[1].starts_with("met2 (v): demand "), "{}", layers[1]);
    let get = |name: &str| metrics.iter().find(|m| m.name == name).unwrap().value;
    assert_eq!(get("route.estimate.wire_ratio"), hpwl / cap);
    assert_eq!(get("route.estimate.demand_ratio"), demand / cap);
}

#[test]
fn the_estimate_is_a_value_of_the_analysis_store() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let p = json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3"});
    let first = estimate(&mut ctx, p.clone()).unwrap();
    let stats = |ctx: &craft_kernel::Ctx| {
        ctx.env
            .analyses
            .stats()
            .into_iter()
            .find(|s| s.0 == "route_estimate")
            .unwrap()
            .1
    };
    let s = stats(&ctx);
    assert_eq!((s.builds, s.reused, s.rebuilds), (1, 0, 0));
    // The same request on the same epoch is served by the value, with the same output.
    let again = estimate(&mut ctx, p).unwrap();
    assert_eq!(first, again);
    let s = stats(&ctx);
    assert_eq!((s.builds, s.reused), (1, 1));
    // Another grid is another scope: the value is built again.
    estimate(
        &mut ctx,
        json!({"tile_um": 4.0, "min_layer": "met1", "max_layer": "met3"}),
    )
    .unwrap();
    let s = stats(&ctx);
    assert_eq!((s.builds, s.rebuilds), (2, 1));
}

/// An edit of the placed design, the same in the context that estimated before it and in a fresh
/// one that did not.
#[derive(Clone, Copy, Debug)]
enum Edit {
    /// The first instance goes to the middle of the die.
    Move,
    /// Special wiring on `met1` across the die.
    SpecialWiring,
}

fn edit(ctx: &mut craft_kernel::Ctx, what: Edit) {
    use craft_core::geom::{Orient, Point};
    use craft_core::id::{InstId, LayerId, NetId};
    use craft_db::{PlaceStatus, RouteKind, Seg};
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let die = d.die.unwrap();
    let mid = Point {
        x: i32::midpoint(die.lo.x, die.hi.x),
        y: i32::midpoint(die.lo.y, die.hi.y),
    };
    let mut t = ctx.db.begin();
    match what {
        Edit::Move => {
            t.place(InstId::new(0), mid, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        Edit::SpecialWiring => {
            let met1 = d
                .libs
                .as_ref()
                .unwrap()
                .layers()
                .iter()
                .position(|l| l.name == "met1")
                .unwrap();
            let seg = Seg {
                kind: RouteKind::Special,
                ..Seg::wire(
                    NetId::new(0),
                    LayerId::new(u32::try_from(met1).unwrap()),
                    Point {
                        x: die.lo.x,
                        y: mid.y,
                    },
                    Point {
                        x: die.hi.x,
                        y: mid.y,
                    },
                    2000,
                )
            };
            t.add_seg(seg).unwrap();
        }
    }
    let _ = t.commit("edit");
}

fn estimated_after(what: Edit, reserve: bool, stay: bool) -> (Value, Value, u64) {
    let p = json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3"});
    let dir = tempfile::tempdir().unwrap();
    let setup = |ctx: &mut craft_kernel::Ctx| {
        if reserve {
            let k = &mut ctx.env.knobs;
            k.insert("route.estimate.reserve_max".into(), KnobValue::Float(0.9));
            k.insert("route.estimate.reserve_min".into(), KnobValue::Float(0.5));
        }
    };
    // The context that estimated before the edit and is served by the store after it.
    let mut live = placed(dir.path());
    setup(&mut live);
    if stay {
        estimate(&mut live, p.clone()).unwrap();
    }
    edit(&mut live, what);
    let _ = live.env.events.take_sorted();
    let got = estimate(&mut live, p.clone()).unwrap();
    let rebuilds = live
        .env
        .analyses
        .stats()
        .into_iter()
        .find(|s| s.0 == "route_estimate")
        .unwrap()
        .1
        .rebuilds;
    // A fresh context with the same edit before its only estimate.
    let mut fresh = placed(dir.path());
    setup(&mut fresh);
    edit(&mut fresh, what);
    let _ = fresh.env.events.take_sorted();
    let want = estimate(&mut fresh, p).unwrap();
    (got, want, rebuilds)
}

#[test]
fn an_estimate_after_an_edit_is_the_estimate_of_a_fresh_context() {
    for (what, reserve) in [
        (Edit::Move, false),
        (Edit::Move, true),
        (Edit::SpecialWiring, false),
    ] {
        let (got, want, rebuilds) = estimated_after(what, reserve, true);
        assert_eq!(got, want, "{what:?}, reserve {reserve}");
        assert_eq!(rebuilds, 1, "{what:?}: the value is built again");
    }
}

#[test]
fn a_move_changes_the_wirelength_the_output_reads() {
    // The edit is not a no-op: the hpwl of the placement and the estimate move with it.
    let dir = tempfile::tempdir().unwrap();
    let p = json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3"});
    let mut ctx = placed(dir.path());
    let before = estimate(&mut ctx, p.clone()).unwrap();
    edit(&mut ctx, Edit::Move);
    let after = estimate(&mut ctx, p).unwrap();
    assert_ne!(before["hpwl_um"], after["hpwl_um"]);
    assert_ne!(before["wirelength_um"], after["wirelength_um"]);
}

#[test]
fn the_notes_of_a_served_value_are_the_notes_of_a_build() {
    let dir = tempfile::tempdir().unwrap();
    let p = json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met3"});
    let mut ctx = placed(dir.path());
    let notes = |ctx: &mut craft_kernel::Ctx| {
        let (d, _) = ctx.env.events.take_sorted();
        d.into_iter()
            .map(|x| (x.2.code().as_str().to_owned(), x.2.message))
            .collect::<Vec<_>>()
    };
    estimate(&mut ctx, p.clone()).unwrap();
    let built = notes(&mut ctx);
    assert!(built.iter().any(|n| n.0 == "RTE0007"), "{built:?}");
    estimate(&mut ctx, p).unwrap();
    assert_eq!(notes(&mut ctx), built);
}

#[test]
fn a_reserve_asked_for_on_the_access_layer_is_a_warning_and_is_not_applied() {
    let p = json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"});
    let run_with = |max: f64, layers: &[&str]| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = placed(dir.path());
        let k = &mut ctx.env.knobs;
        k.insert("route.estimate.reserve_max".into(), KnobValue::Float(max));
        k.insert("route.estimate.reserve_min".into(), KnobValue::Float(max));
        k.insert(
            "route.estimate.reserve_layers".into(),
            KnobValue::List(layers.iter().map(|s| (*s).to_owned()).collect()),
        );
        let out = estimate(&mut ctx, p.clone()).unwrap();
        let (diags, _) = ctx.env.events.take_sorted();
        let found: Vec<(String, String)> = diags
            .iter()
            .filter(|d| d.2.code().as_str() == "RTE0050")
            .map(|d| (format!("{:?}", d.2.severity()), d.2.message.clone()))
            .collect();
        (out, found)
    };
    let cap = |v: &Value, l: usize| v["layers"][l]["capacity_um"].as_f64().unwrap();
    let (named, found) = run_with(0.9, &["met1", "met2"]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].0.contains("Warning"), "{}", found[0].0);
    assert!(found[0].1.contains("`met1`"), "{}", found[0].1);
    assert!(found[0].1.contains("takes no reserve"), "{}", found[0].1);
    // met2 takes the reserve, met1 does not.
    let (off, _) = run_with(1.0, &[]);
    assert_eq!(cap(&named, 0), cap(&off, 0));
    assert!(cap(&named, 1) < cap(&off, 1));
    // Naming no layer asks for every layer, and naming another layer only asks for that one:
    // nothing to warn about in either.
    let (_, none) = run_with(0.9, &[]);
    assert!(none.is_empty(), "{none:?}");
    let (_, other) = run_with(0.9, &["met2"]);
    assert!(other.is_empty(), "{other:?}");
}
