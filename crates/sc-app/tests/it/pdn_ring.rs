//! The core ring and the straps to the core supply pads (`floorplan.pdn` with the patterns `ring`
//! and `pad_straps`) on the pinned sky130 I/O cells (needs `SC_SKY130_IO` and `SC_SKY130_HD`).
//!
//! One small chip: four signal pads, two pairs of core supply pads (bottom and top), the I/O
//! supply pair, corners and fill, the grid of the sky130 plan and the ring on `met4` and `met5`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use proptest::prelude::*;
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

/// The library of sky130 hd and `sky130_ef_io`, built once for all tests of the file.
fn sclib(reg: &sc_app::Registry) -> String {
    static LIB: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let hd = sc_io::testdata::sky130_hd();
        let io = sc_io::testdata::sky130_io();
        let mut lefs = files(&hd.join("cells"), "", ".lef");
        lefs.extend(files(&io, "sky130_ef_io__", ".lef"));
        let out = dir.path().join("all.sclib").display().to_string();
        run(
            reg,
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
        // The file stays for the whole run.
        std::mem::forget(dir);
        out
    })
    .clone()
}

/// The library with the two `met3` shapes of the pin `VCCD` of `sky130_ef_io__vccd_lvc_clamped_pad`
/// each drawn twice: with a rectangle inside it, as one pin drawn in pieces.
fn sclib_split(reg: &sc_app::Registry) -> String {
    static LIB: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let hd = sc_io::testdata::sky130_hd();
        let io = sc_io::testdata::sky130_io();
        let mut lefs = files(&hd.join("cells"), "", ".lef");
        for f in files(&io, "sky130_ef_io__", ".lef") {
            if f.ends_with("sky130_ef_io__vccd_lvc_clamped_pad.lef") {
                let text = std::fs::read_to_string(&f).unwrap();
                let split = text
                    .replace(
                        "RECT 50.755 -0.035 74.700 6.865 ;",
                        "RECT 50.755 -0.035 74.700 6.865 ;\n        RECT 55.000 -0.035 70.000 6.865 ;",
                    )
                    .replace(
                        "RECT 0.500 -0.035 24.500 6.865 ;",
                        "RECT 0.500 -0.035 24.500 6.865 ;\n        RECT 5.000 -0.035 20.000 6.865 ;",
                    );
                assert_ne!(split, text);
                let out = dir.path().join("split_vccd.lef");
                std::fs::write(&out, split).unwrap();
                lefs.push(out.display().to_string());
            } else {
                lefs.push(f);
            }
        }
        let out = dir.path().join("split.sclib").display().to_string();
        run(
            reg,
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
        std::mem::forget(dir);
        out
    })
    .clone()
}

/// The library, the netlist and a die of 1000 um with a core of 493 by 490 um (sites 0.46 by
/// 2.72 um), `pins = "none"`, and the I/O rules.
fn world(rules: &str) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    world_with(Some(rules))
}

/// [`world`] with the rules given, or none.
fn world_with(rules: Option<&str>) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    world_lib(rules, false)
}

/// [`world_with`] on the library in which the pin `VCCD` of the core power pad has its `met3`
/// shapes drawn in two pieces each (`split`), or on the library of the pinned cells.
fn world_lib(rules: Option<&str>, split: bool) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = if split {
        sclib_split(&reg)
    } else {
        sclib(&reg)
    };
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
    if let Some(rules) = rules {
        let p = dir.path().join("rules.toml");
        std::fs::write(&p, rules).unwrap();
        run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    }
    let _ = ctx.env.events.take_sorted();
    (ctx, reg, dir)
}

fn step(ctx: &mut Ctx, reg: &sc_app::Registry, id: &str, p: Value) -> Result<Value, Diagnostic> {
    run(reg, id, ctx, p)
}

