#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_core::geom::{Orient, Point};
use craft_db::{Db, PlaceStatus};
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::json;

use crate::Registry;
use craft_cmd_base::BuildId;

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
    let hd = craft_testdata::sky130_hd();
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
    std::fs::write(&v, craft_testdata::SKY130_FLAT_V).unwrap();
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
#[allow(clippy::cast_precision_loss, reason = "areas of a small test design")]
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
    // The sites are those of the rows in the design, the areas those of the boxes (1000 DBU to
    // the micron: 10^6 DBU^2 to the square micron).
    let sites: u64 = rows.iter().map(|&r| u64::from(*d.rows.count.get(r))).sum();
    assert_eq!(out["sites"], sites);
    assert_eq!(
        sites,
        rows.len() as u64 * out["sites_per_row"].as_u64().unwrap()
    );
    let area = |b: &serde_json::Value| {
        (b["x1"].as_i64().unwrap() - b["x0"].as_i64().unwrap()) as f64
            * (b["y1"].as_i64().unwrap() - b["y0"].as_i64().unwrap()) as f64
            / 1.0e6
    };
    assert_eq!(out["die_area_um2"].as_f64().unwrap(), area(&out["die"]));
    assert_eq!(out["core_area_um2"].as_f64().unwrap(), area(&out["core"]));
    assert_eq!(
        out["core_area_um2"].as_f64().unwrap(),
        (sites * 460 * 2720) as f64 / 1.0e6
    );
    assert!(out["core_area_um2"].as_f64().unwrap() < out["die_area_um2"].as_f64().unwrap());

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
        let layer = d.io_pins.layer_of(craft_core::id::IoPinId::new(pin));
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
#[allow(
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "lengths of a small test design"
)]
fn init_reports_the_cell_utilisation_and_the_raw_capacity() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let out = run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    // No blocks: the two utilisations are one number.
    let util = out["utilisation"].as_f64().unwrap();
    assert_eq!(out["cell_utilisation"].as_f64().unwrap(), util);
    // The core starts at (2300, 2720) with `sites_per_row` sites of 460 and `rows` rows of 2720.
    // Met2 has vertical tracks every 460 from 230, one per site column; met3 horizontal tracks
    // every 680 from 340, four per row. Raw capacity is tracks times the core length along them.
    let (n, rows) = (
        out["sites_per_row"].as_u64().unwrap() as f64,
        out["rows"].as_u64().unwrap() as f64,
    );
    let (w, h) = (n * 0.46, rows * 2.72);
    let raw = |name: &str| {
        let l = out["raw_capacity"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["layer"] == name)
            .unwrap();
        (
            l["direction"].as_str().unwrap().to_owned(),
            l["um"].as_f64().unwrap(),
        )
    };
    let (d2, met2) = raw("met2");
    let (d3, met3) = raw("met3");
    assert_eq!((d2.as_str(), d3.as_str()), ("vertical", "horizontal"));
    assert!((met2 - n * h).abs() < 1e-6, "{met2} {}", n * h);
    assert!(
        (met3 - rows * 4.0 * w).abs() < 1e-6,
        "{met3} {}",
        rows * 4.0 * w
    );
    let (diags, metrics) = ctx.env.events.take_sorted();
    let note = |code: &str| {
        diags
            .iter()
            .find(|d| d.2.code().as_str() == code)
            .unwrap_or_else(|| panic!("no {code}"))
            .2
            .clone()
    };
    let u = note("FLP0159");
    assert_eq!(u.severity(), craft_api::diag::Severity::Note);
    assert!(
        u.message.starts_with(&format!(
            "utilisation {util:.4} with 0 blocks of 0.0 um2, standard cell utilisation {util:.4}"
        )),
        "{}",
        u.message
    );
    let r = note("FLP0160");
    assert!(
        r.message.contains(&format!("met2 (v) {met2:.1} um")),
        "{}",
        r.message
    );
    assert!(
        r.message.contains(&format!("met3 (h) {met3:.1} um")),
        "{}",
        r.message
    );
    let get = |name: &str| metrics.iter().find(|m| m.name == name).unwrap().value;
    assert_eq!(get("floorplan.cell_utilisation"), util);
    assert_eq!(get("floorplan.raw_capacity.met3_um"), met3);
}

