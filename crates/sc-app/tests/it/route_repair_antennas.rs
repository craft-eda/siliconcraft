//! `route.repair_antennas` on the routed sky130 DEF: a clean design is left as it is, a long wire
//! is repaired in rounds with no rule violation and no open net, a design that cannot be fixed
//! stops with its reason and keeps a legal layout, and the result is the same at any thread count.
//! The fixture wiring is no wiring of the router, which `route.eco` refuses (`RTE0061`), so these
//! designs are fixed by jumpers or not at all; the rounds with diodes and ECO routing run on the
//! wiring of `route.detailed` in the corpus flow.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::knob::Knobs as _;
use craft_db::RouteKind;
use serde_json::{Value, json};

use super::route_diodes::{Kit, ROUTED, loaded, long};
use crate::timing_driven::{run, standard};

/// The design of a test with the global route that `route.eco` needs and the knobs of the router.
fn ready(text: &str, dir: &std::path::Path, kit: Kit) -> craft_kernel::Ctx {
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
        craft_api::knob::KnobValue::Str("normal".to_owned()),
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

fn repair(
    ctx: &mut craft_kernel::Ctx,
    require: &str,
) -> Result<Value, craft_api::diag::Diagnostic> {
    run(
        &standard(),
        "route.repair_antennas",
        ctx,
        json!({"require": require, "max_rounds": 4, "reach_um": 100.0, "fillers": "refuse"}),
    )
}

fn antenna_violations(ctx: &mut craft_kernel::Ctx) -> u64 {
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
fn equal_via_records(ctx: &craft_kernel::Ctx) -> usize {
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
        craft_kernel::run_at(threads, || repair(&mut ctx, "report").unwrap()).unwrap()
    };
    assert_eq!(at(1), at(8));
}

// The rounds with hops against other wiring, with a scripted ECO: the antenna step and the diodes
// run on the design, and the ECO of each round is a closure that gives the figures a test needs.

use craft_api::diag::Diagnostic;
use sc_app::{EcoFigures, RepairAntennasOut, RepairAntennasParams, repair_antennas_with};

/// The wire of net `a` made 300 microns long on `met3`, and a wire of net `b` on `met4` over its
/// whole length: no hop of `a` to `met4` is legal, and a hop that conflicts with that wire is.
fn blocked() -> String {
    let t = long().replace(
        "+ ROUTED met3 ( 460 22100 0 ) ( 4370 * )\n",
        "+ ROUTED met3 ( 460 22100 0 ) ( 4370 * )\n      NEW met4 ( 460 19380 ) ( 300000 * )\n",
    );
    assert_ne!(t, long());
    t
}

fn params(max_rounds: u32) -> RepairAntennasParams {
    serde_json::from_value(
        json!({"require": "report", "max_rounds": max_rounds, "reach_um": 100.0, "fillers": "refuse"}),
    )
    .unwrap()
}

fn codes(ctx: &mut craft_kernel::Ctx) -> Vec<String> {
    let (events, _) = ctx.env.events.take_sorted();
    events
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

fn run_scripted(
    ctx: &mut craft_kernel::Ctx,
    rounds: u32,
    eco: &mut sc_app::EcoStep<'_>,
) -> Result<RepairAntennasOut, Diagnostic> {
    repair_antennas_with(ctx, &params(rounds), eco)
}

/// The figures of an ECO that did nothing wrong.
#[allow(clippy::unnecessary_wraps, reason = "the answer of an ECO step")]
fn fine(allowed: u64) -> Result<EcoFigures, Diagnostic> {
    Ok(EcoFigures {
        violations: allowed,
        ..EcoFigures::default()
    })
}

fn count(codes: &[String], code: &str) -> usize {
    codes.iter().filter(|c| *c == code).count()
}

#[test]
fn a_hop_against_other_wiring_is_held_by_the_eco_and_kept_when_the_eco_is_fine() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut seen: Vec<(usize, usize, usize)> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |_, allowed, hops| {
        seen.extend(
            hops.iter()
                .map(|h| (h.wires.len(), h.vias.len(), h.shapes().len())),
        );
        fine(allowed)
    })
    .unwrap();
    // One net, one hop: the wire, its two vias and their shapes (three each) are held.
    assert_eq!(seen, [(1, 2, 7)]);
    assert_eq!(
        (out.stop.as_str(), out.hops, out.hops_forced),
        ("clean", 1, 1),
        "{out:?}"
    );
    assert_eq!(
        (out.diodes, out.holds_released, out.violations_after),
        (0, 0, 0)
    );
    assert_eq!(count(&codes(&mut ctx), "RTE0080"), 0);
}