/// The numbers of the plan: the layers of the ring sides and of the straps, the widths in um.
#[derive(Clone, Debug)]
struct Opts {
    ring_v: &'static str,
    ring_h: &'static str,
    straps_v: &'static str,
    straps_h: &'static str,
    pad_layer: &'static str,
    pad_width: f64,
    ring_w: [f64; 2],
    spacing: f64,
    offset: f64,
    pitch: [f64; 2],
    strap_offset: [f64; 2],
    /// The gap between the straps of a group; `None` is half the pitch less the width.
    strap_spacing: [Option<f64>; 2],
}

impl Opts {
    /// `met4` sides vertical, `met5` horizontal, bands of 2 um with 1 um between nets, 3 um from
    /// the core, straps on `met3` of 2 um, the grid of the sky130 plan.
    fn base() -> Opts {
        Opts {
            ring_v: "met4",
            ring_h: "met5",
            straps_v: "met4",
            straps_h: "met5",
            pad_layer: "met3",
            pad_width: 2.0,
            ring_w: [2.0, 2.0],
            spacing: 1.0,
            offset: 3.0,
            pitch: [27.14, 27.2],
            strap_offset: [13.57, 13.6],
            strap_spacing: [None, None],
        }
    }
}

fn plan_json(o: &Opts, order: &[&str]) -> Value {
    let patterns = json!([
        {"name": "rails", "kind": "rails", "layer": "met1"},
        {"name": "straps_v", "kind": "straps", "layer": o.straps_v, "direction": "vertical",
         "width_um": 1.6, "spacing_um": o.strap_spacing[0].unwrap_or(o.pitch[0] / 2.0 - 1.6), "pitch_um": o.pitch[0],
         "offset_um": o.strap_offset[0]},
        {"name": "straps_h", "kind": "straps", "layer": o.straps_h, "direction": "horizontal",
         "width_um": 1.6, "spacing_um": o.strap_spacing[1].unwrap_or(o.pitch[1] / 2.0 - 1.6), "pitch_um": o.pitch[1],
         "offset_um": o.strap_offset[1]},
        {"name": "ring_v", "kind": "ring", "layer": o.ring_v, "direction": "vertical",
         "width_um": o.ring_w[0], "cross_width_um": o.ring_w[1], "spacing_um": o.spacing,
         "offset_um": o.offset},
        {"name": "ring_h", "kind": "ring", "layer": o.ring_h, "direction": "horizontal",
         "width_um": o.ring_w[1], "cross_width_um": o.ring_w[0], "spacing_um": o.spacing,
         "offset_um": o.offset},
        {"name": "pad_straps", "kind": "pad_straps", "layer": o.pad_layer,
         "width_um": o.pad_width},
    ]);
    let strategies: Vec<Value> = order
        .iter()
        .map(|n| json!({"name": n, "pattern": n}))
        .collect();
    json!({"patterns": patterns, "strategies": strategies})
}

