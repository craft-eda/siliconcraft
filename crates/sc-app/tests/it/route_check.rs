//! `route.check` on the routed sky130 DEF that the reference tool routed clean, as it is and
//! with an added short.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");

fn loaded(text: &str, dir: &std::path::Path) -> sc_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.join("design.def");
    std::fs::write(&def, text).unwrap();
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

#[test]
fn a_clean_design_has_no_violations_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "clean", "scope": "routed"}),
    )
    .unwrap();
    assert_eq!(out["violations"], 0, "{out}");
    assert_eq!(out["rules"], json!([]));
    assert!(out["shapes"].as_u64().unwrap() > 1000, "{out}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let (diags, _) = ctx.env.events.take_sorted();
    assert!(
        diags.iter().all(|d| d.2.code().as_str() == "DRC0101"),
        "{diags:?}"
    );
}

#[test]
fn a_short_is_reported_with_its_code_layer_and_rectangle() {
    let dir = tempfile::tempdir().unwrap();
    let shorted = ROUTED.replacen(
        "NEW met1 ( 3910 17510 ) M1M2_PR ;",
        "NEW met1 ( 3910 17510 ) M1M2_PR\n      NEW met3 ( 3000 22100 ) ( 3500 * ) ;",
        1,
    );
    let mut ctx = loaded(&shorted, dir.path());
    let file = dir.path().join("violations.tsv");
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "routed", "violations_out": file.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["violations"], 1, "{out}");
    assert_eq!(out["rules"][0]["code"], "DRC0001");
    assert_eq!(out["rules"][0]["layers"]["met3"], 1);
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text.lines().nth(1).unwrap(),
        "DRC0001\tshort\tmet3\t2850\t21950\t3650\t22250\ta b"
    );
    let (diags, metrics) = ctx.env.events.take_sorted();
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "DRC0090")
        .unwrap();
    assert!(note.2.message.contains("1 short"), "{}", note.2.message);
    assert!(metrics.iter().any(|m| m.name == "route.check.short"));
    // With `clean`, the rule kind is an error with the rectangle.
    run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "clean", "scope": "routed"}),
    )
    .unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let err = diags
        .iter()
        .find(|d| d.2.code().as_str() == "DRC0001")
        .unwrap();
    assert!(
        err.2.message.contains("met3 (2850, 21950) (3650, 22250)"),
        "{}",
        err.2.message
    );
}

#[test]
fn the_read_names_the_supply_pins_the_file_leaves_unconnected() {
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.path().join("design.def");
    std::fs::write(&def, ROUTED).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.2.code().as_str() == "APP1444")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0].2.message.starts_with("66 supply pins")
            && notes[0].2.message.ends_with("VNB, VPB"),
        "{}",
        notes[0].2.message
    );
}

#[test]
fn rails_do_not_short_against_their_own_power_pins() {
    // The special nets of the file connect the supply pins of the cells with `( * pin )`, so
    // the rails of the file and the pins of the cells are one net.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path());
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "all"}),
    )
    .unwrap();
    let shorts = out["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "DRC0001")
        .count();
    assert_eq!(shorts, 0, "{out}");
    let supplies = sc_floorplan::pdn::supply::supply_pins(&ctx.db.snapshot().design).unwrap();
    let pins: Vec<_> = supplies.iter().map(|s| s.pins.clone()).collect();
    assert_eq!(pins, [vec!["VPWR".to_owned()], vec!["VGND".to_owned()]]);
}
