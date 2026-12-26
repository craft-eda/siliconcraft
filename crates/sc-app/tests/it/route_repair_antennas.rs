//! `route.repair_antennas` on the routed sky130 DEF: a clean design is left as it is, a long wire
//! is repaired in rounds with no rule violation and no open net, a design that cannot be fixed
//! stops with its reason and keeps a legal layout, and the result is the same at any thread count.
//! The fixture wiring is no wiring of the router, which `route.eco` refuses (`RTE0061`), so these
//! designs are fixed by jumpers or not at all; the rounds with diodes and ECO routing run on the
//! wiring of `route.detailed` in the corpus flow.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::Knobs as _;
use sc_db::RouteKind;
use serde_json::{Value, json};

use super::route_diodes::{Kit, ROUTED, loaded, long};
use crate::timing_driven::{run, standard};

/// The design of a test with the global route that `route.eco` needs and the knobs of the router.
fn ready(text: &str, dir: &std::path::Path, kit: Kit) -> sc_kernel::Ctx {
    let mut ctx = loaded(text, dir, kit);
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
        sc_api::knob::KnobValue::Str("normal".to_owned()),
    );
    run(
        &standard(),
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// A wire of 300 microns on `met5`, the top layer, on net `a`: no jumper can go up from it, so
/// the gate needs a diode.
fn top() -> String {
    let t = ROUTED.replace(
        "      NEW met2 ( 3910 19380 ) M2M3_PR\n",
        "      NEW met2 ( 3910 19380 ) M2M3_PR\n      NEW met3 ( 3910 19380 ) M3M4_PR\n      NEW met4 ( 3910 19380 ) M4M5_PR\n      NEW met5 ( 3910 19380 ) ( 300000 * )\n",
    );
    assert_ne!(t, ROUTED);
    t
}

fn repair(ctx: &mut sc_kernel::Ctx, require: &str) -> Result<Value, sc_api::diag::Diagnostic> {
    run(
        &standard(),
        "route.repair_antennas",
        ctx,
        json!({"require": require, "max_rounds": 4, "reach_um": 100.0, "fillers": "refuse"}),
    )
}

fn antenna_violations(ctx: &mut sc_kernel::Ctx) -> u64 {
    let out = run(
        &standard(),
        "route.antenna_check",
        ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    out["violations"].as_u64().unwrap()
}

/// The via records of a net that another record of the same net repeats exactly (the same via
/// at the same point): the reference flow counts them as shorts of the cut.
fn equal_via_records(ctx: &sc_kernel::Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut seen = std::collections::BTreeSet::new();
    let mut equal = 0;
    for r in 0..d.vias.len() {
        if *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular {
            let key = format!(
                "{} {:?} {:?}",
                d.vias.net.get(r).raw(),
                d.vias.via.get(r),
                d.vias.at.get(r)
            );
            if !seen.insert(key) {
                equal += 1;
            }
        }
    }
    equal
}

#[test]
fn a_design_without_a_violation_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(ROUTED, dir.path(), Kit::Area);
    let epoch = ctx.db.snapshot().epoch;
    let out = repair(&mut ctx, "clean").unwrap();
    assert_eq!(out["stop"], "clean", "{out}");
    assert_eq!(out["rounds"], json!([]), "{out}");
    assert_eq!(out["violations_before"], 0, "{out}");
    assert_eq!(out["wire_dbu_before"], out["wire_dbu_after"], "{out}");
    assert_eq!(out["cells_before"], out["cells_after"], "{out}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn a_long_wire_is_repaired_with_no_rule_violation_and_no_open_net() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&long(), dir.path(), Kit::Area);
    assert_eq!(antenna_violations(&mut ctx), 1);
    let out = repair(&mut ctx, "clean").unwrap();
    assert_eq!(out["stop"], "clean", "{out}");
    assert_eq!(out["violations_before"], 1, "{out}");
    assert_eq!(out["violations_after"], 0, "{out}");
    let rounds = out["rounds"].as_array().unwrap();
    assert!(!rounds.is_empty(), "{out}");
    for r in rounds {
        assert_eq!(r["kept"], true, "{out}");
        assert_eq!(r["opens"], 0, "{out}");
        assert!(r["violations_after"].as_u64() < r["violations_before"].as_u64());
    }
    assert!(
        out["rule_violations_after"].as_u64() <= out["rule_violations_before"].as_u64(),
        "{out}"
    );
    assert_eq!(antenna_violations(&mut ctx), 0);
    assert_eq!(equal_via_records(&ctx), 0);
}

#[test]
fn a_design_that_cannot_be_fixed_stops_with_its_reason_and_keeps_a_legal_layout() {
    // The diode is wider than every row: no place for it.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&top(), dir.path(), Kit::Wide);
    assert!(antenna_violations(&mut ctx) > 0);
    let epoch = ctx.db.snapshot().epoch;
    let out = repair(&mut ctx, "report").unwrap();
    assert_eq!(out["stop"], "no_fix", "{out}");
    assert_eq!(
        out["rounds"][0]["gates_left"],
        json!({"no_place": 1}),
        "{out}"
    );
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert_eq!(out["violations_after"], out["violations_before"], "{out}");
    assert_eq!(out["diodes"], 0, "{out}");
    assert_eq!(
        out["rule_violations_after"], out["rule_violations_before"],
        "{out}"
    );
    let err = repair(&mut ctx, "clean").unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0076", "{err:?}");
    let c = run(
        &standard(),
        "place.check",
        &mut ctx,
        json!({"require": "legal"}),
    );
    assert!(c.is_ok(), "{c:?}");
}

#[test]
fn a_failing_round_takes_back_the_rounds_before_it_and_changes_nothing() {
    // The gate on `met5` needs a diode; the wiring of the fixture is no wiring of the router, so
    // the ECO of that round refuses it (`RTE0061`) and the step fails.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&top(), dir.path(), Kit::Area);
    let cells = ctx.db.snapshot().design.insts.len();
    let before = antenna_violations(&mut ctx);
    let err = repair(&mut ctx, "report").unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0061", "{err:?}");
    assert_eq!(antenna_violations(&mut ctx), before);
    assert_eq!(ctx.db.snapshot().design.insts.len(), cells);
}

#[test]
fn a_bad_bound_on_the_rounds_is_rte0077() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&long(), dir.path(), Kit::Area);
    let err = run(
        &standard(),
        "route.repair_antennas",
        &mut ctx,
        json!({"require": "report", "max_rounds": 0, "reach_um": 1.0, "fillers": "refuse"}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0077", "{err:?}");
}

#[test]
fn the_result_is_the_same_at_one_and_eight_threads() {
    let at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ready(&long(), dir.path(), Kit::Area);
        sc_kernel::run_at(threads, || repair(&mut ctx, "report").unwrap()).unwrap()
    };
    assert_eq!(at(1), at(8));
}
