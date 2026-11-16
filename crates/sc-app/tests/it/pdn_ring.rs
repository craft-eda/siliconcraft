//! The core ring and the straps to the core supply pads (`floorplan.pdn` with the patterns `ring`
//! and `pad_straps`) on the pinned sky130 I/O cells (needs `SC_SKY130_IO` and `SC_SKY130_HD`).
//!
//! One small chip: four signal pads, two pairs of core supply pads (bottom and top), the I/O
//! supply pair, corners and fill, the grid of the sky130 plan and the ring on `met4` and `met5`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, standard};

const NETLIST: &str = "module top (clk, din, dout, rst);
  input clk;
  input din;
  output dout;
  input rst;
  wire w1;
  wire w2;
  sky130_ef_io__gpiov2_pad p_clk (.PAD(clk));
  sky130_ef_io__gpiov2_pad p_din (.PAD(din));
  sky130_ef_io__gpiov2_pad p_dout (.PAD(dout));
  sky130_ef_io__gpiov2_pad p_rst (.PAD(rst));
  sky130_fd_sc_hd__buf_1 g0 (.A(w1), .X(w2));
  sky130_fd_sc_hd__buf_1 g1 (.A(w2), .X(w1));
endmodule
";

const RULES: &str = r#"
[io]
offset_um = 0.0

[io_cells]
corner = "sky130_ef_io__corner_pad"
bond_side = "north"
fillers = ["sky130_ef_io__com_bus_slice_20um", "sky130_ef_io__com_bus_slice_10um",
           "sky130_ef_io__com_bus_slice_5um", "sky130_ef_io__com_bus_slice_1um"]
core_power = "sky130_ef_io__vccd_lvc_clamped_pad"
core_ground = "sky130_ef_io__vssd_lvc_clamped_pad"
io_power = "sky130_ef_io__vddio_hvc_clamped_pad"
io_ground = "sky130_ef_io__vssio_hvc_clamped_pad"

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"
io_power = "VDDIO"
io_ground = "VSSIO"

[io_ring_nets]
VCCD = "VDD"
VSSD = "VSS"
VDDIO = "VDDIO"
VSSIO = "VSSIO"

[[io_group]]
name = "bottom"
guide = "bottom"
ports = ["clk", "din"]
ordered = true
spacing = "packed"
from_um = 300.0

[[io_group]]
name = "right"
guide = "right"
ports = ["dout"]
ordered = true
spacing = "packed"
from_um = 300.0

[[io_pad]]
port = "rst"
guide = "top"
at_um = 300.0

[[io_supply]]
name = "vdd_b"
role = "core_power"
guide = "bottom"
after = "din"

[[io_supply]]
name = "vss_b"
role = "core_ground"
guide = "bottom"
after = "vdd_b"

[[io_supply]]
name = "vdd_t"
role = "core_power"
guide = "top"
at_um = 500.0

[[io_supply]]
name = "vss_t"
role = "core_ground"
guide = "top"
after = "vdd_t"

[[io_supply]]
name = "vddio_r"
role = "io_power"
guide = "right"
after = "dout"

[[io_supply]]
name = "vssio_r"
role = "io_ground"
guide = "right"
after = "vddio_r"
"#;

/// The files of a prefix and extension, sorted.
fn files(dir: &Path, prefix: &str, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with(prefix) && n.ends_with(ext)
        })
        .map(|p| p.display().to_string())
        .collect();
    v.sort();
    v
}