/// [`plan_json`] for a ring offset, a layer and a width of the pad straps.
fn plan_params(ring_offset: f64, pad_layer: &'static str, pad_width: f64, order: &[&str]) -> Value {
    let o = Opts {
        offset: ring_offset,
        pad_layer,
        pad_width,
        ..Opts::base()
    };
    plan_json(&o, order)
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
    // The pad ring is checked by `pin_check`: its pins are no PG pins of the grid.
    assert_eq!(check["pins"], 0);
    assert_eq!(check["shorts"], 0);
    assert_eq!(check["rings"], 2);
    assert_eq!(check["open_rings"], json!([]));
    assert_eq!(check["ring_pieces"], json!([]));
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
fn the_check_finds_an_open_ring_and_straps_that_are_off_the_ring() {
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
    // A side is missing (FLP0142), and the straps have no band to be one piece with (FLP0149),
    // while each still touches its pad pin, so FLP0141 is not raised.
    assert!(c.contains(&"FLP0142".to_owned()), "{c:?}");
    assert!(c.contains(&"FLP0148".to_owned()), "{c:?}");
    assert!(!c.contains(&"FLP0141".to_owned()), "{c:?}");
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    let rings: Vec<&str> = out["open_rings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        rings,
        [
            "VDD round the core: the bottom side, the top side is missing or cut",
            "VSS round the core: the bottom side, the top side is missing or cut"
        ]
    );
    assert_eq!(out["open_straps"], 0);
    assert_eq!(out["loose_straps"], 8);
    let list = out["loose_strap_list"].as_array().unwrap();
    assert_eq!(list.len(), 8);
    assert!(
        list[0].as_str().unwrap().starts_with("VDD met3 ("),
        "{list:?}"
    );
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

/// Deletes the vias of the net at the points given, in um times 1000.
fn delete_vias_at(ctx: &mut Ctx, at: &[(i32, i32)]) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let hit: Vec<u32> = (0..d.vias.len())
        .filter(|&i| {
            *d.vias.alive.get(i) && {
                let p = *d.vias.at.get(i);
                at.contains(&(p.x, p.y))
            }
        })
        .collect();
    let mut t = ctx.db.begin();
    for &i in &hit {
        t.delete_via(sc_core::id::ViaId::new(i)).unwrap();
    }
    let _ = t.commit("delete vias");
    hit.len()
}

#[test]
fn a_missing_corner_via_is_reported_although_the_grid_joins_the_bands() {
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    // The corners of the bottom left and the top right of the ring of VDD (the first net): the
    // ring is two pieces then. The straps of the grid still join the bands, so the whole net is
    // one piece and a check over the roots of the net sees nothing.
    let n = delete_vias_at(&mut ctx, &[(249_000, 251_680), (750_120, 749_280)]);
    assert_eq!(n, 2);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert_eq!(out["floating_shapes"], 0, "the grid joins the bands: {out}");
    assert_eq!(out["open_rings"], json!([]));
    let p = out["ring_pieces"].as_array().unwrap();
    assert_eq!(p.len(), 1, "{out}");
    assert!(
        p[0].as_str()
            .unwrap()
            .starts_with("VDD round the core: the ring is 2 pieces; no via joins the bands at ("),
        "{p:?}"
    );
    // The two crossings without a via (FLP0029) and the ring in pieces (FLP0149).
    let c = check_clean_codes(&mut ctx, &reg);
    assert_eq!(c, ["FLP0029", "FLP0149"]);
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
    let rings = out["ring_pieces"].as_array().unwrap();
    assert_eq!(rings.len(), 2, "{out}");
    assert!(
        rings[0]
            .as_str()
            .unwrap()
            .starts_with("VDD round the core: the ring is 4 pieces; no via joins the bands at ("),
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
    assert_eq!(out["loose_straps"], 0);
    let list = out["open_strap_list"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert!(
        list[0].as_str().unwrap().starts_with("VDD met3 ("),
        "{list:?}"
    );
    assert_eq!(out["unreached_pads"], 1);
    assert_eq!(out["unreached_pad_list"], json!(["vdd_b (VDD)"]));
    let _ = codes(&mut ctx);
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    let (d, _) = ctx.env.events.take_sorted();
    let got: Vec<(String, String)> = d
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].0, "FLP0141");
    assert!(
        got[0]
            .1
            .starts_with("2 of 8 pad straps touch no pin of a core supply pad of their net, for example VDD met3 ("),
        "{got:?}"
    );
    assert_eq!(got[1].0, "FLP0140");
    assert!(
        got[1].1.starts_with(
            "1 of 4 core supply pads do not reach the core grid, for example vdd_b (VDD)"
        ),
        "{got:?}"
    );
}

/// Places the instance `name` at `(x, y)`, orientation `N`.
#[allow(clippy::many_single_char_names, reason = "table row, coordinates")]
fn place_inst(ctx: &mut Ctx, name: &str, x: i32, y: i32) {
    use sc_core::names::NameLookup as _;
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == name)
        .unwrap();
    let mut t = ctx.db.begin();
    t.place(
        sc_core::id::InstId::new(i),
        sc_core::geom::Point { x, y },
        sc_core::geom::Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("place");
}

/// The rules with core supply pads on the left and the right guide too.
fn mirrored_rules() -> String {
    format!(
        "{RULES}
[[io_supply]]
name = \"vdd_l\"
role = \"core_power\"
guide = \"left\"
at_um = 300.0

[[io_supply]]
name = \"vss_l\"
role = \"core_ground\"
guide = \"left\"
after = \"vdd_l\"

[[io_supply]]
name = \"vdd_r2\"
role = \"core_power\"
guide = \"right\"
at_um = 600.0

[[io_supply]]
name = \"vss_r2\"
role = \"core_ground\"
guide = \"right\"
after = \"vdd_r2\"
"
    )
}

#[test]
fn pads_on_the_left_and_right_guides_are_strapped_and_reached_too() {
    let (mut ctx, reg, _dir) = world(&mirrored_rules());
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &ORDER));
    let out = built(&mut ctx, &reg);
    let pad = out["built"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "pad_straps")
        .unwrap();
    // Eight core supply pads, two met3 shapes on the core side of each.
    assert_eq!(pad["segments"], 16);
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
        (Some(8), Some(0))
    );
    assert_eq!(
        (
            check["pad_straps"].as_u64(),
            check["open_straps"].as_u64(),
            check["loose_straps"].as_u64()
        ),
        (Some(16), Some(0), Some(0))
    );
    assert_eq!(check["shorts"], 0);
    let pin = step(
        &mut ctx,
        &reg,
        "floorplan.pin_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(pin["violations"], json!([]));
    // The straps of the left and right pads run along x, the others along y.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let (mut along_x, mut along_y) = (0, 0);
    for i in 0..d.segs.len() {
        if *d.segs.alive.get(i) && *d.segs.shape.get(i) == sc_db::RouteShape::IoWire {
            let (a, b) = (*d.segs.a.get(i), *d.segs.b.get(i));
            if a.y == b.y {
                along_x += 1;
            } else {
                along_y += 1;
            }
        }
    }
    assert_eq!((along_x, along_y), (8, 8));
}

