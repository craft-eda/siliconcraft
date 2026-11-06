#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_core::geom::{Orient, Point};
use sc_db::{Db, PlaceStatus};
use sc_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::json;

use crate::{BuildId, Registry};

pub(super) fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

pub(super) fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

pub(super) fn run(
    reg: &Registry,
    id: &str,
    ctx: &mut Ctx,
    p: serde_json::Value,
) -> Result<serde_json::Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// Builds the sky130 library into `dir/hd.sclib`.
pub(super) fn sclib(reg: &Registry, dir: &std::path::Path) -> String {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir.join("hd.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    run(reg, "lib.build", &mut new_ctx(), p).unwrap();
    out
}

/// A session with the library loaded and the flat sky130 netlist read: 21 cells and 10 top
/// ports, no floorplan.
pub(super) fn netlist(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let lib = sclib(reg, dir);
    let mut ctx = new_ctx();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let v = dir.join("n.v");
    std::fs::write(&v, sc_io::testdata::SKY130_FLAT_V).unwrap();
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

pub(super) fn args() -> serde_json::Value {
    json!({
        "utilisation": 0.5,
        "aspect_ratio": 1.0,
        "core_margin_um": 2.0,
        "site": "unithd",
        "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
    })
}

#[test]
fn floorplan_init_contract() {
    let reg = standard();
    let m = reg.command("floorplan.init").unwrap().meta();
    assert_eq!(m.requires, [Fact::Library, Fact::Netlist]);
    assert_eq!(m.provides, [Fact::Floorplan]);
    assert_eq!(
        m.invalidates,
        [
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted
        ]
    );
    assert_eq!(
        m.plain_strings,
        [
            "site",
            "io_layers_horizontal",
            "io_layers_vertical",
            "tracks[].layer"
        ]
    );
    assert!(m.undoable);
    assert_eq!(m.knobs, [] as [&str; 0]);
}

#[test]
fn utilisation_aspect_ratio_and_margin_are_required() {
    let reg = standard();
    let mut ctx = Ctx::new(Db::new());
    for missing in ["utilisation", "aspect_ratio", "core_margin_um"] {
        let mut p = args();
        p.as_object_mut().unwrap().remove(missing);
        let e = run(&reg, "floorplan.init", &mut ctx, p).unwrap_err();
        assert!(e.message.contains(missing), "{missing}: {}", e.message);
    }
}

#[test]
fn failed_init_leaves_epoch() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let before = ctx.db.snapshot();
    let mut bad = args();
    bad["utilisation"] = json!(1.5);
    let e = run(&reg, "floorplan.init", &mut ctx, bad).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0001", "{e:?}");
    let mut bad = args();
    bad["io_layers_vertical"] = json!(["nope"]);
    let e = run(&reg, "floorplan.init", &mut ctx, bad).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0006", "{e:?}");
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
}

#[test]
fn undo_restores() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let before = ctx.db.snapshot();
    run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    let done = ctx.db.snapshot();
    assert_ne!(before.epoch, done.epoch);
    assert!(!before.design.content_eq(&done.design));
    ctx.db.undo().unwrap();
    let back = ctx.db.snapshot();
    assert!(before.design.content_eq(&back.design));
    assert!(back.design.die.is_none());
    // And the command can run again on the restored design.
    run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
}