/// The library of sky130 hd and `sky130_ef_io`, the netlist and a die of 1000 um with a core of
/// 493 by 490 um (sites 0.46 by 2.72 um), `pins = "none"`.
fn world(rules: &str) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let hd = sc_io::testdata::sky130_hd();
    let io = sc_io::testdata::sky130_io();
    let mut lefs = files(&hd.join("cells"), "", ".lef");
    lefs.extend(files(&io, "sky130_ef_io__", ".lef"));
    let out = dir.path().join("all.sclib").display().to_string();
    run(
        &reg,
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "extra_liberty": files(&io, "sky130_ef_io__", ".lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": lefs,
            "out": out,
        }),
    )
    .unwrap();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [out]}),
    )
    .unwrap();
    let v = dir.path().join("top.v");
    std::fs::write(&v, NETLIST).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    run(
        &reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "die_um": [1000.0, 1000.0],
            "core_um": [253.0, 255.68, 746.12, 745.28],
            "site": "unithd",
            "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            "pins": "none",
        }),
    )
    .unwrap();
    let p = dir.path().join("rules.toml");
    std::fs::write(&p, rules).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    let _ = ctx.env.events.take_sorted();
    (ctx, reg, dir)
}

fn step(ctx: &mut Ctx, reg: &sc_app::Registry, id: &str, p: Value) -> Result<Value, Diagnostic> {
    run(reg, id, ctx, p)
}

/// The patterns of the sky130 grid and the ring: `met4` sides vertical, `met5` sides horizontal,
/// bands of 2 um with 1 um between nets, 3 um from the core, straps on `met3` of 2 um.
fn plan_params(ring_offset: f64, pad_layer: &str, pad_width: f64, order: &[&str]) -> Value {
    let patterns = json!([
        {"name": "rails", "kind": "rails", "layer": "met1"},
        {"name": "straps_v", "kind": "straps", "layer": "met4", "direction": "vertical",
         "width_um": 1.6, "spacing_um": 11.97, "pitch_um": 27.14, "offset_um": 13.57},
        {"name": "straps_h", "kind": "straps", "layer": "met5", "direction": "horizontal",
         "width_um": 1.6, "spacing_um": 12.0, "pitch_um": 27.2, "offset_um": 13.6},
        {"name": "ring_v", "kind": "ring", "layer": "met4", "direction": "vertical",
         "width_um": 2.0, "cross_width_um": 2.0, "spacing_um": 1.0, "offset_um": ring_offset},
        {"name": "ring_h", "kind": "ring", "layer": "met5", "direction": "horizontal",
         "width_um": 2.0, "cross_width_um": 2.0, "spacing_um": 1.0, "offset_um": ring_offset},
        {"name": "pad_straps", "kind": "pad_straps", "layer": pad_layer, "width_um": pad_width},
    ]);
    let strategies: Vec<Value> = order
        .iter()
        .map(|n| json!({"name": n, "pattern": n}))
        .collect();
    json!({"patterns": patterns, "strategies": strategies})
}

const ORDER: [&str; 6] = [
    "rails",
    "ring_v",
    "ring_h",
    "straps_v",
    "straps_h",
    "pad_straps",
];

/// Places the pads, finishes the ring, declares `VDD` and `VSS` with the pins of the hd cells and
/// stores the plan.
fn prepare(ctx: &mut Ctx, reg: &sc_app::Registry, plan: &Value) {
    prepare_with(ctx, reg, plan, &supplies("power", "ground", false));
}

/// The supply nets: `VDD` and `VSS` with the uses given, and a net `VX` that no pad feeds.
fn supplies(vdd: &str, vss: &str, extra: bool) -> Value {
    let pins = |u: &str| {
        if u == "power" {
            json!(["VPWR", "VPB"])
        } else {
            json!(["VGND", "VNB"])
        }
    };
    let mut v = vec![
        json!({"name": "VDD", "use": vdd, "pins": pins(vdd)}),
        json!({"name": "VSS", "use": vss, "pins": pins(vss)}),
    ];
    if extra {
        v.push(json!({"name": "VX", "use": "power", "pins": ["NOPIN"]}));
    }
    json!({ "nets": v })
}