/// The x of the first pad strap of the net `net`, in DBU.
fn pad_strap_x(ctx: &Ctx, net: &str) -> i32 {
    use sc_core::names::NameLookup as _;
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.segs.len())
        .find(|&i| {
            *d.segs.alive.get(i)
                && *d.segs.shape.get(i) == sc_db::RouteShape::IoWire
                && d.name(*d.nets.name.get(d.segs.net.get(i).raw())) == net
        })
        .map(|i| d.segs.a.get(i).x)
        .unwrap()
}

#[test]
fn a_pad_pin_under_a_strap_of_the_other_net_is_a_stack_on_that_net_flp0145() {
    // The first run gives the place of a pad strap of VDD, the inner net.
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let x = f64::from(pad_strap_x(&ctx, "VDD")) / 1000.0;
    // Vertical straps in groups of 100 um, VSS 11.6 um after VDD, with the strap of VSS centred
    // on that place: the stack of the pad strap, met3 to met5 at the band of VDD, passes met4
    // where that strap runs (it runs on to the band of VSS, the outer net).
    let o = Opts {
        pitch: [100.0, 27.2],
        strap_spacing: [Some(10.0), None],
        strap_offset: [x - 253.0 - 11.6, 13.6],
        ..Opts::base()
    };
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_json(&o, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0145",
        &[
            "pad_straps",
            "via stack of net `VDD`",
            "passes `met4`",
            "net `VSS` has a shape",
        ],
    );
}

#[test]
fn straps_that_run_to_a_ring_band_of_another_net_on_their_layer_are_flp0144() {
    // The sides along x of the ring on met4 and the vertical straps on met4: the strap of VSS
    // runs to the band of VSS and crosses the band of VDD on its own layer.
    let o = Opts {
        ring_v: "met5",
        ring_h: "met4",
        ..Opts::base()
    };
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_json(&o, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "straps_v",
            "a shape of net `VSS` on `met4` overlaps a shape of net `VDD`",
        ],
    );
}