#[test]
fn sky130_flat_netlist_gets_a_floorplan() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let out = run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    assert_eq!(out["site"], "unithd");
    assert_eq!(out["io_pins"], 10);
    assert_eq!(
        (&out["io_layers_horizontal"], &out["io_layers_vertical"]),
        (&json!(["met3"]), &json!(["met2"]))
    );
    // 2 um margin: 2000 DBU rounded up to 5 sites (2300) in x and 1 row (2720) in y.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let die = d.die.unwrap();
    assert_eq!((die.lo.x, die.lo.y), (0, 0));
    let rows: Vec<u32> = (0..d.rows.len())
        .filter(|&i| *d.rows.alive.get(i))
        .collect();
    assert_eq!(rows.len() as u64, out["rows"].as_u64().unwrap());
    let origin = *d.rows.origin.get(rows[0]);
    assert_eq!(origin, Point { x: 2300, y: 2720 });
    let width = i64::from(*d.rows.count.get(rows[0])) * 460;
    assert_eq!(i64::from(die.hi.x), 2300 + width + 2300);
    let height = i64::try_from(rows.len()).unwrap() * 2720;
    assert_eq!(i64::from(die.hi.y), 2720 + height + 2720);
    for (k, &r) in rows.iter().enumerate() {
        let want = if k % 2 == 0 { Orient::N } else { Orient::FS };
        assert_eq!(*d.rows.orient.get(r), want, "row {k}");
        assert_eq!(
            d.rows.origin.get(r).y,
            2720 + i32::try_from(k).unwrap() * 2720
        );
    }
    // Utilisation as built is at most the request (the core only grows when rounded up) and
    // within one site and one row of it.
    let util = out["utilisation"].as_f64().unwrap();
    assert!(util <= 0.5 && util > 0.4, "{util}");

    // Ten pins in port order on the die edge, placed: met2 (vertical tracks, pitch 460 from
    // 230) on the bottom and top edges, met3 (horizontal tracks, pitch 680 from 340) on the
    // left and right edges, on every other track, at least 1 um (the default keep-out) from
    // each corner.
    let pins: Vec<u32> = (0..d.io_pins.len())
        .filter(|&i| *d.io_pins.alive.get(i))
        .collect();
    assert_eq!(pins.len(), 10);
    let libs = d.libs.as_deref().unwrap();
    let (met2, met3) = (libs.layer("met2").unwrap(), libs.layer("met3").unwrap());
    let mut last_port = None;
    for &pin in &pins {
        let at = *d.io_pins.at.get(pin);
        let layer = d.io_pins.layer_of(sc_core::id::IoPinId::new(pin));
        if at.y == 0 || at.y == die.hi.y {
            assert_eq!(layer, Some(met2), "pin {pin} at {at:?}");
            assert_eq!((at.x - 230) % 920, 0, "pin {pin} at {at:?}");
            assert!(
                at.x >= 1000 && at.x <= die.hi.x - 1000,
                "pin {pin} at {at:?}"
            );
        } else {
            assert!(at.x == 0 || at.x == die.hi.x, "pin {pin} at {at:?}");
            assert_eq!(layer, Some(met3), "pin {pin} at {at:?}");
            assert_eq!((at.y - 340) % 1360, 0, "pin {pin} at {at:?}");
            assert!(
                at.y >= 1000 && at.y <= die.hi.y - 1000,
                "pin {pin} at {at:?}"
            );
        }
        assert_eq!(*d.io_pins.status.get(pin), PlaceStatus::Placed);
        let port = d.io_pins.port.get(pin).raw();
        assert!(last_port.is_none_or(|p| p < port), "port order");
        last_port = Some(port);
    }
    // The first pin is on the bottom edge (counter-clockwise from the lower-left corner).
    assert_eq!(d.io_pins.at.get(pins[0]).y, 0);
    // Each pin rule took its default, with a note.
    let notes: Vec<String> = diags(&mut ctx)
        .iter()
        .filter(|n| n.code().as_str() == "PIN0001")
        .map(|n| n.message.clone())
        .collect();
    assert_eq!(notes.len(), 3, "{notes:?}");
    assert!(
        notes[2]
            .ends_with(": 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)"),
        "{notes:?}"
    );

    // A second run refuses to overwrite and changes nothing.
    let epoch = snap.epoch;
    let e = run(&reg, "floorplan.init", &mut ctx, args()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0004", "{e:?}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn two_core_sites_need_a_named_site() {
    // sky130 has the sites `unithd` and `unithddbl`, both CORE.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let before = ctx.db.snapshot();
    let mut p = args();
    p.as_object_mut().unwrap().remove("site");
    let e = run(&reg, "floorplan.init", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0002", "{e:?}");
    assert_eq!(
        e.message,
        "2 CORE sites; name one in `site`; CORE sites: unithd, unithddbl"
    );
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
}

fn diags(ctx: &mut Ctx) -> Vec<Diagnostic> {
    let (events, _) = ctx.env.events.take_sorted();
    events.into_iter().map(|(_, _, d)| d).collect()
}

/// The flat netlist with a floorplan, the sky130 supply nets and the `pdn` knob defaults.
fn supplied(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let mut ctx = netlist(reg, dir);
    for d in super::pdn::PdnKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    run(reg, "floorplan.init", &mut ctx, args()).unwrap();
    let out = run(
        reg,
        "floorplan.supply_nets",
        &mut ctx,
        json!({"nets": [
            {"name": "VPWR", "use": "power", "pins": ["VPWR", "VPB"]},
            {"name": "VGND", "use": "ground", "pins": ["VGND", "VNB"]},
        ]}),
    )
    .unwrap();
    assert_eq!(out["added"], json!(["VPWR", "VGND"]));
    assert_eq!(out["unconnected_pins"], json!(0));
    let _ = diags(&mut ctx);
    ctx
}

#[test]
fn the_default_plan_is_a_note_and_the_grid_undoes() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = supplied(&reg, dir.path());
    let out = run(&reg, "floorplan.pdn_plan", &mut ctx, json!({})).unwrap();
    assert_eq!(out["strategies"], json!(["rails", "straps_v", "straps_h"]));
    let d = diags(&mut ctx);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "FLP0035");
    assert!(
        d[0].message.contains(
            "straps_v: vertical straps on met4, width 1.6 um, spacing 11.97 um, pitch 27.14 um, offset 13.57 um"
        ),
        "{}",
        d[0].message
    );
    let before = ctx.db.snapshot();
    let out = run(&reg, "floorplan.pdn", &mut ctx, json!({})).unwrap();
    assert_eq!(out["built"][0]["name"], json!("rails"));
    assert_ne!(before.epoch, ctx.db.snapshot().epoch);
    ctx.db.undo().unwrap();
    assert!(before.design.content_eq(&ctx.db.snapshot().design));
}

#[test]
fn pdn_check_reports_or_fails() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = supplied(&reg, dir.path());
    run(&reg, "floorplan.pdn_plan", &mut ctx, json!({})).unwrap();
    // Rails only: each rail but one floats.
    run(
        &reg,
        "floorplan.pdn",
        &mut ctx,
        json!({"strategies": ["rails"]}),
    )
    .unwrap();
    let _ = diags(&mut ctx);
    let out = run(
        &reg,
        "floorplan.pdn_check",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    let d = diags(&mut ctx);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "FLP0038");
    assert!(out["floating_shapes"].as_u64().unwrap() > 0);
    run(
        &reg,
        "floorplan.pdn_check",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let codes: Vec<_> = diags(&mut ctx)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["FLP0030"]);
    // Removing with both a tag and a use is refused and changes nothing.
    let before = ctx.db.snapshot();
    let e = run(
        &reg,
        "floorplan.pdn_remove",
        &mut ctx,
        json!({"strategies": ["rails"], "use": "followpin"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0041");
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    let out = run(
        &reg,
        "floorplan.pdn_remove",
        &mut ctx,
        json!({"use": "followpin"}),
    )
    .unwrap();
    assert_eq!(out["removed"], json!(["rails"]));
}
