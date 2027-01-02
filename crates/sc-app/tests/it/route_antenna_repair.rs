//! `route.antenna` on the routed sky130 DEF: a clean design is left as it is, a wire made long
//! enough to violate the antenna rule gets a hop, and the result passes the antenna check and
//! the rule check.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard, wider_sclib};

const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");

fn loaded(text: &str, dir: &std::path::Path) -> craft_kernel::Ctx {
    loaded_with(text, dir, sclib(&standard()))
}

fn loaded_with(text: &str, dir: &std::path::Path, lib: &str) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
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
fn a_design_without_a_violation_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let out = run(
        &standard(),
        "route.antenna",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(out["violations_before"], 0, "{out}");
    assert_eq!(out["hops"], 0, "{out}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn a_long_wire_gets_a_hop_and_the_result_passes_both_checks() {
    // The `met3` wire of net `a` runs to 300 microns: its side area is far over the limit.
    let long = ROUTED.replace(
        "+ ROUTED met3 ( 460 19380 0 ) ( 3910 * )",
        "+ ROUTED met3 ( 460 19380 0 ) ( 300000 * )",
    );
    assert_ne!(long, ROUTED);
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long, dir.path());
    let reg = standard();
    let check = |ctx: &mut craft_kernel::Ctx, id: &str, p: serde_json::Value| {
        run(&reg, id, ctx, p).unwrap()
    };
    let before = check(
        &mut ctx,
        "route.antenna_check",
        json!({"require": "report"}),
    );
    assert!(before["violations"].as_u64().unwrap() >= 1, "{before}");
    let drc_before = check(
        &mut ctx,
        "route.check",
        json!({"require": "report", "scope": "routed"}),
    );
    let left = dir.path().join("left.tsv");
    let out = check(
        &mut ctx,
        "route.antenna",
        json!({"require": "clean", "left_out": left.display().to_string()}),
    );
    assert_eq!(out["violations_before"], before["violations"], "{out}");
    assert_eq!(out["violations_after"], 0, "{out}");
    assert_eq!(out["nets_repaired"], 1, "{out}");
    assert_eq!(
        out["vias_added"],
        2 * out["hops"].as_u64().unwrap(),
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(&left).unwrap().lines().count(),
        1,
        "only the header"
    );
    let after = check(
        &mut ctx,
        "route.antenna_check",
        json!({"require": "report"}),
    );
    assert_eq!(after["violations"], 0, "{after}");
    let drc_after = check(
        &mut ctx,
        "route.check",
        json!({"require": "report", "scope": "routed"}),
    );
    assert_eq!(
        drc_after["violations"], drc_before["violations"],
        "{drc_after}"
    );
}

/// Breaks when the repair makes a wire against the direction of a layer that asks for a wider one there: DEF 5.8 cannot
/// write it, as it has no width for a wire that is not the default one.
#[test]
fn a_repaired_design_can_be_written_where_wires_against_the_direction_are_wider() {
    let long = ROUTED.replace(
        "+ ROUTED met3 ( 460 19380 0 ) ( 3910 * )",
        "+ ROUTED met3 ( 460 19380 0 ) ( 300000 * )",
    );
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let path = wider_sclib(&reg, dir.path(), &["met4", "met5"]);
    let mut ctx = loaded_with(&long, dir.path(), &path);
    let out = run(
        &reg,
        "route.antenna",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    assert!(out["violations_before"].as_u64().unwrap() >= 1, "{out}");
    let def = dir.path().join("out.def").display().to_string();
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": def, "def_version": "5.8"}),
    )
    .unwrap();
}

#[test]
fn a_design_without_wiring_is_an_error() {
    let unrouted: String = {
        let a = ROUTED.find("NETS 36 ;").unwrap();
        let b = ROUTED.rfind("END NETS").unwrap() + "END NETS".len();
        format!("{}NETS 0 ;\nEND NETS{}", &ROUTED[..a], &ROUTED[b..])
    };
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&unrouted, dir.path());
    let err = run(
        &standard(),
        "route.antenna",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0056", "{err:?}");
}