#[test]
fn tracks_report_the_raw_capacity_after_the_change() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let before = run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    let _ = diags(&mut ctx);
    // Twice the LEF pitch on met2: half the tracks, half the capacity.
    let out = run(
        &reg,
        "floorplan.tracks",
        &mut ctx,
        json!({"tracks": [{"layer": "met2", "x_offset_um": 0.23, "x_pitch_um": 0.92, "y_offset_um": 0.23, "y_pitch_um": 0.92}]}),
    )
    .unwrap();
    let um = |v: &serde_json::Value| {
        v["raw_capacity"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["layer"] == "met2")
            .unwrap()["um"]
            .as_f64()
            .unwrap()
    };
    let (a, b) = (um(&before), um(&out));
    assert!((b - a / 2.0).abs() <= a / 20.0, "{a} {b}");
    assert!(
        diags(&mut ctx)
            .iter()
            .any(|d| d.code().as_str() == "FLP0160")
    );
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
    // The totals are the sums over the strategies and the counts of the design.
    let sum = |k: &str| -> u64 {
        out["built"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b[k].as_u64().unwrap())
            .sum()
    };
    let snap = ctx.db.snapshot();
    let live =
        |alive: &craft_db::Column<bool>, n: u32| (0..n).filter(|&i| *alive.get(i)).count() as u64;
    assert_eq!(out["straps"], sum("segments"));
    assert_eq!(out["vias"], sum("vias"));
    assert_eq!(
        out["straps"],
        live(&snap.design.segs.alive, snap.design.segs.len())
    );
    assert_eq!(
        out["vias"],
        live(&snap.design.vias.alive, snap.design.vias.len())
    );
    // Rails 8 segments and no via, one vertical strap with 12 vias and one horizontal strap
    // with 1 via, and a vertical repair strap of the other net, which the plan leaves with no
    // strap over its rails, with 12 vias: 11 segments and 25 vias.
    assert_eq!((&out["straps"], &out["vias"]), (&json!(11), &json!(25)));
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
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].code().as_str(), "FLP0038");
    assert_eq!(d[1].code().as_str(), "FLP0054");
    assert!(
        d[1].message.contains("floating shapes: "),
        "{}",
        d[1].message
    );
    assert!(out["floating_shapes"].as_u64().unwrap() > 0);
    assert!(!out["floating"].as_array().unwrap().is_empty(), "{out}");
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

/// An extension of the name `pdn` whose section holds the bytes it is given.
#[derive(Debug)]
struct RawPdn(Vec<u8>);

impl craft_db::Extension for RawPdn {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        &sc_floorplan::PDN
    }

    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        let mut col: craft_db::Column<u8> = craft_db::Column::new();
        for &b in &self.0 {
            col.push(b);
        }
        Ok(vec![craft_db::checkpoint::RawSection {
            stored: None,
            name: "pdn.record",
            kind: craft_db::checkpoint::ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, _: &dyn craft_db::Extension) -> bool {
        false
    }

    fn retag(
        &self,
        _: craft_core::id::DpRegionId,
        _: Option<craft_core::id::DpRegionId>,
    ) -> Option<std::sync::Arc<dyn craft_db::Extension>> {
        None
    }

    fn dp_region_modules(&self, _: craft_core::id::DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[test]
fn a_checkpoint_with_an_old_power_grid_record_is_a_diagnostic() {
    // Format byte 1, one supply, one rails pattern without `pin_layer`, one strategy, not built,
    // and no `connects` or `via_arrays`.
    let mut old = vec![1, 1, 4];
    old.extend(b"VPWR");
    old.extend([0, 1, 4]);
    old.extend(b"VPWR");
    old.extend([1, 5]);
    old.extend(b"rails");
    old.extend([0, 2, 1, 4]);
    old.extend(b"grid");
    old.push(5);
    old.extend(b"rails");
    old.extend([1, 4]);
    old.extend(b"VPWR");
    old.extend([0, 0, 0, 1, 0]);
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_extension(std::sync::Arc::new(RawPdn(old))).unwrap();
    let _ = t.commit("old record");
    let cp = dir.path().join("old.sccp");
    craft_db::checkpoint::write(
        &db,
        craft_db::checkpoint::CheckpointHash::root(b"t"),
        "test",
        craft_api::fact::FactSet::new(),
        &cp,
    )
    .unwrap();
    let e = craft_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry())
        .err()
        .unwrap();
    let d = Diagnostic::from(e);
    assert!(d.message.contains("pdn.record"), "{}", d.message);
    assert!(d.message.contains("does not decode"), "{}", d.message);
    assert_eq!(d.code().as_str(), "DB0106");
}
