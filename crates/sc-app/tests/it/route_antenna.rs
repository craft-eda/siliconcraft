//! `route.antenna_check` on the routed sky130 DEF: it reads the library rules and the routed
//! nets, and its files list the gates sorted.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");

#[test]
fn the_routed_fixture_is_checked_and_the_ratios_are_written_sorted() {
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
    let ratios = dir.path().join("ratios.tsv");
    let viol = dir.path().join("viol.tsv");
    let out = run(
        &reg,
        "route.antenna_check",
        &mut ctx,
        json!({
            "require": "report",
            "ratios_out": ratios.display().to_string(),
            "violations_out": viol.display().to_string(),
        }),
    )
    .unwrap();
    assert!(out["nets_checked"].as_u64().unwrap() > 10, "{out}");
    let text = std::fs::read_to_string(&ratios).unwrap();
    let lines: Vec<&str> = text.lines().skip(1).collect();
    assert!(lines.len() > 10, "{out}");
    let nets: Vec<&str> = lines
        .iter()
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    assert!(nets.windows(2).all(|w| w[0] <= w[1]), "sorted by net");
    let vtext = std::fs::read_to_string(&viol).unwrap();
    assert_eq!(
        vtext.lines().count() - 1,
        usize::try_from(out["violations"].as_u64().unwrap()).unwrap(),
        "{out}"
    );
    let again = run(
        &reg,
        "route.antenna_check",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    assert_eq!(again, out);
}