/// A scripted ECO that fails in `how` when it holds a hop and is fine otherwise: the round with
/// the hop against other wiring cannot stay, and the same round runs again with legal hops.
fn fallback_after(how: impl Fn(&mut craft_kernel::Ctx, u64) -> Result<EcoFigures, Diagnostic>) {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut calls: Vec<usize> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |c, allowed, hops| {
        calls.push(hops.len());
        if hops.is_empty() {
            fine(allowed)
        } else {
            how(c, allowed)
        }
    })
    .unwrap();
    // The runs that held the hop, then the round is taken back and runs again with no hop: the
    // diode. The scripted ECO does not route the diode, so the round is stalled (`RTE0075`) and
    // its design is the one at the start. Two runs hold nothing: the pass with the diode, and the
    // pass after it that plans the diode again and is taken back alone.
    assert_eq!(calls[0], 1, "{calls:?} {out:?}");
    let held = calls.iter().take_while(|&&n| n == 1).count();
    assert!(held >= 1, "{calls:?} {out:?}");
    assert_eq!(calls[held..], [0, 0], "{calls:?} {out:?}");
    assert_eq!(out.hops_forced, 0, "{out:?}");
    assert_eq!(out.rounds.len(), 1, "{out:?}");
    assert_eq!(
        (out.rounds[0].hops, out.rounds[0].diodes),
        (0, 1),
        "{out:?}"
    );
    assert_eq!(out.violations_after, 1, "{out:?}");
    let codes = codes(&mut ctx);
    assert_eq!(count(&codes, "RTE0080"), 1, "{codes:?}");
    assert_eq!(count(&codes, "RTE0075"), 1, "{codes:?}");
}

#[test]
fn a_round_whose_eco_refuses_the_wiring_runs_again_with_legal_hops_only() {
    fallback_after(|_, _| {
        Err(Diagnostic::new(
            sc_route::codes::ECO_BAD_WIRING,
            "the wiring is no metal of the router",
        ))
    });
}

#[test]
fn a_round_whose_eco_leaves_a_net_open_runs_again_with_legal_hops_only() {
    fallback_after(|_, allowed| {
        Ok(EcoFigures {
            opens: 1,
            violations: allowed,
            ..EcoFigures::default()
        })
    });
}

#[test]
fn a_round_whose_eco_leaves_more_rule_violations_runs_again_with_legal_hops_only() {
    fallback_after(|_, allowed| {
        Ok(EcoFigures {
            violations: allowed + 1,
            ..EcoFigures::default()
        })
    });
}

#[test]
fn a_stalled_round_with_a_hop_against_other_wiring_runs_again_with_legal_hops_only() {
    // The ECO takes the hop away again (the last change is the commit of the hops), so the
    // violation is still there after the round.
    fallback_after(|c, allowed| {
        c.db.undo().unwrap();
        fine(allowed)
    });
}

#[test]
fn an_error_that_is_no_refusal_of_the_wiring_ends_the_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let cells = ctx.db.snapshot().design.insts.len();
    let err = run_scripted(&mut ctx, 3, &mut |_, _, _| {
        Err(Diagnostic::new(craft_kernel::codes::CANCELLED, "stopped"))
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), craft_kernel::codes::CANCELLED.as_str());
    assert_eq!(ctx.db.snapshot().design.insts.len(), cells);
    assert_eq!(antenna_violations(&mut ctx), 1);
}

