#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_db::PlaceStatus;
use craft_db::checkpoint::{CheckpointHash, write};
use craft_kernel::Ctx;
use sc_pins::{PinBoundary, PinRecord};
use serde_json::json;

use crate::floorplan::tests::{args, netlist, run, standard};
use crate::registry::Registry;

const RULES: &str = "crates/sc-app/help/data/pins.toml";

fn rules_file() -> String {
    // Read at run time: a cloned test binary keeps the compile-time folder.
    format!(
        "{}/../../{RULES}",
        std::env::var("CARGO_MANIFEST_DIR").unwrap()
    )
}

fn none() -> serde_json::Value {
    let mut a = args();
    a["pins"] = json!("none");
    a
}

fn diags(ctx: &mut Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn codes(ctx: &mut Ctx) -> Vec<String> {
    diags(ctx).into_iter().map(|d| d.0).collect()
}

fn record(ctx: &Ctx) -> PinRecord {
    sc_pins::record_of(&ctx.db.snapshot().design)
        .unwrap()
        .clone()
}

fn place(
    reg: &Registry,
    ctx: &mut Ctx,
    port: &str,
    layer: &str,
    at: [f64; 2],
) -> serde_json::Value {
    run(
        reg,
        "floorplan.place_pin",
        ctx,
        json!({"port": port, "layer": layer, "at_um": at}),
    )
    .unwrap()
}

fn check(reg: &Registry, ctx: &mut Ctx, require: &str) -> serde_json::Value {
    run(reg, "floorplan.pin_check", ctx, json!({"require": require})).unwrap()
}

#[test]
fn the_even_pins_of_init_pass_the_check() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    let g = record(&ctx).geometry.unwrap();
    assert_eq!(g.boundary, Some(PinBoundary::Die));
    assert_eq!(g.min_spacing_tracks, Some(2));
    assert_eq!(g.corner_keepout_um, None);
    let _ = diags(&mut ctx);
    let out = check(&reg, &mut ctx, "clean");
    assert_eq!(out, json!({"ports": 10, "pins": 10, "violations": []}));
    assert_eq!(codes(&mut ctx), [] as [String; 0]);
}

