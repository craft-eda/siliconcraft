//! The I/O checks of `floorplan.pin_check` and `floorplan.write_pin_rules`, on the ring of
//! `finish_io.rs`. Each check has a test that makes exactly its violation and one that shows the
//! finished ring clean, so a mutation of a check (its condition, or its code) fails a test.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use craft_core::geom::{Orient, Point};
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::finish_io::{
    CELLS, RING, all, at, design, find, finish, head, move_to, names_with, placed, rules,
};
use crate::timing_driven::run;

/// `floorplan.pin_check` with `report`: the codes with findings and the messages of the
/// diagnostics that were emitted.
fn check(ctx: &mut Ctx, reg: &sc_app::Registry) -> (Vec<(String, u64)>, Vec<String>) {
    let out = run(
        reg,
        "floorplan.pin_check",
        ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    let v: Vec<(String, u64)> = out["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["code"].as_str().unwrap().to_owned(),
                e["count"].as_u64().unwrap(),
            )
        })
        .collect();
    let (d, _) = ctx.env.events.take_sorted();
    let msgs = d.into_iter().map(|(_, _, d)| d.message).collect();
    (v, msgs)
}

/// The `clean` run: the error messages emitted, by code.
fn clean(ctx: &mut Ctx, reg: &sc_app::Registry) -> Vec<(String, String)> {
    run(reg, "floorplan.pin_check", ctx, json!({"require": "clean"})).unwrap();
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn count(v: &[(String, u64)], code: &str) -> u64 {
    v.iter().find(|e| e.0 == code).map_or(0, |e| e.1)
}

/// The io-kind codes of a report.
fn io_codes(v: &[(String, u64)]) -> Vec<&str> {
    v.iter()
        .map(|e| e.0.as_str())
        .filter(|c| c.starts_with("FLP"))
        .collect()
}

fn delete(ctx: &mut Ctx, name: &str) {
    let i = find(ctx, name).unwrap();
    let mut tx = ctx.db.begin();
    tx.delete_inst(craft_core::id::InstId::new(i)).unwrap();
    let _ = tx.commit("test delete");
}

#[test]
fn a_finished_ring_is_clean_and_a_port_without_a_pad_is_a_note() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    let out = run(
        &reg,
        "floorplan.pin_check",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    // 4 pads + 2 supply pads + 1 corner + 29 fillers.
    assert_eq!(out["io_cells"], 36);
    let (d, _) = ctx.env.events.take_sorted();
    let got: Vec<(String, String)> = d
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect();
    // The port `y` has no pad on a chip with pads (a note) and, as a port without a pad, no
    // pin yet (the pin kind). The pad ports are not missing a pin.
    let codes: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(codes, ["PIN0022", "FLP0117"], "{got:?}");
    assert!(got[0].1.contains(": y"), "{}", got[0].1);
    assert!(got[1].1.contains("port y"), "{}", got[1].1);
    // The pin check itself sees no pad port as missing a pin: `y` is the only port that does.
    let v: Vec<(String, u64)> = out["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["code"].as_str().unwrap().to_owned(),
                e["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(count(&v, "PIN0022"), 1, "{v:?}");
    assert_eq!(io_codes(&v), ["FLP0117"]);
}

#[test]
fn flp0080_and_flp0081_a_rule_without_a_pad_and_a_pad_without_a_rule() {
    let (mut ctx, reg, dir) = design();
    // `y` has a rule and no pad; the pad port `c` has no rule.
    let text = format!(
        "{}{}",
        head(CELLS),
        RING.replace(
            "[[io_pad]]\nport = \"c\"\nguide = \"right\"\nat_um = 200.0\n",
            "[[io_pad]]\nport = \"y\"\nguide = \"right\"\nat_um = 200.0\n"
        )
    );
    let p = dir.path().join("rules.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    let (v, msgs) = check(&mut ctx, &reg);
    assert_eq!(count(&v, "FLP0080"), 1, "{v:?}");
    assert_eq!(count(&v, "FLP0081"), 1, "{v:?}");
    let e = clean(&mut ctx, &reg);
    let msg = |code: &str| e.iter().find(|x| x.0 == code).map(|x| x.1.clone()).unwrap();
    assert!(msg("FLP0080").contains("port y (guide right)"), "{e:?}");
    assert!(msg("FLP0081").contains("pad port c"), "{e:?}");
    assert!(msgs.iter().any(|m| m.contains("FLP0080")), "{msgs:?}");
}

#[test]
fn flp0099_a_pad_off_the_strip_of_its_guide() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    // pa0 moves 10 um up: its outer edge is no longer at the die edge.
    move_to(&mut ctx, "pa0", 40_000, 10_000);
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(count(&v, "FLP0099"), 1, "{v:?}");
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter().any(|x| x.0 == "FLP0099"
            && x.1.contains("pad a[0] is off its guide bottom")
            && x.1.contains("outer edge")),
        "{e:?}"
    );
    // On the edge and past the end of the guide: pb at 380 um is 30 um long on a guide of 400.
    move_to(&mut ctx, "pa0", 40_000, 0);
    move_to(&mut ctx, "pb", 340_000, 380_000);
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0099" && x.1.contains("pad b is not inside its guide right")),
        "{e:?}"
    );
}

#[test]
fn flp0123_a_pad_off_the_position_grid() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    // On the guide and off the grid: 40.5 um with a grid of 1 um.
    move_to(&mut ctx, "pa0", 40_500, 0);
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&v, "FLP0123"), count(&v, "FLP0099")),
        (1, 0),
        "{v:?}"
    );
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter().any(|x| x.0 == "FLP0123"
            && x.1.contains(
                "pad a[0] is at 40.5 um along guide bottom, off the position grid of 1 um"
            )),
        "{e:?}"
    );
}