#[test]
fn a_hold_that_fails_is_released_and_the_eco_runs_again_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut calls: Vec<usize> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |_, allowed, hops| {
        calls.push(hops.len());
        Ok(EcoFigures {
            violations: allowed,
            failed: hops.iter().map(|h| h.net).collect(),
            ..EcoFigures::default()
        })
    })
    .unwrap();
    assert_eq!(calls, [1, 0], "{out:?}");
    assert_eq!(
        (out.holds_released, out.hops_forced, out.stop.as_str()),
        (1, 1, "clean")
    );
    assert_eq!(out.rounds[0].holds_released, 1);
    assert_eq!(count(&codes(&mut ctx), "RTE0079"), 1);
}

#[test]
fn a_released_hop_that_the_router_drops_leaves_the_gate_to_the_diodes() {
    // The ECO fails the hold and, run again without it, drops the hop (the router takes the
    // metal away): the gate is over its limit again, the round is stalled and runs again with
    // legal hops only, which is the diode.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut calls: Vec<usize> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |c, allowed, hops| {
        calls.push(hops.len());
        if hops.is_empty() && calls.len() == 2 {
            c.db.undo().unwrap();
        }
        Ok(EcoFigures {
            violations: allowed,
            failed: hops.iter().map(|h| h.net).collect(),
            ..EcoFigures::default()
        })
    })
    .unwrap();
    assert_eq!(calls[..2], [1, 0], "{calls:?} {out:?}");
    assert_eq!(calls.last(), Some(&0), "{calls:?}");
    // The round of the hop is taken back and the round with no hop has the diode (which this
    // scripted ECO does not route, so the step ends as the step with no hold does).
    assert_eq!((out.hops, out.hops_forced), (0, 0), "{out:?}");
    assert_eq!(
        (out.rounds[0].hops, out.rounds[0].diodes),
        (0, 1),
        "{out:?}"
    );
    let codes = codes(&mut ctx);
    assert_eq!(count(&codes, "RTE0080"), 1, "{codes:?}");
}

#[test]
fn the_rounds_with_hops_against_other_wiring_are_the_same_at_one_two_and_eight_threads() {
    let at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
        craft_kernel::run_at(threads, || {
            let out = run_scripted(&mut ctx, 3, &mut |_, allowed, _| fine(allowed)).unwrap();
            format!("{out:?}")
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn a_round_whose_eco_undoes_a_hop_plans_the_gate_again_on_the_design_it_left() {
    // The first ECO takes the hop away (as the rerouting of a net can), so the round stands
    // stalled. The next pass of the round plans the gate again and its ECO is fine: the round is
    // kept with no fall back to legal hops.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut calls: Vec<usize> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |c, allowed, hops| {
        calls.push(hops.len());
        if calls.len() == 1 {
            c.db.undo().unwrap();
        }
        fine(allowed)
    })
    .unwrap();
    assert_eq!(calls, [1, 1], "{out:?}");
    assert_eq!(
        (out.stop.as_str(), out.rounds.len(), out.rounds_kept),
        ("clean", 1, 1),
        "{out:?}"
    );
    assert_eq!((out.hops_forced, out.violations_after), (2, 0), "{out:?}");
    assert_eq!(
        (out.settle_passes, out.rounds[0].settle_passes),
        (1, 1),
        "{out:?}"
    );
    let codes = codes(&mut ctx);
    assert_eq!(count(&codes, "RTE0080"), 0, "{codes:?}");
    assert_eq!(count(&codes, "RTE0075"), 0, "{codes:?}");
}

/// `blocked()` with a wire of 300 microns on `met5` on net `b` as well: no hop goes up from it,
/// so the gate of `b` needs a diode, which the scripted ECO does not route, and the violation of
/// `b` stays while the hop of `a` is kept.
fn blocked_and_top() -> String {
    let t = blocked().replace(
        "      NEW met2 ( 4370 22100 ) M2M3_PR\n",
        "      NEW met2 ( 4370 22100 ) M2M3_PR\n      NEW met3 ( 4370 22100 ) M3M4_PR\n      NEW met4 ( 4370 22100 ) M4M5_PR\n      NEW met5 ( 4370 22100 ) ( 300000 * )\n",
    );
    assert_ne!(t, blocked());
    t
}

#[test]
fn the_hops_of_a_round_kept_are_held_by_the_eco_of_the_rounds_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked_and_top(), dir.path(), Kit::Area);
    let mut calls: Vec<Vec<u32>> = Vec::new();
    let out = run_scripted(&mut ctx, 3, &mut |_, allowed, hops| {
        calls.push(hops.iter().map(|h| h.net).collect());
        fine(allowed)
    })
    .unwrap();
    assert!(out.rounds[0].kept, "{out:?}");
    assert_eq!(out.rounds[0].hops_forced, 1, "{out:?}");
    // The first round made the hop of one net and holds it; the second made none and holds it
    // still, so the router does not take it away with the nets it moves for a diode.
    assert!(calls.len() >= 2, "{calls:?} {out:?}");
    assert_eq!(calls[0].len(), 1, "{calls:?}");
    assert_eq!(calls[1], calls[0], "{calls:?} {out:?}");
}