fn prepare_with(ctx: &mut Ctx, reg: &sc_app::Registry, plan: &Value, nets: &Value) {
    step(
        ctx,
        reg,
        "floorplan.place_pads",
        json!({"require": "clean"}),
    )
    .unwrap();
    step(ctx, reg, "floorplan.finish_io", json!({})).unwrap();
    step(ctx, reg, "floorplan.supply_nets", nets.clone()).unwrap();
    step(ctx, reg, "floorplan.pdn_plan", plan.clone()).unwrap();
    let _ = ctx.env.events.take_sorted();
}

fn built(ctx: &mut Ctx, reg: &sc_app::Registry) -> Value {
    step(ctx, reg, "floorplan.pdn", json!({})).unwrap()
}

fn all() -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let (mut ctx, reg, dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &ORDER));
    (ctx, reg, dir)
}

fn codes(ctx: &mut Ctx) -> Vec<String> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

/// The error of a step that must fail, with the epoch unchanged.
fn fails(ctx: &mut Ctx, reg: &sc_app::Registry, id: &str, p: Value, code: &str, words: &[&str]) {
    let epoch = ctx.db.snapshot().epoch;
    let e = step(ctx, reg, id, p).unwrap_err();
    assert_eq!(e.code().as_str(), code, "{}", e.message);
    for w in words {
        assert!(e.message.contains(w), "{w} is not in: {}", e.message);
    }
    assert_eq!(ctx.db.snapshot().epoch, epoch, "{code} changed the design");
}