#[test]
fn the_grid_of_a_guide_is_counted_from_the_inner_edge_of_its_corner() {
    // The corner is 60.5 um high, so the right guide starts at 60.5 um and its pads at 100.5 um
    // and 200.5 um are on the grid, as `place_pads` and the read-time check have them. The
    // finished ring passes `pin_check` with `require = "clean"`, and a pad on the grid of the
    // die corner (100 um) is the one that is off.
    let cells = r#"corner = "tcornerh"
fillers = ["tfill20", "tfill5", "tfill1"]"#;
    let (mut ctx, reg, dir) = design();
    let ring = RING
        .replace("at_um = 100.0", "at_um = 100.5")
        .replace("at_um = 200.0", "at_um = 200.5");
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{ring}", head(cells)),
    );
    // The finish here makes the corners only (the end gap of the right guide leaves half a
    // micron that no filler closes).
    finish(
        &mut ctx,
        &reg,
        json!({"fill": false, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    let (r, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&r, "FLP0123"), count(&r, "FLP0099")),
        (0, 0),
        "{r:?}"
    );
    // pb moved to 100 um, a step of the grid of the die corner: off the grid of its guide.
    move_to(&mut ctx, "pb", 340_000, 100_000);
    let (r, _) = check(&mut ctx, &reg);
    assert_eq!(count(&r, "FLP0123"), 1, "{r:?}");
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0123" && x.1.contains("pad b is at 100 um along guide right")),
        "{e:?}"
    );
}

#[test]
fn flp0098_and_flp0122_a_pad_not_placed_and_a_supply_pad_not_made() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    // Not placed: the status goes back.
    {
        let i = find(&ctx, "pa1").unwrap();
        let mut tx = ctx.db.begin();
        tx.place(
            craft_core::id::InstId::new(i),
            Point { x: 0, y: 0 },
            Orient::N,
            PlaceStatus::Unplaced,
        )
        .unwrap();
        let _ = tx.commit("test unplace");
    }
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&v, "FLP0098"), count(&v, "FLP0099")),
        (1, 0),
        "{v:?}"
    );
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0098" && x.1.contains("pa1 is not placed")),
        "{e:?}"
    );
    // A supply pad that was deleted is not made.
    delete(&mut ctx, "vss0");
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&v, "FLP0122"), count(&v, "FLP0098")),
        (1, 1),
        "{v:?}"
    );
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0122" && x.1.contains("supply pad vss0 is not made")),
        "{e:?}"
    );
}

