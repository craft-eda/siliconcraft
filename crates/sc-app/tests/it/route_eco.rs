//! `route.eco` on the 20-cell sky130 DEF: the nets that changed after `route.detailed` are found
//! from the wiring and routed again, the wiring of the others stays shape by shape.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeSet;

use craft_api::knob::Knobs as _;
use craft_core::id::{PinId, SegId};
use craft_db::RouteKind;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard, wider_sclib};

type Wiring = BTreeSet<String>;

fn routed() -> craft_kernel::Ctx {
    routed_with(sclib(&standard()))
}

fn routed_with(lib: &str) -> craft_kernel::Ctx {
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
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// One line per wire and via of the regular wiring.
fn wiring(ctx: &craft_kernel::Ctx) -> Wiring {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut out = Wiring::new();
    for r in 0..d.segs.len() {
        if *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular {
            out.insert(format!(
                "w {} {} {:?} {:?}",
                d.segs.net.get(r).raw(),
                d.segs.layer.get(r).raw(),
                d.segs.a.get(r),
                d.segs.b.get(r)
            ));
        }
    }
    for r in 0..d.vias.len() {
        if *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular {
            out.insert(format!(
                "v {} {:?} {:?}",
                d.vias.net.get(r).raw(),
                d.vias.via.get(r),
                d.vias.at.get(r)
            ));
        }
    }
    out
}

fn of_net(w: &Wiring, net: u32) -> Wiring {
    w.iter()
        .filter(|l| l.split(' ').nth(1) == Some(&net.to_string()))
        .cloned()
        .collect()
}

fn eco(ctx: &mut craft_kernel::Ctx) -> Value {
    run(&standard(), "route.eco", ctx, json!({})).unwrap()
}

/// A net with a wire and two pins: the net row and its pins.
fn two_pin_net(ctx: &craft_kernel::Ctx, skip: usize) -> (u32, Vec<u32>) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let pins = d.net_pins();
    let wired: BTreeSet<u32> = (0..d.segs.len())
        .filter(|&r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular)
        .map(|r| d.segs.net.get(r).raw())
        .collect();
    let found: Vec<(u32, Vec<u32>)> = wired
        .into_iter()
        .filter(|&n| pins.row(n as usize).len() == 2)
        .map(|n| (n, pins.row(n as usize).iter().map(|p| p.raw()).collect()))
        .collect();
    found[skip].clone()
}

fn commit(ctx: &mut craft_kernel::Ctx, f: impl FnOnce(&mut craft_db::Txn<'_>)) {
    let mut t = ctx.db.begin();
    f(&mut t);
    let _ = t.commit("test");
}

#[test]
fn a_design_with_no_change_keeps_every_wire() {
    let mut ctx = routed();
    let before = wiring(&ctx);
    let out = eco(&mut ctx);
    assert_eq!(out["rerouted_nets"], 0, "{out}");
    assert_eq!(out["new_nets"], 0, "{out}");
    assert_eq!(out["open_pin_nets"], 0, "{out}");
    assert_eq!(out["dangling_nets"], 0, "{out}");
    assert_eq!(out["removed_nets"], 0, "{out}");
    assert_eq!(out["opens"], 0, "{out}");
    assert_eq!(wiring(&ctx), before);
}

#[test]
fn a_net_whose_wiring_lost_a_wire_is_routed_again_and_no_other_net_changes() {
    let mut ctx = routed();
    let (net, _) = two_pin_net(&ctx, 0);
    let before = wiring(&ctx);
    let row = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.segs.len())
            .find(|&r| *d.segs.alive.get(r) && d.segs.net.get(r).raw() == net)
            .unwrap()
    };
    commit(&mut ctx, |t| t.delete_seg(SegId::new(row)).unwrap());
    let broken = wiring(&ctx);
    assert_ne!(of_net(&broken, net), of_net(&before, net));
    let out = eco(&mut ctx);
    assert_eq!(out["open_pin_nets"], 1, "{out}");
    assert_eq!(out["opens"], 0, "{out}");
    assert_eq!(out["rerouted_nets"], 1, "{out}");
    let after = wiring(&ctx);
    // The net is joined again, by a route of its own; no other net changed.
    assert!(!of_net(&after, net).is_empty());
    let rest = |w: &Wiring| -> Wiring {
        w.iter()
            .filter(|l| l.split(' ').nth(1) != Some(&net.to_string()))
            .cloned()
            .collect()
    };
    assert_eq!(rest(&after), rest(&before));
}