#[test]
fn a_pad_strap_that_crosses_a_band_of_another_net_on_its_layer_is_flp0144() {
    // The sides along x on met3, the layer of the straps: the strap of VDD, the inner net,
    // crosses the band of VSS.
    let o = Opts {
        ring_h: "met3",
        straps_h: "met5",
        ..Opts::base()
    };
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_json(&o, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "pad_straps",
            "net `VDD` on `met3` overlaps a shape of net `VSS`",
        ],
    );
}

#[test]
fn a_ring_band_on_a_shape_of_an_io_cell_is_flp0147() {
    // 54 um from the core puts the band into the pad cells (197.965 um deep).
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_params(54.0, "met3", 2.0, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["ring_v"]}),
        "FLP0147",
        &[
            "ring_v",
            "net `VDD`",
            "met4",
            "overlaps a shape of the I/O cell",
        ],
    );
}

#[test]
fn a_ring_round_a_region_is_a_ring_of_its_own_and_standard_cells_are_no_obstacle() {
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_params(3.0, "met3", 2.0, &["rails", "ring_v", "ring_h"]);
    for (name, axis, layer) in [
        ("ring2_v", "vertical", "met4"),
        ("ring2_h", "horizontal", "met5"),
    ] {
        plan["patterns"].as_array_mut().unwrap().push(json!({
            "name": name, "kind": "ring", "layer": layer, "direction": axis,
            "width_um": 2.0, "cross_width_um": 2.0, "spacing_um": 1.0, "offset_um": 0.4,
        }));
        plan["strategies"].as_array_mut().unwrap().push(json!({
            "name": name, "pattern": name, "nets": ["VDD"], "region_um": [300.0, 300.0, 320.0, 310.0],
        }));
    }
    // A cell under the left band of the second ring: it draws no wire on met4.
    place_inst(&mut ctx, "g0", 298_800, 303_000);
    prepare(&mut ctx, &reg, &plan);
    built(&mut ctx, &reg);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    // The core ring of VDD and of VSS, and the ring of VDD round the region: three rings, each
    // closed; one envelope per net would have made the first two one and found a side missing.
    assert_eq!(out["rings"], 3, "{out}");
    assert_eq!(out["open_rings"], json!([]), "{out}");
    assert_eq!(out["ring_pieces"], json!([]), "{out}");
    assert_eq!(out["shorts"], 0);
}

#[test]
fn the_pins_of_pad_cells_are_pg_pins_of_the_grid_without_io_rules() {
    let (mut ctx, reg, _dir) = world_with(None);
    place_inst(&mut ctx, "p_clk", 300_000, 0);
    step(
        &mut ctx,
        &reg,
        "floorplan.supply_nets",
        supplies("power", "ground", false),
    )
    .unwrap();
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn_plan",
        json!({
            "patterns": [{"name": "rails", "kind": "rails", "layer": "met1"}],
            "strategies": [{"name": "rails", "pattern": "rails"}],
        }),
    )
    .unwrap();
    built(&mut ctx, &reg);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    // The rules of the I/O ring are not there to cover the pad, so its PG pins (which match no
    // supply net) are pins of the grid: counted and unreached.
    let pins = out["pins"].as_u64().unwrap();
    assert!(pins > 0, "{out}");
    assert_eq!(out["unreached_pins"].as_u64().unwrap(), pins);
}

fn plan_error(ctx: &mut Ctx, reg: &sc_app::Registry, plan: Value, words: &[&str]) {
    fails(ctx, reg, "floorplan.pdn_plan", plan, "FLP0150", words);
}