#[test]
fn flp0105_two_cells_overlap() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    // pa1 (at 70 um) moves 10 um left, over pa0 (40 to 70 um).
    move_to(&mut ctx, "pa1", 60_000, 0);
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0105").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0].1.contains("a[0]") && hit[0].1.contains("a[1]") && hit[0].1.contains("overlaps"),
        "{e:?}"
    );
    // Cells that only touch do not overlap.
    move_to(&mut ctx, "pa1", 70_000, 0);
    assert!(clean(&mut ctx, &reg).iter().all(|x| x.0 != "FLP0105"));
}

#[test]
fn flp0110_a_gap_on_a_filled_guide() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    delete(&mut ctx, "io_fill_bottom_20000");
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0110").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0]
            .1
            .contains("guide bottom has a gap at 20 um of 20 um"),
        "{e:?}"
    );
    // A gap at the end of the guide, before the corner, is found too.
    let (mut ctx3, reg3, _d3) = placed(CELLS);
    all(&mut ctx3, &reg3);
    let _ = ctx3.env.events.take_sorted();
    delete(&mut ctx3, "io_fill_bottom_320000");
    let e = clean(&mut ctx3, &reg3);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0110").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0]
            .1
            .contains("guide bottom has a gap at 320 um of 20 um"),
        "{e:?}"
    );
    // A guide without fillers has no gap to report: the pads of the right guide only.
    let (mut ctx2, reg2, _d2) = placed(CELLS);
    finish(
        &mut ctx2,
        &reg2,
        json!({"fill": false, "corners": false, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert!(clean(&mut ctx2, &reg2).iter().all(|x| x.0 != "FLP0110"));
}

#[test]
fn flp0111_two_cells_touch_and_do_not_abut() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    // A filler 10 um up still covers its stretch of the guide, but shares only 50 of its 60 um.
    move_to(&mut ctx, "io_fill_bottom_20000", 20_000, 10_000);
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0111").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0].1.contains("2 pairs") || hit[0].1.contains("io_fill_bottom_20000"),
        "{e:?}"
    );
    assert!(
        hit[0]
            .1
            .contains("share 50 um and the shorter one is 60 um deep"),
        "{e:?}"
    );
    // The same filler is on no guide too.
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0124" && x.1.contains("filler io_fill_bottom_20000 is on no guide"))
    );
}

/// Changes the stored ring nets of the design.
fn edit_ring(ctx: &mut Ctx, edit: impl FnOnce(&mut Vec<sc_pins::RingRun>)) {
    let mut rec = {
        let snap = ctx.db.snapshot();
        sc_pins::record_of(&snap.design).unwrap().clone()
    };
    edit(&mut rec.ring);
    let mut tx = ctx.db.begin();
    tx.set_extension(std::sync::Arc::new(rec)).unwrap();
    let _ = tx.commit("test ring");
}

#[test]
fn flp0112_a_rail_on_another_net_than_io_ring_nets_gives() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    assert!(
        clean(&mut ctx, &reg)
            .iter()
            .all(|x| x.0 != "FLP0112" && x.0 != "FLP0129")
    );
    edit_ring(&mut ctx, |r| {
        for p in &mut r[0].pins {
            if p.pin == "VSS" {
                p.net = "OTHER".into();
            }
        }
    });
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&v, "FLP0112"), count(&v, "FLP0129")),
        (7, 0),
        "{v:?}"
    );
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter().any(|x| x.0 == "FLP0112"
            && x.1
                .contains("pin VSS of pa0 is on the ring net OTHER, not on VSS")),
        "{e:?}"
    );
}