#[test]
fn init_without_pins_notes_the_even_spread() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    let notes: Vec<(String, String)> = diags(&mut ctx)
        .into_iter()
        .filter(|d| d.0 == "PIN0036")
        .collect();
    assert_eq!(
        notes,
        [(
            "PIN0036".to_owned(),
            "pins is not given: 10 I/O pins are spread evenly over the free slots in port order (pins = \"even\"); give pins = \"none\" to place them with the pin steps".to_owned()
        )]
    );
    // Stated, or `none`, it is not noted.
    for pins in ["even", "none"] {
        ctx.db.undo().unwrap();
        let _ = diags(&mut ctx);
        let mut a = args();
        a["pins"] = json!(pins);
        run(&reg, "floorplan.init", &mut ctx, a).unwrap();
        assert!(!codes(&mut ctx).contains(&"PIN0036".to_owned()), "{pins}");
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one flow through every pin step")]
fn rules_place_check_remove_and_a_checkpoint_round_trip() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let out = run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    assert_eq!(
        (out["io_pins"].as_u64(), out["fixed_pins"].as_u64()),
        (Some(0), Some(0))
    );
    let _ = diags(&mut ctx);

    // The rules of the help file.
    let out = run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": rules_file()}),
    )
    .unwrap();
    assert_eq!(
        out,
        json!({"groups": 1, "regions": 1, "mirrors": 0, "excluded": 1, "layer_rules": 1, "io_groups": 0, "io_pads": 0, "io_supplies": 0, "io": false, "geometry": false, "slots_checked": true})
    );
    let r = record(&ctx);
    assert_eq!(r.rules.groups[0].ports, ["d[0]", "d[1]", "d[2]", "d[3]"]);
    assert_eq!(
        (
            r.rules.regions[0].interval.from,
            r.rules.regions[0].interval.to
        ),
        (2000, 20000)
    );
    assert!(r.geometry.is_some(), "init's geometry stays");

    // No pin yet: every port is missing.
    let out = check(&reg, &mut ctx, "report");
    assert_eq!(out["violations"], json!([{"code": "PIN0022", "count": 10}]));
    let d = diags(&mut ctx);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].0, "PIN0034");

    // The clock on met2 on the bottom edge, on a track (230 + 22 * 460).
    let out = place(&reg, &mut ctx, "clk", "met2", [10.35, 0.0]);
    assert_eq!(
        out,
        json!({"port": "clk", "edge": "bottom", "x": 10350, "y": 0, "replaced": 0})
    );
    assert_eq!(
        diags(&mut ctx),
        [(
            "PIN0020".to_owned(),
            "size_um is not given: the pin of clk is 140 by 485 DBU on met2: the layer width along the edge and the depth that meets its area"
                .to_owned()
        )]
    );
    let snap = ctx.db.snapshot();
    let pins = snap.design.io_pins_of(craft_core::id::PortId::new(0));
    assert_eq!(pins.len(), 1);
    assert_eq!(
        *snap.design.io_pins.status.get(pins[0].raw()),
        PlaceStatus::Fixed
    );
    drop(snap);

    // d[0] and d[1] on met3 on the left edge (tracks 340 + 680k) in the interval, d[1] above
    // d[0]: against the list order, which runs down the left edge.
    place(&reg, &mut ctx, "d[0]", "met3", [0.0, 2.38]);
    place(&reg, &mut ctx, "d[1]", "met3", [0.0, 3.74]);
    let _ = diags(&mut ctx);
    let out = check(&reg, &mut ctx, "clean");
    assert_eq!(
        out["violations"],
        json!([{"code": "PIN0022", "count": 7}, {"code": "PIN0031", "count": 1}])
    );
    let d = diags(&mut ctx);
    assert_eq!(d.len(), 2);
    assert_eq!(d[1].0, "PIN0031");
    assert_eq!(
        d[1].1,
        "1 ordered groups are out of order: group data_in on the left edge: d[1] at 3740 comes before d[0] at 2380, against the list order"
    );

    // Swapped, the order holds; placing a port again replaces its pin.
    let out = place(&reg, &mut ctx, "d[1]", "met3", [0.0, 2.38 - 1.36]);
    assert_eq!(out["replaced"], 1);
    // 1020 is outside the interval from 2000.
    let out = check(&reg, &mut ctx, "report");
    assert_eq!(
        out["violations"],
        json!([{"code": "PIN0022", "count": 7}, {"code": "PIN0028", "count": 1}])
    );
    place(&reg, &mut ctx, "d[0]", "met3", [0.0, 3.74]);
    place(&reg, &mut ctx, "d[1]", "met3", [0.0, 2.38]);
    let out = check(&reg, &mut ctx, "report");
    assert_eq!(out["violations"], json!([{"code": "PIN0022", "count": 7}]));

    // The record survives a checkpoint.
    let cp = dir.path().join("pins.sccp");
    write(
        &ctx.db,
        CheckpointHash::root(b"t"),
        "test",
        FactSet::new(),
        &cp,
    )
    .unwrap();
    let (db, _) =
        craft_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry()).unwrap();
    let back = sc_pins::record_of(&db.snapshot().design).unwrap().clone();
    assert_eq!(back, record(&ctx));
    assert_eq!(back.rules.groups[0].name, "data_in");

    // Fixed pins stay with `placed`, go with `all`.
    let out = run(
        &reg,
        "floorplan.remove_pins",
        &mut ctx,
        json!({"status": "placed"}),
    )
    .unwrap();
    assert_eq!(out, json!({"removed": 0, "kept": 3}));
    let epoch = ctx.db.snapshot().epoch;
    let out = run(
        &reg,
        "floorplan.remove_pins",
        &mut ctx,
        json!({"status": "placed"}),
    )
    .unwrap();
    assert_eq!(out["removed"], 0);
    assert_eq!(
        ctx.db.snapshot().epoch,
        epoch,
        "nothing removed, nothing changed"
    );
    let out = run(
        &reg,
        "floorplan.remove_pins",
        &mut ctx,
        json!({"status": "all"}),
    )
    .unwrap();
    assert_eq!(out, json!({"removed": 3, "kept": 0}));
    // The rules stay.
    assert_eq!(record(&ctx).rules.groups.len(), 1);
}

#[test]
fn init_keeps_fixed_pins_and_removes_placed_ones_on_request() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    // Fix clk where init put it, then drop the others: they are placed, not fixed.
    let snap = ctx.db.snapshot();
    let pin = snap.design.io_pins_of(craft_core::id::PortId::new(0))[0];
    let at = *snap.design.io_pins.at.get(pin.raw());
    drop(snap);
    let um = |v: i32| f64::from(v) / 1000.0;
    place(&reg, &mut ctx, "clk", "met2", [um(at.x), um(at.y)]);
    let out = run(
        &reg,
        "floorplan.remove_pins",
        &mut ctx,
        json!({"status": "placed"}),
    )
    .unwrap();
    assert_eq!(out, json!({"removed": 9, "kept": 1}));
    let _ = diags(&mut ctx);
    let out = check(&reg, &mut ctx, "report");
    assert_eq!(out["violations"], json!([{"code": "PIN0022", "count": 9}]));
}

