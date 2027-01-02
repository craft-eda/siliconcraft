//! The wire ratio of `place.check` on the 20-cell sky130 DEF: the raw capacity from the tracks of
//! the file, the usable capacity equal to the one `route.estimate` counts, the ratios and their
//! split by direction, the codes and the same values at any thread count.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use craft_api::knob::Knobs as _;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

fn placed() -> craft_kernel::Ctx {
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
    ctx
}

fn check(ctx: &mut craft_kernel::Ctx, extra: &Value) -> Value {
    let mut p = json!({"require": "report"});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    run(&standard(), "place.check", ctx, p).unwrap()
}

fn layers() -> Value {
    json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met2"})
}

#[test]
fn the_wire_ratio_divides_the_hpwl_by_the_usable_capacity_of_route_estimate() {
    let mut ctx = placed();
    let out = check(&mut ctx, &layers());
    let est = run(
        &standard(),
        "route.estimate",
        &mut ctx,
        json!({"tile_um": 2.0, "min_layer": "met1", "max_layer": "met2"}),
    )
    .unwrap();
    let w = &out["wire"];
    let usable = w["usable_um"].as_f64().unwrap();
    // The two add the layers in another order, so the sums differ by a rounding step.
    let cap = est["capacity_um"].as_f64().unwrap();
    assert!((usable - cap).abs() < 1e-9 * cap, "{usable} {cap}");
    let hp = out["hpwl_um"].as_f64().unwrap();
    assert_eq!(w["wire_ratio"].as_f64().unwrap(), hp / usable);
    // met1 is horizontal and met2 vertical: the split capacities are the layers'.
    let per_layer = est["layers"].as_array().unwrap();
    let (h, v) = (
        per_layer[0]["capacity_um"].as_f64().unwrap(),
        per_layer[1]["capacity_um"].as_f64().unwrap(),
    );
    assert_eq!(w["usable_h_um"].as_f64().unwrap(), h);
    assert_eq!(w["usable_v_um"].as_f64().unwrap(), v);
    // The two directions make the HPWL.
    let sum = w["wire_ratio_h"].as_f64().unwrap() * h + w["wire_ratio_v"].as_f64().unwrap() * v;
    assert!((sum - hp).abs() < 1e-6 * hp, "{sum} {hp}");
    // The default reserve keeps 0.9 of the free tracks, so the usable capacity is below the raw.
    let raw = w["raw_um"].as_f64().unwrap();
    // 32 tracks of met1 over the core width of 29.9 um and 65 of met2 over its height of 10.88
    // um, from the TRACKS lines of the file.
    let want = 32.0 * 29.9 + 65.0 * 10.88;
    assert!((raw - want).abs() < 1e-9, "{raw} {want}");
    assert!(usable < raw && usable > 0.5 * raw, "{usable} {raw}");
}

#[test]
fn the_notes_and_metrics_carry_the_values() {
    let mut ctx = placed();
    let out = check(&mut ctx, &layers());
    let (diags, metrics) = ctx.env.events.take_sorted();
    let note = |code: &str| {
        diags
            .iter()
            .find(|d| d.2.code().as_str() == code)
            .unwrap_or_else(|| panic!("no {code}"))
            .2
            .clone()
    };
    let ratio = out["wire"]["wire_ratio"].as_f64().unwrap();
    let n = note("PLC0114");
    assert!(
        n.message
            .starts_with(&format!("wire ratio {ratio:.4} (horizontal ")),
        "{}",
        n.message
    );
    assert_eq!(n.severity(), craft_api::diag::Severity::Note);
    let s = note("PLC0113");
    // 20 cells in a core of 29.9 by 10.88 um: the utilisation counts every instance.
    let util = out["utilisation_with_taps"].as_f64().unwrap();
    assert!(util > 0.0 && util < 1.0, "{util}");
    assert!(
        s.message
            .contains(&format!("utilisation with taps {util:.4}")),
        "{}",
        s.message
    );
    let get = |name: &str| metrics.iter().find(|m| m.name == name).unwrap().value;
    assert_eq!(get("place.wire_ratio"), ratio);
    assert_eq!(get("place.hpwl.m"), out["hpwl_um"].as_f64().unwrap() * 1e-6);
    // HPWL over the core area: um of wire per um2.
    let per_area = out["hpwl_um"].as_f64().unwrap() / (29.9 * 10.88);
    assert!((get("place.hpwl.m_per_mm2") - per_area).abs() < 1e-9);
    let nets = out["nets"].as_u64().unwrap();
    assert!(nets > 0);
    assert!(get("place.hpwl.mean_net_um") >= out["hpwl_um"].as_f64().unwrap() / nets as f64);
    assert!(codes_of(&diags).iter().all(|c| c != "PLC0115"));
}

fn codes_of<K, N>(diags: &[(K, N, craft_api::diag::Diagnostic)]) -> Vec<String> {
    diags
        .iter()
        .map(|d| d.2.code().as_str().to_owned())
        .collect()
}

#[test]
fn without_the_layers_there_is_no_ratio_and_a_note() {
    let mut ctx = placed();
    let out = check(&mut ctx, &json!({}));
    assert!(out["wire"].is_null());
    let (diags, metrics) = ctx.env.events.take_sorted();
    let codes = codes_of(&diags);
    assert!(codes.contains(&"PLC0115".to_owned()), "{codes:?}");
    assert!(codes.contains(&"PLC0113".to_owned()), "{codes:?}");
    assert!(!codes.contains(&"PLC0114".to_owned()), "{codes:?}");
    assert!(metrics.iter().all(|m| m.name != "place.wire_ratio"));
}

#[test]
fn the_values_do_not_depend_on_the_thread_count() {
    let mut a = placed();
    let one = craft_kernel::run_at(1, || check(&mut a, &layers())).unwrap();
    let mut b = placed();
    let eight = craft_kernel::run_at(8, || check(&mut b, &layers())).unwrap();
    assert_eq!(one.to_string(), eight.to_string());
}