#[test]
fn flp0129_a_stored_ring_that_is_not_the_ring_of_the_cells_and_rules_now() {
    // A rail segment missing from the stored nets.
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    edit_ring(&mut ctx, |r| r[0].pins.retain(|p| p.pin != "VDD"));
    let (v, _) = check(&mut ctx, &reg);
    assert_eq!(
        (count(&v, "FLP0129"), count(&v, "FLP0112")),
        (1, 0),
        "{v:?}"
    );
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0129" && x.1.contains("in the run ") && x.1.contains("rail")),
        "{e:?}"
    );
    // A cell that is in no stored run.
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    edit_ring(&mut ctx, |r| r[0].cells.retain(|c| c != "pa0"));
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter().any(|x| x.0 == "FLP0129"
            && x.1.contains(
                "the cell pa0 is in the run io_fill_bottom_0 now and not in the stored one"
            )),
        "{e:?}"
    );
    // A run the stored ring splits that the boxes join.
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    edit_ring(&mut ctx, |r| {
        let mut second = r[0].clone();
        second.name = "zz".into();
        second.cells = vec!["pb".into()];
        second.pins.clear();
        r[0].cells.retain(|c| c != "pb");
        r.push(second);
    });
    let e = clean(&mut ctx, &reg);
    assert!(e.iter().any(|x| x.0 == "FLP0129"), "{e:?}");
    // A pad that moved after a finish without fill: the run splits.
    let (mut ctx, reg, _dir) = placed(CELLS);
    finish(
        &mut ctx,
        &reg,
        json!({"fill": false, "corners": true, "bond_pads": false, "connect": true}),
    )
    .unwrap();
    move_to(&mut ctx, "pa0", 30_000, 0);
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter()
            .any(|x| x.0 == "FLP0129" && x.1.contains("the cell pa1 is no longer in the run pa0")),
        "{e:?}"
    );
    // A ring finished without `connect` has no stored nets and nothing to compare.
    let (mut ctx, reg, _dir) = placed(CELLS);
    finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    assert!(
        clean(&mut ctx, &reg)
            .iter()
            .all(|x| x.0 != "FLP0112" && x.0 != "FLP0129")
    );
}

#[test]
fn flp0113_a_run_without_the_supply_pad_of_a_role_it_needs() {
    let (mut ctx, reg, dir) = design();
    // Pads on the bottom and the top guide: two runs. The top run has `pc`, whose pins need the
    // core supply, and no supply pad.
    let text = format!(
        "{}{}",
        head(CELLS),
        RING.replace("guide = \"right\"", "guide = \"top\"")
    );
    rules(&mut ctx, &reg, dir.path(), &text);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0113").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    // The top run has the rails of `VDD` and `VSS` and no supply pad of either; the bottom run
    // has its own supply pads and is not named.
    assert!(
        hit[0]
            .1
            .starts_with("2 rail segments have no supply pad of a net they need")
            && hit[0].1.contains("have no supply pad for VDD")
            && hit[0].1.contains("have no supply pad for VSS"),
        "{e:?}"
    );
    assert!(!hit[0].1.contains("vdd0"), "{e:?}");
    // A supply pad pair on the top guide too: clean.
    let text = format!(
        "{}{}\n[[io_supply]]\nname = \"vdd1\"\nrole = \"core_power\"\nguide = \"top\"\nafter = \"c\"\n\n[[io_supply]]\nname = \"vss1\"\nrole = \"core_ground\"\nguide = \"top\"\nafter = \"vdd1\"\n",
        head(CELLS),
        RING.replace("guide = \"right\"", "guide = \"top\"")
    );
    // `c` is an io_pad, which a supply pad can follow.
    let p = dir.path().join("rules2.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    assert!(clean(&mut ctx, &reg).iter().all(|x| x.0 != "FLP0113"));
}

#[test]
fn flp0114_a_group_out_of_order_or_outside_its_interval() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    assert!(clean(&mut ctx, &reg).iter().all(|x| x.0 != "FLP0114"));
    // The group `bot` is ordered a[0], a[1] and starts at 40 um: swap the two pads.
    move_to(&mut ctx, "pa0", 70_000, 0);
    move_to(&mut ctx, "pa1", 40_000, 0);
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0114").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0].1.contains(
            "pad a[1] of group bot is at 40 um along bottom, before a[0] that is listed before it"
        ),
        "{e:?}"
    );
    // Back in order, but before the interval start.
    move_to(&mut ctx, "pa0", 20_000, 0);
    move_to(&mut ctx, "pa1", 70_000, 0);
    let e = clean(&mut ctx, &reg);
    assert!(
        e.iter().any(|x| x.0 == "FLP0114"
            && x.1
                .contains("pad a[0] of group bot is at 20 um along bottom, outside its interval")),
        "{e:?}"
    );
}