#[test]
fn init_with_port_rules_needs_pins_none() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    // Rules before the floorplan: no die, so the slots are not counted.
    let out = run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": rules_file()}),
    );
    let e = out.unwrap_err();
    // The layer rule needs the layer lists, which only init or a geometry table give.
    assert_eq!(e.code().as_str(), "PIN0015");
    let file = dir.path().join("g.toml");
    std::fs::write(
        &file,
        format!(
            "[geometry]\nio_layers_horizontal = [\"met3\"]\nio_layers_vertical = [\"met2\"]\n{}",
            std::fs::read_to_string(rules_file()).unwrap()
        ),
    )
    .unwrap();
    let out = run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": file})).unwrap();
    assert_eq!(
        (&out["geometry"], &out["slots_checked"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(codes(&mut ctx), ["PIN0001", "PIN0001"]);
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "floorplan.init", &mut ctx, args()).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0017");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let out = run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    assert_eq!(out["io_pins"], 0);
    // Init's geometry replaces the table's; the rules stay.
    let r = record(&ctx);
    assert_eq!(r.rules.groups.len(), 1);
    assert_eq!(r.geometry.unwrap().vertical, ["met2"]);
}

fn err(r: Result<serde_json::Value, Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn bad_input_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    // Without a die there is no pin boundary.
    let (c, _) = err(run(
        &reg,
        "floorplan.place_pin",
        &mut ctx,
        json!({"port": "clk", "layer": "met2", "at_um": [10.35, 0.0]}),
    ));
    assert_eq!(c, "PIN0021");
    let (c, _) = err(run(
        &reg,
        "floorplan.pin_check",
        &mut ctx,
        json!({"require": "clean"}),
    ));
    assert_eq!(c, "PIN0015");
    run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    let before = ctx.db.snapshot();
    let cases: Vec<(serde_json::Value, &str, &str)> = vec![
        (
            json!({"port": "nope", "layer": "met2", "at_um": [10.35, 0.0]}),
            "PIN0009",
            "floorplan.place_pin names port nope, which the top module does not have",
        ),
        (
            json!({"port": "clk", "layer": "mcon", "at_um": [10.35, 0.0]}),
            "PIN0019",
            "floorplan.place_pin names layer mcon, which is not a routing layer of the library set; routing layers: li1, met1, met2, met3, met4, met5",
        ),
        (
            json!({"port": "clk", "layer": "met2", "at_um": [10.35, 1.0]}),
            "PIN0018",
            "not on an edge of the die",
        ),
        (
            json!({"port": "clk", "layer": "met2", "at_um": [0.0, 0.0]}),
            "PIN0018",
            "or is on a corner",
        ),
        (
            json!({"port": "clk", "layer": "met2", "at_um": [10.3505, 0.0]}),
            "PIN0035",
            "at_um x is 10.3505 um; it must be a whole number of DBU (1000 per micron)",
        ),
        (
            json!({"port": "clk", "layer": "met2", "at_um": [10.35, 0.0], "size_um": [0.14, 0.48]}),
            "PIN0043",
            "size_um of clk is 140 by 480 DBU, 67200 DBU2, below the area of 67600 DBU2 of met2; at 140 DBU along the edge the pin needs a depth of 485 DBU",
        ),
        (
            json!({"port": "clk", "layer": "met2", "at_um": [10.35, 0.0], "size_um": [0.14, 0.0]}),
            "PIN0035",
            "size_um is [0.14, 0]; each size must be above 0",
        ),
    ];
    for (p, code, part) in cases {
        let (c, m) = err(run(&reg, "floorplan.place_pin", &mut ctx, p.clone()));
        assert_eq!(c, code, "{p}: {m}");
        assert!(m.contains(part), "{p}: {m}");
    }
    let missing = dir.path().join("missing.toml");
    let (c, _) = err(run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": missing}),
    ));
    assert_eq!(c, "IO0002");
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "[[pins]]\n").unwrap();
    let (c, m) = err(run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": bad}),
    ));
    assert_eq!(c, "PIN0008", "{m}");
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
}

#[test]
fn a_given_size_sets_the_shape() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    let _ = diags(&mut ctx);
    run(
        &reg,
        "floorplan.place_pin",
        &mut ctx,
        json!({"port": "y", "layer": "met2", "at_um": [10.35, 0.0], "size_um": [0.2, 0.5]}),
    )
    .unwrap();
    assert_eq!(codes(&mut ctx), [] as [String; 0]);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let port = (0..d.ports.len())
        .find(|&i| d.port_names(i).0 == "y")
        .unwrap();
    let pin = d.io_pins_of(craft_core::id::PortId::new(port))[0];
    let s = *d.io_pins.shape.get(pin.raw());
    assert_eq!((s.lo.x, s.lo.y, s.hi.x, s.hi.y), (-100, 0, 100, 500));
}

