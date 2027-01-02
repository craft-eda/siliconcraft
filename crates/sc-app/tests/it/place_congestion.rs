//! `place.congestion` on the 20-cell sky130 DEF with a routing blockage and a power stripe:
//! track counts and blockage deduction by hand, the layer notes and errors, and the map file.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test code")]

use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The 20-cell DEF with a routing blockage on `met2` over x 0 to 1 um, and a `met3` power
/// stripe 0.48 um wide along y 5.44 um with an `M2M3_PR` via at (20.01, 5.44) um.
fn def_text() -> String {
    let base = std::fs::read_to_string(
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def"),
    )
    .unwrap();
    let extra = "BLOCKAGES 1 ;\n - LAYER met2 RECT ( 0 0 ) ( 1000 10880 ) ;\nEND BLOCKAGES\n\
        SPECIALNETS 1 ;\n - VPWR + ROUTED met3 480 + SHAPE STRIPE ( 0 5440 ) ( 29900 5440 ) \
        NEW met2 0 ( 20010 5440 ) M2M3_PR + USE POWER ;\nEND SPECIALNETS\n";
    let at = base.find("NETS ").unwrap();
    format!("{}{extra}{}", &base[..at], &base[at..])
}

fn placed(dir: &std::path::Path) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    // The hand values are of the capacity with no reserve, as the kits of the flows set it.
    for k in ["route.estimate.reserve_max", "route.estimate.reserve_min"] {
        ctx.env
            .knobs
            .insert(k.to_owned(), craft_api::knob::KnobValue::Float(1.0));
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.join("t.def");
    std::fs::write(&def, def_text()).unwrap();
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

fn congestion(ctx: &mut craft_kernel::Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
    run(&standard(), "place.congestion", ctx, p)
}

#[test]
fn tracks_minus_blockage_and_stripe_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let map = dir.path().join("map.tsv");
    let out = congestion(
        &mut ctx,
        json!({"tile_um": 15.0, "min_layer": "met2", "max_layer": "met3",
               "map_out": map.display().to_string()}),
    )
    .unwrap();
    // Tiles of 15 um on a die of 29.9 by 10.88 um: columns of 15 and 14.9 um, one row.
    assert_eq!(
        (out["columns"].clone(), out["rows"].clone()),
        (json!(2), json!(1))
    );
    let layers = out["layers"].as_array().unwrap();
    // met2: 65 vertical tracks from the DEF, x = 0.23 + 0.46 k; 33 in the first column. The
    // blockage over x 0 to 1 um, grown by the pitch less half the width (0.46 - 0.07 um),
    // covers the tracks at 0.23, 0.69 and 1.15 um over the whole height. The via's met2 pad
    // (0.28 by 0.37 um), grown the same, reaches the tracks at 19.55, 20.01 and 20.47 um and
    // blocks them whole in its tile (the supply rule of the usable capacity, not the fraction
    // of the tile that the pad covers): the second column keeps 29 of its 32 tracks.
    assert_eq!(layers[0]["name"], "met2");
    assert_eq!(layers[0]["direction"], "vertical");
    assert_eq!(layers[0]["tracks_from"], "design");
    assert_eq!(layers[0]["tracks"], 65);
    assert_eq!(layers[0]["shapes"], 2);
    let met2 = (30.0 + 29.0) * 10.88;
    assert!(
        (layers[0]["capacity_um"].as_f64().unwrap() - met2).abs() < 1e-9,
        "{} {met2}",
        layers[0]
    );
    assert!((layers[0]["blocked_um"].as_f64().unwrap() - (3.0 * 10.88 + 3.0 * 10.88)).abs() < 1e-9);
    // met3: no tracks in the DEF; from the pitch 0.68 and offset 0.34 um, 16 tracks. The
    // stripe over y 5.2 to 5.68 um, grown by 0.68 - 0.15 um, covers the tracks at 5.1 and
    // 5.78 um over the whole width; the via's met3 shape lies on the same tracks and counts
    // once.
    assert_eq!(layers[1]["name"], "met3");
    assert_eq!(layers[1]["direction"], "horizontal");
    assert_eq!(layers[1]["tracks_from"], "pitch");
    assert_eq!(layers[1]["tracks"], 16);
    assert_eq!(layers[1]["shapes"], 2);
    assert!((layers[1]["capacity_um"].as_f64().unwrap() - 14.0 * 29.9).abs() < 1e-9);
    assert!((layers[1]["blocked_um"].as_f64().unwrap() - 2.0 * 29.9).abs() < 1e-9);
    assert!((out["capacity_um"].as_f64().unwrap() - (met2 + 14.0 * 29.9)).abs() < 1e-9);
    // The demand is the RUDY demand, the wirelength; the 20 cells do not fill a tile.
    let rudy = run(
        &standard(),
        "place.rudy",
        &mut ctx,
        json!({"tile_um": 15.0}),
    )
    .unwrap();
    assert_eq!(out["demand_um"], rudy["total_um"]);
    assert_eq!(
        (out["overflow_um"].clone(), out["overflow_tiles"].clone()),
        (json!(0.0), json!(0))
    );
    assert!(out["peak_utilisation"].as_f64().unwrap() > 0.0);
    // The map: header, then one line per tile with the free tracks of each layer.
    let text = std::fs::read_to_string(&map).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[1], "column\trow\tx\ty\tdemand\tcapacity\tmet2\tmet3");
    let row0: Vec<&str> = lines[2].split('\t').collect();
    assert_eq!(&row0[..4], ["0", "0", "0", "0"]);
    assert_eq!(&row0[6..], ["7680", "3584"]);
    let row1: Vec<&str> = lines[3].split('\t').collect();
    assert_eq!(&row1[..4], ["1", "0", "15000", "0"]);
    assert_eq!(&row1[6..], ["7424", "3584"]);
    // Capacity of tile 1: the free tracks times their length, in DBU times 2^8.
    assert_eq!(row1[5], (7424 * 10_880 + 3584 * 14_900).to_string());
    // One note for the layer without tracks, none for the other.
    let (diags, metrics) = ctx.env.events.take_sorted();
    let diags: Vec<_> = diags.into_iter().map(|d| d.2).collect();
    let notes: Vec<&str> = diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(notes, ["GRD0014"]);
    assert!(diags[0].message.contains("`met3`"), "{}", diags[0].message);
    assert!(
        diags[0].message.contains("every 680 DBU from 340 DBU"),
        "{}",
        diags[0].message
    );
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"place.congestion.overflow_um"), "{names:?}");
    assert!(names.contains(&"place.congestion.top_0_5"), "{names:?}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

/// The work a run charges is the nets of the placement model, the blocking shapes and pads of
/// the layers, and one unit per tile and layer. The via pads are in the count: `layer_free`
/// processes them like shapes. Adding `met3` to a run on `met2` adds its stripe and the metal
/// of the via, two units, and one unit for each of the two tiles.
#[test]
fn the_work_charged_counts_the_shapes_and_the_pads() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let mut work = |max_layer: &str| {
        ctx.env.job = craft_kernel::Job::new(None);
        let p = json!({"tile_um": 15.0, "min_layer": "met2", "max_layer": max_layer});
        congestion(&mut ctx, p).unwrap();
        ctx.env.job.progress().done
    };
    let (met2, both) = (work("met2"), work("met3"));
    assert_eq!(both - met2, 2 + 2);
}