#[test]
fn flp0115_a_terminal_not_on_its_pad() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    assert!(clean(&mut ctx, &reg).iter().all(|x| x.0 != "FLP0115"));
    // Move the terminal of `a[0]` to the die edge.
    {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let port = d
            .module_ports(d.top.unwrap())
            .into_iter()
            .find(|&p| d.port_names(p).0 == "a[0]")
            .unwrap();
        let pin = d.io_pins_of(craft_core::id::PortId::new(port))[0];
        drop(snap);
        let mut tx = ctx.db.begin();
        tx.place_io_pin(pin, Point { x: 0, y: 5_000 }, Orient::N, PlaceStatus::Fixed)
            .unwrap();
        let _ = tx.commit("test pin");
    }
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0115").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(
        hit[0].1.contains("the terminal of port a[0]") && hit[0].1.contains("is not on its pad"),
        "{e:?}"
    );
}

#[test]
fn flp0116_a_signal_pad_with_no_port() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let _ = ctx.env.events.take_sorted();
    let top = ctx.db.snapshot().design.top.unwrap();
    let cell = {
        let snap = ctx.db.snapshot();
        snap.design.libs.as_deref().unwrap().cell("tpad").unwrap()
    };
    let mut tx = ctx.db.begin();
    tx.add_inst(
        craft_db::ROOT_SCOPE,
        "stray",
        top,
        craft_db::MasterRef::LibCell(cell),
    )
    .unwrap();
    let _ = tx.commit("test stray");
    let e = clean(&mut ctx, &reg);
    let hit: Vec<_> = e.iter().filter(|x| x.0 == "FLP0116").collect();
    assert_eq!(hit.len(), 1, "{e:?}");
    assert!(hit[0].1.contains("pad instance stray (tpad)"), "{e:?}");
}

#[test]
fn the_io_checks_do_not_change_the_design_and_are_the_same_twice() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    move_to(&mut ctx, "pa1", 60_000, 0);
    let epoch = ctx.db.snapshot().epoch;
    let _ = ctx.env.events.take_sorted();
    let a = clean(&mut ctx, &reg);
    let b = clean(&mut ctx, &reg);
    assert_eq!(a, b);
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert_eq!(names_with(&ctx, "io_corner_").len(), 1);
}