#[test]
fn the_two_patterns_of_a_ring_must_agree_flp0150() {
    let (mut ctx, reg, _dir) = world(RULES);
    step(
        &mut ctx,
        &reg,
        "floorplan.supply_nets",
        supplies("power", "ground", false),
    )
    .unwrap();
    let base = plan_params(3.0, "met3", 2.0, &["rails", "ring_v", "ring_h"]);
    // Other nets in the other order.
    let mut p = base.clone();
    p["strategies"][2]["nets"] = json!(["VSS", "VDD"]);
    plan_error(
        &mut ctx,
        &reg,
        p,
        &[
            "`ring_v` and `ring_h`",
            "different nets: VDD, VSS and VSS, VDD",
        ],
    );
    // Another offset, another spacing.
    let mut p = base.clone();
    p["patterns"][4]["offset_um"] = json!(4.0);
    plan_error(
        &mut ctx,
        &reg,
        p,
        &["different offset: 3000 DBU and 4000 DBU"],
    );
    let mut p = base.clone();
    p["patterns"][4]["spacing_um"] = json!(1.2);
    plan_error(
        &mut ctx,
        &reg,
        p,
        &["different spacing: 1000 DBU and 1200 DBU"],
    );
    // A cross width that is not the width of the partner.
    let mut p = base.clone();
    p["patterns"][3]["cross_width_um"] = json!(2.4);
    plan_error(
        &mut ctx,
        &reg,
        p,
        &[
            "cross width of ring strategy `ring_v` is 2400 DBU",
            "width of its partner `ring_h` is 2000 DBU",
        ],
    );
    // No partner, a partner on another region, two on one axis.
    let p = plan_params(3.0, "met3", 2.0, &["rails", "ring_v"]);
    plan_error(&mut ctx, &reg, p, &["`ring_v` has 0 partners"]);
    let mut p = base.clone();
    p["strategies"][2]["region_um"] = json!([260.0, 260.0, 740.0, 740.0]);
    plan_error(&mut ctx, &reg, p, &["`ring_v` has 0 partners"]);
    let mut p = base.clone();
    p["strategies"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "ring_v2", "pattern": "ring_v"}));
    plan_error(
        &mut ctx,
        &reg,
        p,
        &["`ring_v` and `ring_v2` are on the same axis and the same region"],
    );
    // The pair itself is accepted.
    step(&mut ctx, &reg, "floorplan.pdn_plan", base).unwrap();
}

// ------------------------------------------------------------------------------------------
// The property test: random chips.

/// One random chip: where the core supply pads are, the grid, the ring and their layers.
#[derive(Clone, Debug)]
struct Chip {
    /// Per guide (bottom, right, top, left) the bits of the two pad pair slots.
    pairs: [u8; 4],
    ring_layers: usize,
    /// 0 and 1: the straps on the layers of the sides they run to, 2: on the layers of the
    /// other sides, 3: both on `met4`.
    straps_mode: usize,
    ring_w: usize,
    spacing: usize,
    offset: usize,
    pitch_v: usize,
    pitch_h: usize,
    off_v: usize,
    off_h: usize,
    pad_width: usize,
}

fn chips() -> impl Strategy<Value = Chip> {
    (
        proptest::array::uniform4(0u8..4),
        (0usize..4, 0usize..4, 0usize..4),
        (
            0usize..3,
            0usize..3,
            0usize..3,
            0usize..3,
            0usize..3,
            0usize..3,
            0usize..2,
        ),
    )
        .prop_map(
            |(
                mut pairs,
                (ring_layers, straps_mode, ring_w),
                (spacing, offset, pitch_v, pitch_h, off_v, off_h, pad_width),
            )| {
                // At least one pair, on the bottom guide.
                pairs[0] |= 1;
                Chip {
                    pairs,
                    ring_layers,
                    straps_mode,
                    ring_w,
                    spacing,
                    offset,
                    pitch_v,
                    pitch_h,
                    off_v,
                    off_h,
                    pad_width,
                }
            },
        )
}