fn write_def(ctx: &mut Ctx, reg: &sc_app::Registry, dir: &Path, name: &str) -> String {
    let o = dir.join(name);
    step(
        ctx,
        reg,
        "io.write_def",
        json!({"out": o.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    std::fs::read_to_string(&o).unwrap()
}

fn check_clean_codes(ctx: &mut Ctx, reg: &sc_app::Registry) -> Vec<String> {
    let _ = codes(ctx);
    step(ctx, reg, "floorplan.pdn_check", json!({"require": "clean"})).unwrap();
    codes(ctx)
}

fn blockage(ctx: &mut Ctx, layer: &str, r: [i32; 4]) {
    let l = ctx
        .db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .layer(layer)
        .unwrap();
    let mut t = ctx.db.begin();
    t.add_blockage(
        sc_db::BlockageKind::Routing,
        sc_core::geom::Rect {
            lo: sc_core::geom::Point { x: r[0], y: r[1] },
            hi: sc_core::geom::Point { x: r[2], y: r[3] },
        },
        0.0,
        Some(l),
    )
    .unwrap();
    let _ = t.commit("blockage");
}

#[test]
fn every_core_supply_pad_reaches_the_core_grid_and_the_checks_are_clean() {
    let (mut ctx, reg, dir) = all();
    let out = built(&mut ctx, &reg);
    let names: Vec<&str> = out["built"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ORDER);
    let seg = |n: &str| {
        out["built"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == n)
            .map(|b| (b["segments"].as_u64().unwrap(), b["vias"].as_u64().unwrap()))
            .unwrap()
    };
    // Two nets, two sides each, on each of the two layers; the corners of the second pattern
    // are 4 corners of 2 nets, one stack of a via on each layer between met4 and met5.
    assert_eq!(seg("ring_v").0, 4);
    assert_eq!(seg("ring_h"), (4, 8));
    // Four core supply pads, two met3 shapes on the core side of each, one strap per shape, and
    // a stack of two vias (met3 to met4, met4 to met5) at the band of each.
    assert_eq!(seg("pad_straps"), (8, 16));
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(codes(&mut ctx), Vec::<String>::new());
    assert_eq!(
        (check["pads"].as_u64(), check["unreached_pads"].as_u64()),
        (Some(4), Some(0))
    );
    assert_eq!(
        (check["pad_straps"].as_u64(), check["open_straps"].as_u64()),
        (Some(8), Some(0))
    );
    assert_eq!(check["rings"], 2);
    assert_eq!(check["open_rings"], json!([]));
    assert_eq!(check["polarity"], json!([]));
    let pin = step(
        &mut ctx,
        &reg,
        "floorplan.pin_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(pin["violations"], json!([]));
    let text = write_def(&mut ctx, &reg, dir.path(), "chip.def");
    let special = &text[text.find("SPECIALNETS").unwrap()..text.find("END SPECIALNETS").unwrap()];
    // The ring, the pad straps and the grid are on the nets of the ring cells: one entry of VDD
    // with the pins of the pads (VCCD of the core power pad) and of the grid cells.
    assert_eq!(special.matches(" - VDD ").count(), 1, "VDD is written once");
    assert_eq!(special.matches(" - VSS ").count(), 1);
    let vdd = &special[special.find(" - VDD ").unwrap()..];
    let vdd = &vdd[..vdd.find(" - VSS ").unwrap_or(vdd.len())];
    for w in [
        "( vdd_b VCCD )",
        "( vdd_t VCCD )",
        "( * VPWR )",
        "SHAPE RING",
        "SHAPE IOWIRE",
        "SHAPE FOLLOWPIN",
        "SHAPE STRIPE",
    ] {
        assert!(vdd.contains(w), "{w} is not in the entry of VDD");
    }
    // The pins of a ring cell are on the net of their rail, not on the net of their pad: the
    // core ground pad `vss_b` has the `VCCD` rail too.
    assert!(vdd.contains("( vss_b VCCD )"));
    // 2 bands on met4 and 2 on met5 of VDD, 4 straps of VDD on met3.
    let wires = |shape: &str| {
        vdd.lines()
            .filter(|l| l.contains(shape) && !l.contains("VIA"))
            .count()
    };
    assert_eq!(wires("SHAPE RING"), 4);
    assert_eq!(wires("SHAPE IOWIRE"), 4);
}

#[test]
fn rerunning_replaces_the_ring_and_the_straps_in_one_undoable_step() {
    let (mut ctx, reg, dir) = all();
    let first = built(&mut ctx, &reg);
    let before = write_def(&mut ctx, &reg, dir.path(), "a.def");
    let epoch = ctx.db.snapshot().epoch;
    // Without `replace` a built strategy is refused.
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_v"]}),
        "FLP0025",
        &["built already"],
    );
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_v", "ring_h", "pad_straps"], "replace": true}),
    )
    .unwrap();
    assert_eq!(out["replaced"], json!(["ring_v", "ring_h", "pad_straps"]));
    assert_eq!(
        ctx.db.snapshot().epoch,
        sc_core::id::Epoch(epoch.0 + 1),
        "one transaction"
    );
    assert_eq!(codes(&mut ctx), Vec::<String>::new());
    // The shapes are the same; the vias of the straps of the grid on the ring bands are made by
    // the ring that came after them, so the text equals the one before except that order.
    let after = write_def(&mut ctx, &reg, dir.path(), "b.def");
    let special = |t: &str| {
        // A via takes the use of the strategy that made it, which is the one built last.
        let mut v: Vec<String> = t
            .lines()
            .map(|l| {
                l.trim()
                    .replace("SHAPE RING + VIA", "+ VIA")
                    .replace("SHAPE STRIPE + VIA", "+ VIA")
            })
            .collect();
        v.sort();
        v
    };
    let (a, b) = (special(&after), special(&before));
    let only_after: Vec<&String> = a.iter().filter(|l| !b.contains(l)).take(3).collect();
    let only_before: Vec<&String> = b.iter().filter(|l| !a.contains(l)).take(3).collect();
    assert_eq!(
        (a.len(), only_after, only_before),
        (b.len(), vec![], vec![])
    );
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(check["unreached_pads"], 0);
    assert_eq!(check["open_rings"], json!([]));
    // Replacing all of the plan gives the same count of shapes again.
    let all = step(&mut ctx, &reg, "floorplan.pdn", json!({"replace": true})).unwrap();
    assert_eq!(
        (&all["straps"], &all["vias"]),
        (&first["straps"], &first["vias"])
    );
    assert_eq!(all["replaced"].as_array().unwrap().len(), 6);
    let again = write_def(&mut ctx, &reg, dir.path(), "c.def");
    assert_eq!(special(&again), special(&before));
    // One undo takes the last replacement back, to the design after the first.
    ctx.db.undo().unwrap();
    assert_eq!(write_def(&mut ctx, &reg, dir.path(), "d.def"), after);
}

#[test]
fn a_failed_rerun_changes_nothing() {
    let (mut ctx, reg, dir) = all();
    built(&mut ctx, &reg);
    // A routing blockage on the bottom band of net 0 on met5.
    blockage(&mut ctx, "met5", [0, 245_000, 1_000_000, 253_000]);
    let before = write_def(&mut ctx, &reg, dir.path(), "a.def");
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_h"], "replace": true}),
        "FLP0134",
        &["ring band of net `VDD`", "met5", "blockage"],
    );
    assert_eq!(write_def(&mut ctx, &reg, dir.path(), "b.def"), before);
}

#[test]
fn a_ring_band_outside_the_die_is_flp0133_and_a_cut_band_flp0134() {
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_params(300.0, "met3", 2.0, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_v"]}),
        "FLP0133",
        &["ring_v", "VDD", "met4", "leaves the die"],
    );
    let (mut ctx, reg, _dir) = all();
    blockage(&mut ctx, "met4", [246_000, 0, 249_000, 1_000_000]);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_v"]}),
        "FLP0134",
        &["ring_v", "met4", "blockage"],
    );
}