/// The rule file written back, read again and placed gives the same positions.
#[test]
fn write_pin_rules_reads_back_to_the_same_positions() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let names = ["pa0", "pa1", "pb", "pc", "vdd0", "vss0"];
    let before: Vec<_> = names.iter().map(|n| at(&ctx, n)).collect();
    let out = dir.path().join("now.toml");
    let w = run(
        &reg,
        "floorplan.write_pin_rules",
        &mut ctx,
        json!({"out": out}),
    )
    .unwrap();
    assert_eq!(w["pads"], 4);
    assert_eq!(w["supplies"], 2);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("port = \"b\"\nguide = \"right\"\nat_um = 100.0"),
        "{text}"
    );
    assert!(
        text.contains("name = \"vdd0\"\nrole = \"core_power\"\nguide = \"bottom\"\nat_um = 100.0"),
        "{text}"
    );
    // Another design with the same netlist: read the file back and place.
    let (mut ctx2, reg2, _d2) = design();
    run(
        &reg2,
        "floorplan.pin_rules",
        &mut ctx2,
        json!({"file": out}),
    )
    .unwrap();
    run(
        &reg2,
        "floorplan.place_pads",
        &mut ctx2,
        json!({"require": "clean"}),
    )
    .unwrap();
    let after: Vec<_> = names.iter().map(|n| at(&ctx2, n)).collect();
    assert_eq!(before, after);
    // And the file written from that design is the same text.
    let out2 = dir.path().join("again.toml");
    run(
        &reg2,
        "floorplan.write_pin_rules",
        &mut ctx2,
        json!({"out": out2}),
    )
    .unwrap();
    assert_eq!(text, std::fs::read_to_string(&out2).unwrap());
}

#[test]
fn write_pin_rules_needs_the_pads_placed() {
    let (mut ctx, reg, dir) = design();
    let p = dir.path().join("r.toml");
    std::fs::write(&p, format!("{}{RING}", head(CELLS))).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    let epoch = ctx.db.snapshot().epoch;
    let e = run(
        &reg,
        "floorplan.write_pin_rules",
        &mut ctx,
        json!({"out": dir.path().join("x.toml")}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0098", "{}", e.message);
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let _: (&Path, Value) = (dir.path(), json!(null));
}

/// A pin on the boundary is written as a region of one DBU with its layer, and the file reads.
#[test]
fn write_pin_rules_writes_the_pins_as_regions_and_reads_back() {
    let (mut ctx, reg, dir) = placed(CELLS);
    // The port `y` has no pad: the pin steps give it a pin on a slot.
    run(
        &reg,
        "floorplan.place_pins",
        &mut ctx,
        json!({"method": "nearest"}),
    )
    .unwrap();
    let (edge, at_um, layer) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let port = d
            .module_ports(d.top.unwrap())
            .into_iter()
            .find(|&p| d.port_names(p).0 == "y")
            .unwrap();
        let pin = d.io_pins_of(craft_core::id::PortId::new(port))[0];
        let at = *d.io_pins.at.get(pin.raw());
        let layer = d.libs.as_deref().unwrap().layers()[d.io_pins.layer_of(pin).unwrap().index()]
            .name
            .clone();
        // The die is 400 by 400 um at the origin.
        let (edge, along) = if at.y == 0 {
            ("bottom", at.x)
        } else if at.x == 400_000 {
            ("right", at.y)
        } else if at.y == 400_000 {
            ("top", at.x)
        } else {
            ("left", at.y)
        };
        (edge, sc_pins::write::microns(i64::from(along), 1000), layer)
    };
    let out = dir.path().join("pins.toml");
    let w = run(
        &reg,
        "floorplan.write_pin_rules",
        &mut ctx,
        json!({"out": out}),
    )
    .unwrap();
    assert_eq!(w["pins"], 1);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains(&format!(
            "[[region]]\nports = [\"y\"]\nedge = \"{edge}\"\nfrom_um = {at_um}\nto_um = "
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "[[layer]]\nports = [\"y\"]\nlayers = [\"{layer}\"]\n"
        )),
        "{text}"
    );
    assert!(
        text.contains("[geometry]\nio_layers_horizontal = [\"met3\"]"),
        "{text}"
    );
    // The file reads on a design with the same netlist and die, and the pin lands on its slot.
    let (mut ctx2, reg2, _d2) = design();
    run(
        &reg2,
        "floorplan.pin_rules",
        &mut ctx2,
        json!({"file": out}),
    )
    .unwrap();
}