#[test]
fn the_pin_steps_contracts() {
    let reg = standard();
    let m = reg.command("floorplan.pin_rules").unwrap().meta();
    assert_eq!(m.inputs, ["file"]);
    assert!(m.undoable);
    let m = reg.command("floorplan.place_pin").unwrap().meta();
    assert_eq!(m.plain_strings, ["port", "layer"]);
    assert!(m.undoable);
    let m = reg.command("floorplan.pin_check").unwrap().meta();
    assert!(!m.undoable);
}

const IO_FILE: &str = r#"
[io]
offset_um = 2.0
slot_um = 1.0

[[io_group]]
name = "data"
guide = "left"
ports = ["d[*]"]
ordered = true
spacing = "pitch"
pitch_um = 5.0
from_um = 10.0

[[io_pad]]
port = "clk"
guide = "bottom"
at_um = 30.0
"#;

fn file_in(dir: &std::path::Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

#[test]
fn io_tables_are_stored_and_survive_a_checkpoint_and_a_later_init() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let file = file_in(dir.path(), "io.toml", IO_FILE);
    let out = run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": file})).unwrap();
    assert_eq!(
        (
            &out["io"],
            &out["io_groups"],
            &out["io_pads"],
            &out["io_supplies"]
        ),
        (&json!(true), &json!(1), &json!(1), &json!(0))
    );
    // Two guides with rules meet and the file names no corner: the note, the grid has no corner.
    assert_eq!(codes(&mut ctx), ["PIN0067"]);
    let r = record(&ctx);
    let io = r.io.as_ref().unwrap();
    assert_eq!((io.offset, io.slot), (2000, Some(1000)));
    // The pattern takes its ports in port order.
    assert_eq!(io.groups[0].ports, ["d[3]", "d[2]", "d[1]", "d[0]"]);
    assert_eq!(io.groups[0].guide, "left");
    assert_eq!(io.groups[0].spacing, sc_pins::io::Spacing::Pitch(5000));
    assert_eq!(io.pads[0].at, 30_000);

    // `floorplan.init` keeps the I/O rules.
    run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    assert_eq!(record(&ctx).io, r.io);

    // The record survives a checkpoint.
    let cp = dir.path().join("io.sccp");
    write(
        &ctx.db,
        CheckpointHash::root(b"t"),
        "test",
        FactSet::new(),
        &cp,
    )
    .unwrap();
    let (db, _) =
        craft_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry()).unwrap();
    assert_eq!(
        sc_pins::record_of(&db.snapshot().design).unwrap(),
        &record(&ctx)
    );

    // A file without I/O tables replaces them, as it replaces the other rules.
    let plain = file_in(
        dir.path(),
        "plain.toml",
        "[[group]]\nname = \"g\"\nports = [\"d[0]\"]\nordered = false\n",
    );
    run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": plain}),
    )
    .unwrap();
    assert_eq!(record(&ctx).io, None);
}

#[test]
fn each_io_error_of_the_command_leaves_the_design_alone() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    run(&reg, "floorplan.init", &mut ctx, none()).unwrap();
    let epoch = ctx.db.snapshot().epoch;
    let supply = |name: &str| {
        format!(
            "[io]\noffset_um = 0.0\nslot_um = 1.0\n[io_supply_nets]\ncore_power = \"VDD\"\n[[io_supply]]\nname = \"{name}\"\nrole = \"core_power\"\nguide = \"top\"\nat_um = 5.0\n"
        )
    };
    let cases = [
        // The library has no pad cell for the role.
        (
            supply("vdd0"),
            "PIN0054",
            "io_supply vdd0 has the role core_power",
        ),
        // The top module has an instance of that name.
        (supply("b0"), "PIN0050", "instance named b0"),
        // A pad port with a pin rule.
        (
            format!(
                "{IO_FILE}[[group]]\nname = \"g\"\nports = [\"d[0]\", \"d[1]\"]\nordered = false\n"
            ),
            "PIN0049",
            "pad port d[0] (io_group data) is also in group g",
        ),
        // A port the top module does not have.
        (
            IO_FILE.replace("\"clk\"", "\"clock\""),
            "PIN0009",
            "io_pad 1 names clock",
        ),
    ];
    for (i, (text, code, want)) in cases.into_iter().enumerate() {
        let file = file_in(dir.path(), &format!("e{i}.toml"), &text);
        let (c, msg) = err(run(
            &reg,
            "floorplan.pin_rules",
            &mut ctx,
            json!({"file": file}),
        ));
        assert_eq!(c, code, "{msg}");
        assert!(msg.contains(want), "{msg}");
        assert_eq!(ctx.db.snapshot().epoch, epoch, "{code}");
    }
}