#[test]
fn a_refusal_of_the_eco_after_a_round_was_kept_takes_that_round_back_and_keeps_the_rounds_before() {
    // The ECO of the first round is fine; that of the second refuses the wiring, with the hop of
    // the first held and in the run of the fallback too. The step does not fail: it ends with
    // the round before it, as `rejected`.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked_and_top(), dir.path(), Kit::Area);
    let mut calls = 0;
    let out = run_scripted(&mut ctx, 3, &mut |_, allowed, _| {
        calls += 1;
        if calls == 1 {
            fine(allowed)
        } else {
            Err(Diagnostic::new(
                sc_route::codes::ECO_BAD_WIRING,
                "the wiring is no metal of the router",
            ))
        }
    })
    .unwrap();
    assert_eq!(calls, 3, "{out:?}");
    assert_eq!(
        (out.stop.as_str(), out.rounds_kept, out.hops_forced),
        ("rejected", 1, 1),
        "{out:?}"
    );
    assert_eq!(out.violations_after, 1, "{out:?}");
    let codes = codes(&mut ctx);
    assert_eq!(count(&codes, "RTE0075"), 1, "{codes:?}");
    assert_eq!(antenna_violations(&mut ctx), 1);
}

#[test]
fn a_pass_after_the_first_whose_eco_refuses_the_wiring_is_taken_back_alone() {
    // The first ECO takes the hop away, so the round is stalled; the ECO of the next pass
    // refuses the wiring. That pass is taken back and the round is judged as it stood, stalled
    // (the cause of the fallback is the violations that did not fall, not the refusal).
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ready(&blocked(), dir.path(), Kit::Area);
    let mut calls = 0;
    let out = run_scripted(&mut ctx, 3, &mut |c, allowed, _| {
        calls += 1;
        match calls {
            1 => {
                c.db.undo().unwrap();
                fine(allowed)
            }
            2 => Err(Diagnostic::new(
                sc_route::codes::ECO_BAD_WIRING,
                "the wiring is no metal of the router",
            )),
            _ => fine(allowed),
        }
    })
    .unwrap();
    assert_eq!(out.rounds_kept, 0, "{out:?}");
    let (events, _) = ctx.env.events.take_sorted();
    let back: Vec<String> = events
        .into_iter()
        .filter(|(_, _, d)| d.code().as_str() == "RTE0080")
        .map(|(_, _, d)| d.message)
        .collect();
    assert_eq!(back.len(), 1, "{back:?}");
    assert!(back[0].contains("violations after"), "{back:?}");
}