#[test]
fn pad_straps_need_pads_a_shape_a_ring_and_a_free_path() {
    // FLP0135: a net that no core supply pad feeds.
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_params(3.0, "met3", 2.0, &ORDER);
    plan["strategies"][3] =
        json!({"name": "straps_v", "pattern": "straps_v", "nets": ["VDD", "VSS"]});
    plan["strategies"][4] =
        json!({"name": "straps_h", "pattern": "straps_h", "nets": ["VDD", "VSS"]});
    plan["strategies"][5] = json!({"name": "pad_straps", "pattern": "pad_straps", "nets": ["VX"]});
    prepare_with(&mut ctx, &reg, &plan, &supplies("power", "ground", true));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["pad_straps"]}),
        "FLP0135",
        &["pad_straps", "VX"],
    );
    // FLP0137: a layer the pins have no shape on, and a strap wider than the shapes.
    for (layer, width, why) in [
        ("met2", 2.0, "0 shapes on the layer"),
        ("met3", 40.0, "none is wide enough"),
    ] {
        let (mut ctx, reg, _dir) = world(RULES);
        prepare(&mut ctx, &reg, &plan_params(3.0, layer, width, &ORDER));
        fails(
            &mut ctx,
            &reg,
            "floorplan.pdn",
            json!({}),
            "FLP0137",
            &["vdd_b", "sky130_ef_io__vccd_lvc_clamped_pad", why],
        );
    }
    // FLP0138: the pad straps before the ring.
    let (mut ctx, reg, _dir) = world(RULES);
    let order = [
        "rails",
        "pad_straps",
        "ring_v",
        "ring_h",
        "straps_v",
        "straps_h",
    ];
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &order));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0138",
        &["vdd_b", "bottom", "VDD"],
    );
    // FLP0139: a blockage on the layer of the straps between the pad and the ring.
    let (mut ctx, reg, _dir) = all();
    blockage(&mut ctx, "met3", [0, 205_000, 1_000_000, 235_000]);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0139",
        &["vdd_b", "met3", "blockage"],
    );
}