/// The I/O rules of a chip: the signal and I/O supply pads from 210 um, the pairs of core
/// supply pads at 450 and 600 um (under the core) on the guides that the chip names.
fn chip_rules(c: &Chip) -> String {
    let mut r = RULES.split("[[io_group]]").next().unwrap().to_owned();
    r.push_str(
        r#"[[io_group]]
name = "bottom"
guide = "bottom"
ports = ["clk", "din"]
ordered = true
spacing = "packed"
from_um = 210.0

[[io_group]]
name = "right"
guide = "right"
ports = ["dout"]
ordered = true
spacing = "packed"
from_um = 210.0

[[io_pad]]
port = "rst"
guide = "top"
at_um = 210.0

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
"#,
    );
    for (g, guide) in ["bottom", "right", "top", "left"].into_iter().enumerate() {
        for (k, at) in [450.0, 600.0].into_iter().enumerate() {
            if c.pairs[g] >> k & 1 == 1 {
                let _ = std::fmt::Write::write_fmt(
                    &mut r,
                    format_args!(
                        "\n[[io_supply]]\nname = \"vdd_{guide}{k}\"\nrole = \"core_power\"\nguide = \"{guide}\"\nat_um = {at:.1}\n\n[[io_supply]]\nname = \"vss_{guide}{k}\"\nrole = \"core_ground\"\nguide = \"{guide}\"\nafter = \"vdd_{guide}{k}\"\n"
                    ),
                );
            }
        }
    }
    r
}

fn chip_opts(c: &Chip) -> Opts {
    let layers = [
        ("met4", "met5"),
        ("met5", "met4"),
        ("met4", "met4"),
        ("met5", "met5"),
    ];
    let widths = [[1.6, 1.6], [2.0, 3.2], [3.2, 2.0], [4.0, 4.0]];
    let (rv, rh) = layers[c.ring_layers];
    let (straps_v, straps_h) = match c.straps_mode {
        0 | 1 => (rv, rh),
        2 => (rh, rv),
        _ => ("met4", "met4"),
    };
    Opts {
        ring_v: rv,
        ring_h: rh,
        straps_v,
        straps_h,
        pad_layer: "met3",
        pad_width: [2.0, 4.0][c.pad_width],
        ring_w: widths[c.ring_w],
        spacing: [0.5, 1.0, 2.0][c.spacing],
        offset: [2.0, 3.0, 6.0][c.offset],
        pitch: [
            [20.0, 27.14, 40.0][c.pitch_v],
            [20.2, 27.2, 40.4][c.pitch_h],
        ],
        strap_offset: [[5.0, 13.57, 20.0][c.off_v], [5.0, 13.6, 20.0][c.off_h]],
        strap_spacing: [None, None],
    }
}

/// The codes with which a build may refuse a chip.
const REFUSALS: [&str; 9] = [
    "FLP0133", "FLP0134", "FLP0135", "FLP0137", "FLP0138", "FLP0139", "FLP0144", "FLP0145",
    "FLP0147",
];