#[test]
fn a_net_that_lost_a_pin_is_routed_again_without_its_branch() {
    let mut ctx = routed();
    let (net, pins) = two_pin_net(&ctx, 1);
    let before = wiring(&ctx);
    commit(&mut ctx, |t| {
        t.connect(PinId::new(pins[0]), None).unwrap();
    });
    let out = eco(&mut ctx);
    // The branch to the pin that is gone is wiring that leads nowhere: the net is routed again
    // between the pins it has, with less wiring and the access via of the gone pin removed.
    assert_eq!(out["dangling_nets"], 1, "{out}");
    assert_eq!(out["rerouted_nets"], 1, "{out}");
    assert_eq!(out["opens"], 0, "{out}");
    let after = wiring(&ctx);
    assert!(
        of_net(&after, net).len() < of_net(&before, net).len(),
        "{:?}\n{:?}",
        of_net(&after, net),
        of_net(&before, net)
    );
    let rest = |w: &Wiring| -> Wiring {
        w.iter()
            .filter(|l| l.split(' ').nth(1) != Some(&net.to_string()))
            .cloned()
            .collect()
    };
    assert_eq!(rest(&after), rest(&before));
}

#[test]
fn a_moved_cell_has_its_nets_routed_again() {
    let mut ctx = routed();
    let (net, pins) = two_pin_net(&ctx, 2);
    let inst = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        *d.pins.inst.get(pins[0])
    };
    let (at, orient, status) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (
            craft_core::geom::Point {
                x: *d.insts.x.get(inst.raw()) + 2760,
                y: *d.insts.y.get(inst.raw()),
            },
            *d.insts.orient.get(inst.raw()),
            *d.insts.status.get(inst.raw()),
        )
    };
    commit(&mut ctx, |t| t.place(inst, at, orient, status).unwrap());
    let out = eco(&mut ctx);
    assert!(
        out["open_pin_nets"].as_u64().unwrap() + out["new_pin_nets"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert_eq!(out["opens"], 0, "{out}");
    assert!(out["rerouted_nets"].as_u64().unwrap() >= 1, "{out}");
    let _ = net;
}

#[test]
fn the_eco_is_the_same_at_one_and_eight_threads() {
    let at = |threads: usize| {
        craft_kernel::run_at(threads, || {
            let mut ctx = routed();
            let (net, _) = two_pin_net(&ctx, 0);
            let row = {
                let snap = ctx.db.snapshot();
                let d = &snap.design;
                (0..d.segs.len())
                    .find(|&r| *d.segs.alive.get(r) && d.segs.net.get(r).raw() == net)
                    .unwrap()
            };
            commit(&mut ctx, |t| t.delete_seg(SegId::new(row)).unwrap());
            let out = eco(&mut ctx);
            (
                wiring(&ctx),
                out["rerouted_nets"].clone(),
                out["violations"].clone(),
            )
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

/// Breaks when a wire against the direction of its layer, with the width that the technology has for it, is refused for
/// another reason, or is taken as a narrower one.
#[test]
fn a_wider_wire_against_the_direction_is_refused_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let mut ctx = routed_with(&wider_sclib(&reg, dir.path(), &["met2"]));
    let wire = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_ref().unwrap();
        let met2 = libs.layers().iter().position(|l| l.name == "met2").unwrap();
        let mut wire = (0..d.segs.len())
            .filter(|&r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular)
            .map(|r| d.segs.row(SegId::new(r)))
            .find(|s| s.layer.index() == met2)
            .unwrap();
        assert_eq!(wire.a.x, wire.b.x, "met2 is vertical");
        wire.b = wire.a;
        wire.b.x += 1_000;
        wire.width = libs.wire_width(wire.layer, true);
        assert_eq!(wire.width, libs.layers()[met2].width + 100);
        wire
    };
    commit(&mut ctx, |t| {
        t.add_seg(wire).unwrap();
    });
    let e = run(&reg, "route.eco", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0061");
    assert!(
        e.message.contains("against the direction of layer `met2`"),
        "{}",
        e.message
    );
}

#[test]
fn a_design_with_no_wiring_is_refused_with_its_code() {
    let reg = standard();
    let mut ctx = routed();
    let rows: Vec<u32> = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.segs.len())
            .filter(|&r| *d.segs.alive.get(r))
            .collect()
    };
    let vias: Vec<u32> = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.vias.len())
            .filter(|&r| *d.vias.alive.get(r))
            .collect()
    };
    commit(&mut ctx, |t| {
        for r in rows {
            t.delete_seg(SegId::new(r)).unwrap();
        }
        for r in vias {
            t.delete_via(craft_core::id::ViaId::new(r)).unwrap();
        }
    });
    let e = run(&reg, "route.eco", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0060");
}