#[test]
fn the_check_finds_a_pad_that_does_not_reach_the_grid() {
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn_remove",
        json!({"strategies": ["pad_straps"]}),
    )
    .unwrap();
    let c = check_clean_codes(&mut ctx, &reg);
    assert_eq!(c, ["FLP0140"]);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert_eq!(out["unreached_pads"], 4);
    let mut names: Vec<String> = out["unreached_pad_list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["vdd_b (VDD)", "vdd_t (VDD)", "vss_b (VSS)", "vss_t (VSS)"]
    );
}

#[test]
fn the_check_finds_an_open_ring_and_straps_that_touch_no_ring() {
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn_remove",
        json!({"strategies": ["ring_h"]}),
    )
    .unwrap();
    let c = check_clean_codes(&mut ctx, &reg);
    assert!(c.contains(&"FLP0142".to_owned()), "{c:?}");
    assert!(c.contains(&"FLP0141".to_owned()), "{c:?}");
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    let rings = out["open_rings"].as_array().unwrap();
    assert_eq!(rings.len(), 2);
    assert!(
        rings[0]
            .as_str()
            .unwrap()
            .contains("VDD: the bottom side, the top side is missing or cut"),
        "{rings:?}"
    );
    assert_eq!(out["open_straps"], 8);
    // Removing the ring with `use = ring` removes the other pattern too.
    let r = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_remove",
        json!({"use": "ring"}),
    )
    .unwrap();
    assert_eq!(r["removed"], json!(["ring_v"]));
}

#[test]
fn a_corner_without_a_via_is_a_ring_in_pieces() {
    // The plan connects met3 to met5 and the rails to the straps, not met4 to met5, so the
    // corners of the ring have no via.
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_params(3.0, "met3", 2.0, &ORDER);
    plan["connects"] = json!([
        {"bottom": "met3", "top": "met5"},
        {"bottom": "met1", "top": "met4"},
    ]);
    prepare(&mut ctx, &reg, &plan);
    built(&mut ctx, &reg);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    let rings = out["open_rings"].as_array().unwrap();
    assert_eq!(rings.len(), 2, "{out}");
    assert!(
        rings[0]
            .as_str()
            .unwrap()
            .contains("VDD: the ring is 4 pieces, a corner has no via"),
        "{rings:?}"
    );
}

#[test]
fn a_net_of_the_wrong_polarity_for_its_role_is_flp0143() {
    let (mut ctx, reg, _dir) = world(RULES);
    prepare_with(
        &mut ctx,
        &reg,
        &plan_params(3.0, "met3", 2.0, &ORDER),
        &supplies("ground", "power", false),
    );
    let c = check_clean_codes(&mut ctx, &reg);
    // Nothing is built, so the pads do not reach the grid either.
    assert_eq!(c, ["FLP0143", "FLP0140"]);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    let p = out["polarity"].as_array().unwrap();
    assert_eq!(p.len(), 2, "{out}");
    assert!(
        p[0].as_str()
            .unwrap()
            .contains("core_power role gives `VDD`, which is a ground net, and the role is power"),
        "{p:?}"
    );
}

#[test]
#[allow(clippy::many_single_char_names, reason = "table row, coordinates")]
fn a_pad_that_moved_leaves_its_straps_touching_no_pin() {
    use sc_core::names::NameLookup as _;
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == "vdd_b")
        .unwrap();
    let (x, y, o, st) = (
        *d.insts.x.get(i),
        *d.insts.y.get(i),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    );
    let mut t = ctx.db.begin();
    t.place(
        sc_core::id::InstId::new(i),
        sc_core::geom::Point { x: x + 100_000, y },
        o,
        st,
    )
    .unwrap();
    let _ = t.commit("move");
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    // The two straps of the pad touch no pin of a pad of their net now (the other pad of the net
    // is far away), and the moved pad touches no shape of the grid.
    assert_eq!(out["open_straps"], 2, "{out}");
    assert_eq!(out["unreached_pads"], 1);
    assert_eq!(out["unreached_pad_list"], json!(["vdd_b (VDD)"]));
}