#[test]
#[allow(clippy::single_match_else, reason = "two outcomes of one build")]
fn random_chips_build_without_a_short_and_every_core_supply_pad_is_reached() {
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
    let config = Config {
        cases: 150,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let (built_n, refused_n) = (std::cell::Cell::new(0u32), std::cell::Cell::new(0u32));
    let refusals = std::cell::RefCell::new(std::collections::BTreeMap::<String, u32>::new());
    runner
        .run(&chips(), |c| {
            let fail = |m: String| TestCaseError::fail(format!("{c:?}: {m}"));
            let (mut ctx, reg, _dir) = world(&chip_rules(&c));
            let plan = plan_json(&chip_opts(&c), &ORDER);
            step(
                &mut ctx,
                &reg,
                "floorplan.place_pads",
                json!({"require": "clean"}),
            )
            .map_err(|e| fail(format!("place_pads: {}", e.message)))?;
            step(&mut ctx, &reg, "floorplan.finish_io", json!({}))
                .map_err(|e| fail(format!("finish_io: {}", e.message)))?;
            step(
                &mut ctx,
                &reg,
                "floorplan.supply_nets",
                supplies("power", "ground", false),
            )
            .map_err(|e| fail(format!("supply_nets: {}", e.message)))?;
            step(&mut ctx, &reg, "floorplan.pdn_plan", plan)
                .map_err(|e| fail(format!("pdn_plan: {}", e.message)))?;
            match step(&mut ctx, &reg, "floorplan.pdn", json!({})) {
                Err(e) => {
                    let code = e.code().as_str().to_owned();
                    if !REFUSALS.contains(&code.as_str()) {
                        return Err(fail(format!("refused with {code}: {}", e.message)));
                    }
                    *refusals.borrow_mut().entry(code).or_default() += 1;
                    refused_n.set(refused_n.get() + 1);
                }
                Ok(_) => {
                    built_n.set(built_n.get() + 1);
                    let out = step(
                        &mut ctx,
                        &reg,
                        "floorplan.pdn_check",
                        json!({"require": "report"}),
                    )
                    .map_err(|e| fail(format!("pdn_check: {}", e.message)))?;
                    if out["shorts"] != 0 {
                        return Err(fail(format!("shorts: {}", out["short_list"])));
                    }
                    if out["unreached_pads"] != 0 {
                        return Err(fail(format!(
                            "pads not reached: {}",
                            out["unreached_pad_list"]
                        )));
                    }
                }
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
    // Both outcomes happen under the fixed seed, so the test looks at builds and at refusals.
    eprintln!(
        "built {} refused {} {:?}",
        built_n.get(),
        refused_n.get(),
        refusals.borrow()
    );
    assert!(built_n.get() >= 5, "built {}", built_n.get());
    assert!(refused_n.get() >= 5, "refused {}", refused_n.get());
}

#[test]
fn a_pin_drawn_in_pieces_gets_one_strap_per_piece_of_metal() {
    let (mut ctx, reg, _dir) = world_lib(Some(RULES), true);
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &ORDER));
    let out = built(&mut ctx, &reg);
    let pad = out["built"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "pad_straps")
        .unwrap();
    // The pin `VCCD` has four rectangles on `met3`, two of them inside the other two, on each
    // pad: one strap per piece of metal, not one per rectangle.
    assert_eq!(pad["segments"], 8, "{out}");
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(codes(&mut ctx), Vec::<String>::new());
}

#[test]
fn a_shape_of_one_net_on_a_shape_of_another_is_a_short_flp0146() {
    use sc_core::names::NameLookup as _;
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    // A copy of a pad strap of VDD on the net VSS: the same rectangle on one layer.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let net = |n: &str| {
        (0..d.nets.len())
            .find(|&i| *d.nets.alive.get(i) && d.name(*d.nets.name.get(i)) == n)
            .map(sc_core::id::NetId::new)
            .unwrap()
    };
    let (vdd, vss) = (net("VDD"), net("VSS"));
    let id = (0..d.segs.len())
        .find(|&i| {
            *d.segs.alive.get(i)
                && *d.segs.shape.get(i) == sc_db::RouteShape::IoWire
                && *d.segs.net.get(i) == vdd
        })
        .unwrap();
    let mut seg = d.segs.row(sc_core::id::SegId::new(id));
    seg.net = vss;
    let mut t = ctx.db.begin();
    t.add_seg(seg).unwrap();
    let _ = t.commit("short");
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert!(out["shorts"].as_u64().unwrap() >= 1, "{out}");
    let first = out["short_list"][0].as_str().unwrap();
    assert!(
        first.contains("VDD") && first.contains("VSS") && first.contains(", met3 ("),
        "{first}"
    );
    let c = check_clean_codes(&mut ctx, &reg);
    assert!(c.contains(&"FLP0146".to_owned()), "{c:?}");
}