/// The cells' obstructions on `li1` block its tracks.
#[test]
fn cell_obstructions_block() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let out = congestion(
        &mut ctx,
        json!({"tile_um": 15.0, "min_layer": "li1", "max_layer": "li1"}),
    )
    .unwrap();
    let l = &out["layers"][0];
    assert_eq!(l["name"], "li1");
    assert!(l["shapes"].as_u64().unwrap() > 20, "{l}");
    assert!(l["blocked_um"].as_f64().unwrap() > 0.0, "{l}");
}

#[test]
fn layer_names_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let p = |lo: &str, hi: &str| json!({"tile_um": 15.0, "min_layer": lo, "max_layer": hi});
    let e = congestion(&mut ctx, p("met9", "met3")).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0011");
    assert!(e.message.contains("no layer `met9`"), "{}", e.message);
    let e = congestion(&mut ctx, p("met1", "via2")).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0011");
    assert!(e.message.contains("`via2` is a Cut layer"), "{}", e.message);
    let e = congestion(&mut ctx, p("met3", "met2")).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0012");
    let e = congestion(
        &mut ctx,
        json!({"tile_um": 0.0001, "min_layer": "met2", "max_layer": "met3"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0002");
}

/// The map has the same bytes at 1 and 8 threads.
#[test]
fn the_map_does_not_depend_on_the_thread_count() {
    let dir = tempfile::tempdir().unwrap();
    let mut texts = Vec::new();
    for threads in [1, 8] {
        let mut ctx = placed(dir.path());
        let map = dir.path().join(format!("map{threads}.tsv"));
        let p = json!({"tile_um": 1.0, "min_layer": "li1", "max_layer": "met5",
                       "map_out": map.display().to_string()});
        let out = craft_kernel::run_at(threads, || congestion(&mut ctx, p.clone())).unwrap();
        texts.push((out.unwrap(), std::fs::read_to_string(&map).unwrap()));
    }
    assert_eq!(texts[0], texts[1]);
}

/// `place.global` always gives the peak density of its bin model; with the tile and layer params
/// it also gives `congestion_overflow`, the number `place.congestion` gives on the committed
/// placement, and `null` without them.
#[test]
fn the_global_placement_gives_its_peak_density_and_the_congestion_of_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    // The command reports the congestion of a plain run: the routability passes would change the
    // run with a grid.
    ctx.env.knobs.insert(
        "place.routability.enabled".to_owned(),
        craft_api::knob::KnobValue::Bool(false),
    );
    let reg = standard();
    let plain = run(&reg, "place.global", &mut ctx, json!({"init": "current"})).unwrap();
    assert!(plain["peak_density"].as_f64().unwrap() > 0.0, "{plain}");
    assert_eq!(plain["congestion_overflow"], Value::Null);
    ctx.db.undo().unwrap();
    let tiles = json!({"tile_um": 5.0, "min_layer": "met2", "max_layer": "met3"});
    let mut p = tiles.clone();
    p["init"] = json!("current");
    let out = run(&reg, "place.global", &mut ctx, p).unwrap();
    let c = congestion(&mut ctx, tiles).unwrap();
    assert_eq!(out["congestion_overflow"], c["overflow_um"]);
    // The same placer run, so the same peak with and without the congestion.
    assert_eq!(out["peak_density"], plain["peak_density"]);
    // A step with only some of the params has no congestion.
    ctx.db.undo().unwrap();
    let some = run(
        &reg,
        "place.global",
        &mut ctx,
        json!({"init": "current", "tile_um": 5.0}),
    )
    .unwrap();
    assert_eq!(some["congestion_overflow"], Value::Null);
}
