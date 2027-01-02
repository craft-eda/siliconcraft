//! The core ring and the straps to the core supply pads (`floorplan.pdn` with the patterns `ring`
//! and `pad_straps`) on the pinned sky130 I/O cells (needs `SC_SKY130_IO` and `SC_SKY130_HD`).
//!
//! One small chip: four signal pads, two pairs of core supply pads (bottom and top), the I/O
//! supply pair, corners and fill, the grid of the sky130 plan and the ring on `met4` and `met5`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use proptest::prelude::*;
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

/// A library file and its folder.
type LibFile = std::cell::OnceCell<(tempfile::TempDir, String)>;

/// The path of the library in `cell`, built by `build` on first use in this thread. The folder is
/// removed when the thread of the test ends; the destructor of a `static` never runs.
fn once(
    cell: &'static std::thread::LocalKey<LibFile>,
    build: impl FnOnce() -> (tempfile::TempDir, String),
) -> String {
    cell.with(|l| l.get_or_init(build).1.clone())
}

/// The library of sky130 hd and `sky130_ef_io`, built once for each test.
fn sclib(reg: &sc_app::Registry) -> String {
    thread_local! {
        static LIB: LibFile = const { LibFile::new() };
    }
    once(&LIB, || {
        let dir = tempfile::tempdir().unwrap();
        let hd = craft_testdata::sky130_hd();
        let io = craft_testdata::sky130_io();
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
        (dir, out)
    })
}

/// The library with the two `met3` shapes of the pin `VCCD` of `sky130_ef_io__vccd_lvc_clamped_pad`
/// each drawn twice: with a rectangle inside it, as one pin drawn in pieces.
fn sclib_split(reg: &sc_app::Registry) -> String {
    thread_local! {
        static LIB: LibFile = const { LibFile::new() };
    }
    once(&LIB, || {
        let dir = tempfile::tempdir().unwrap();
        let hd = craft_testdata::sky130_hd();
        let io = craft_testdata::sky130_io();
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
        (dir, out)
    })
}

/// The library with a macro `tmacro` (CLASS BLOCK, 10 by 10 um) with an obstruction on `met4`.
fn sclib_macro(reg: &sc_app::Registry) -> String {
    thread_local! {
        static LIB: LibFile = const { LibFile::new() };
    }
    once(&LIB, || {
        let dir = tempfile::tempdir().unwrap();
        let hd = craft_testdata::sky130_hd();
        let io = craft_testdata::sky130_io();
        let mut lefs = files(&hd.join("cells"), "", ".lef");
        lefs.extend(files(&io, "sky130_ef_io__", ".lef"));
        let m = dir.path().join("tmacro.lef");
        std::fs::write(
            &m,
            "VERSION 5.8 ;\nMACRO tmacro\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE 10 BY 10 ;\n  OBS\n    LAYER met4 ;\n      RECT 0 0 10 10 ;\n  END\nEND tmacro\nEND LIBRARY\n",
        )
        .unwrap();
        lefs.push(m.display().to_string());
        let out = dir.path().join("macro.sclib").display().to_string();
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
        (dir, out)
    })
}

/// The library with a macro `pmacro` (CLASS BLOCK, 60 by 40 um) that has a power pin, a ground
/// pin, a signal pin on `met4` and one on `met3`, each a vertical shape of 2 um by 30 um, and no
/// obstruction.
fn sclib_pin_macro(reg: &sc_app::Registry) -> String {
    thread_local! {
        static LIB: LibFile = const { LibFile::new() };
    }
    once(&LIB, || {
        let dir = tempfile::tempdir().unwrap();
        let hd = craft_testdata::sky130_hd();
        let io = craft_testdata::sky130_io();
        let mut lefs = files(&hd.join("cells"), "", ".lef");
        lefs.extend(files(&io, "sky130_ef_io__", ".lef"));
        let pin = |n: &str, u: &str, x: f64, layer: &str| {
            format!(
                "  PIN {n}\n    DIRECTION INOUT ;\n{u}    PORT\n      LAYER {layer} ;\n        RECT {x} 5 {} 35 ;\n    END\n  END {n}\n",
                x + 2.0
            )
        };
        let m = dir.path().join("pmacro.lef");
        std::fs::write(
            &m,
            format!(
                "VERSION 5.8 ;\nMACRO pmacro\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE 60 BY 40 ;\n{}{}{}{}END pmacro\nEND LIBRARY\n",
                pin("VPWR", "    USE POWER ;\n", 10.0, "met4"),
                pin("VGND", "    USE GROUND ;\n", 30.0, "met4"),
                pin("A", "", 50.0, "met4"),
                // A signal pin on `met3`, under the stacks of vias from the rails to the straps.
                pin("B", "", 20.0, "met3"),
            ),
        )
        .unwrap();
        lefs.push(m.display().to_string());
        let out = dir.path().join("pinmacro.sclib").display().to_string();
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
        (dir, out)
    })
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
    world_variant(rules, if split { Lib::Split } else { Lib::Base })
}

/// The library of a test.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lib {
    Base,
    /// The pin `VCCD` drawn in pieces.
    Split,
    /// A macro `tmacro` of 10 by 10 um with an obstruction on `met4`, and an instance `m0`.
    Macro,
    /// Two macros `pmacro` with power, ground and signal pins on `met4`, instances `m0` and `m1`.
    PinMacros,
}

fn world_variant(rules: Option<&str>, lib: Lib) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = match lib {
        Lib::Base => sclib(&reg),
        Lib::Split => sclib_split(&reg),
        Lib::Macro => sclib_macro(&reg),
        Lib::PinMacros => sclib_pin_macro(&reg),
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
    let netlist = match lib {
        Lib::Macro => NETLIST.replace("endmodule", "  tmacro m0 ();\nendmodule"),
        Lib::PinMacros => {
            NETLIST.replace("endmodule", "  pmacro m0 ();\n  pmacro m1 ();\nendmodule")
        }
        _ => NETLIST.to_owned(),
    };
    std::fs::write(&v, netlist).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let mut init = json!({
        "die_um": [1000.0, 1000.0],
        "core_um": [253.0, 255.68, 746.12, 745.28],
        "site": "unithd",
        "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        "pins": "none",
    });
    if matches!(lib, Lib::Macro | Lib::PinMacros) {
        init["macros"] = json!("movable");
    }
    run(&reg, "floorplan.init", &mut ctx, init).unwrap();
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
        {"name": "core_ring", "kind": "ring",
         "layers": {"horizontal": o.ring_h, "vertical": o.ring_v},
         "widths_um": {"horizontal": o.ring_w[1], "vertical": o.ring_w[0]},
         "spacing_um": o.spacing, "offset_um": o.offset},
        {"name": "pad_straps", "kind": "pad_straps", "layer": o.pad_layer,
         "width_um": o.pad_width},
        {"name": "macro_pins", "kind": "macro_pins"},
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

const ORDER: [&str; 5] = ["rails", "core_ring", "straps_v", "straps_h", "pad_straps"];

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
        craft_db::BlockageKind::Routing,
        craft_core::geom::Rect {
            lo: craft_core::geom::Point { x: r[0], y: r[1] },
            hi: craft_core::geom::Point { x: r[2], y: r[3] },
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
    // Two nets, two sides each, on each of the two layers; the corners are 4 corners of 2 nets,
    // one via between met4 and met5 at each, made by the one strategy of the ring.
    assert_eq!(seg("core_ring"), (8, 8));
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
        json!({"strategies": ["core_ring"]}),
        "FLP0025",
        &["built already"],
    );
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["core_ring", "pad_straps"], "replace": true}),
    )
    .unwrap();
    assert_eq!(out["replaced"], json!(["core_ring", "pad_straps"]));
    assert_eq!(
        ctx.db.snapshot().epoch,
        craft_core::id::Epoch(epoch.0 + 1),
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
    assert_eq!(all["replaced"].as_array().unwrap().len(), 5);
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
        json!({"strategies": ["core_ring"], "replace": true}),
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
        json!({"strategies": ["core_ring"]}),
        "FLP0133",
        &["core_ring", "VDD", "met4", "leaves the die"],
    );
    let (mut ctx, reg, _dir) = all();
    blockage(&mut ctx, "met4", [246_000, 0, 249_000, 1_000_000]);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["core_ring"]}),
        "FLP0134",
        &["core_ring", "met4", "blockage"],
    );
}

#[test]
fn pad_straps_need_pads_a_shape_a_ring_and_a_free_path() {
    // FLP0135: a net that no core supply pad feeds.
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_params(3.0, "met3", 2.0, &ORDER);
    plan["strategies"][2] =
        json!({"name": "straps_v", "pattern": "straps_v", "nets": ["VDD", "VSS"]});
    plan["strategies"][3] =
        json!({"name": "straps_h", "pattern": "straps_h", "nets": ["VDD", "VSS"]});
    plan["strategies"][4] = json!({"name": "pad_straps", "pattern": "pad_straps", "nets": ["VX"]});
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
    let order = ["rails", "pad_straps", "core_ring", "straps_v", "straps_h"];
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
    // The bottom and top sides are cut out of the ring.
    let n = delete_ring_sides(&mut ctx, true);
    assert_eq!(n, 4);
    let c = check_clean_codes(&mut ctx, &reg);
    // A side is missing (FLP0142), and the straps have no band to be one piece with (FLP0148),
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
    // The straps whose via stack lands on a band that is gone have no band to be one piece
    // with; a strap whose stack also reaches a corner via of a side that is left may stay joined.
    let loose = out["loose_straps"].as_u64().unwrap();
    assert!(loose >= 6, "{out}");
    let list = out["loose_strap_list"].as_array().unwrap();
    assert_eq!(list.len() as u64, loose);
    assert!(
        list[0].as_str().unwrap().starts_with("VDD met3 ("),
        "{list:?}"
    );
    // Removing the ring with `use = ring` removes its strategy.
    let r = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_remove",
        json!({"use": "ring"}),
    )
    .unwrap();
    assert_eq!(r["removed"], json!(["core_ring"]));
}

/// Deletes the segments of the ring along x (`horizontal`) or along y; returns how many.
fn delete_ring_sides(ctx: &mut Ctx, horizontal: bool) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let hit: Vec<u32> = (0..d.segs.len())
        .filter(|&i| {
            *d.segs.alive.get(i) && {
                let s = d.segs.row(craft_core::id::SegId::new(i));
                s.shape == craft_db::RouteShape::Ring && (s.a.y == s.b.y) == horizontal
            }
        })
        .collect();
    let mut t = ctx.db.begin();
    for &i in &hit {
        t.delete_seg(craft_core::id::SegId::new(i)).unwrap();
    }
    let _ = t.commit("delete ring sides");
    hit.len()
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
        t.delete_via(craft_core::id::ViaId::new(i)).unwrap();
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
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "vdd_b")
        .unwrap();
    let (x, y, o, st) = (
        *d.insts.x.get(i),
        *d.insts.y.get(i),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    );
    let mut t = ctx.db.begin();
    t.place(
        craft_core::id::InstId::new(i),
        craft_core::geom::Point { x: x + 100_000, y },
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
    // The moved pad also lies on a strap of VSS (a short with its obstruction), FLP0146.
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0].0, "FLP0146");
    assert!(
        got[0].1.contains("VSS and an obstruction of vdd_b, met3 ("),
        "{got:?}"
    );
    let got: Vec<(String, String)> = got.into_iter().skip(1).collect();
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
    place_inst_as(
        ctx,
        name,
        x,
        y,
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    );
}

/// Places the instance `name` at `(x, y)` with an orientation and a status.
#[allow(clippy::many_single_char_names, reason = "table row, coordinates")]
fn place_inst_as(
    ctx: &mut Ctx,
    name: &str,
    x: i32,
    y: i32,
    o: craft_core::geom::Orient,
    st: craft_db::PlaceStatus,
) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)
        .unwrap();
    let mut t = ctx.db.begin();
    t.place(
        craft_core::id::InstId::new(i),
        craft_core::geom::Point { x, y },
        o,
        st,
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
        if *d.segs.alive.get(i) && *d.segs.shape.get(i) == craft_db::RouteShape::IoWire {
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

/// The strap xs of the pad straps of `net`, sorted.
fn pad_strap_xs(ctx: &Ctx, net: &str) -> Vec<i32> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut v: Vec<i32> = (0..d.segs.len())
        .filter(|&i| {
            *d.segs.alive.get(i)
                && *d.segs.shape.get(i) == craft_db::RouteShape::IoWire
                && d.net_name(d.segs.net.get(i).raw()) == net
        })
        .map(|i| d.segs.a.get(i).x)
        .collect();
    v.sort_unstable();
    v
}

/// The options with one group of vertical straps (VDD, then VSS 11.6 um on) whose strap of VSS is
/// centred on `x` um: it runs over a pad strap of VDD there, through the band of VDD to the band
/// of VSS, the outer net.
fn strap_of_vss_over(x: f64) -> Opts {
    Opts {
        pitch: [100.0, 27.2],
        strap_spacing: [Some(10.0), None],
        strap_offset: [x - 253.0 - 11.6, 13.6],
        ..Opts::base()
    }
}

#[test]
fn a_pad_strap_slides_off_a_strap_of_the_other_net() {
    // The first run gives the places of the pad straps of VDD, the inner net.
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let before = pad_strap_xs(&ctx, "VDD");
    let x = f64::from(before[0]) / 1000.0;
    // The stack of that strap, met3 to met5 at the band of VDD, would pass met4 where a strap of
    // VSS runs: the strap slides inside its pin shape to a place where the stack is free.
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_json(&strap_of_vss_over(x), &ORDER));
    let out = built(&mut ctx, &reg);
    let pad = out["built"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "pad_straps")
        .unwrap();
    assert_eq!(pad["segments"], 8, "every pin shape keeps a strap: {out}");
    assert_eq!(codes(&mut ctx), Vec::<String>::new());
    let after = pad_strap_xs(&ctx, "VDD");
    assert_eq!(after.len(), before.len());
    assert_ne!(after[0], before[0], "the strap moved");
    // Inside its pin shape (24 um wide): it moved by less than that.
    assert!(
        (after[0] - before[0]).abs() < 24_000,
        "{after:?} {before:?}"
    );
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(codes(&mut ctx), Vec::<String>::new());
    assert_eq!(check["shorts"], 0);
    assert_eq!(check["unreached_pads"], 0);
}

#[test]
fn a_pad_with_no_free_strap_is_flp0145_and_a_shape_with_none_is_a_note() {
    // Dense vertical straps of VSS (a gap of 1.8 um between them, a strap of 2 um): no place
    // inside any pin shape.
    let o = Opts {
        pitch: [3.4, 27.2],
        strap_spacing: [Some(0.1), None],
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
            "strategy `pad_straps`",
            "the pad ",
            "has no strap of 2000 DBU on `met3` that touches nothing of another net",
            "each of its 2 pin shapes",
        ],
    );
    // The dense straps over one pin shape only: that shape gets no strap and the pad keeps the
    // other.
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let xs = pad_strap_xs(&ctx, "VDD");
    let x = f64::from(xs[0]) / 1000.0;
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_json(&Opts::base(), &ORDER);
    plan["patterns"][1]["pitch_um"] = json!(3.4);
    plan["patterns"][1]["spacing_um"] = json!(0.1);
    plan["patterns"][1]["offset_um"] = json!(1.7);
    // The region is wider than the pin shape (24 um), so that no strap is left out at its end.
    plan["strategies"][2]["region_um"] = json!([x - 16.0, 240.0, x + 16.0, 760.0]);
    prepare(&mut ctx, &reg, &plan);
    let out = built(&mut ctx, &reg);
    let pad = out["built"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "pad_straps")
        .unwrap();
    assert_eq!(pad["segments"], 7, "{out}");
    let (d, _) = ctx.env.events.take_sorted();
    let notes: Vec<String> = d
        .into_iter()
        .filter(|(_, _, d)| d.code().as_str() == "FLP0152")
        .map(|(_, _, d)| d.message)
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("strategy `pad_straps`: the pin shape of the pad ")
            && notes[0].contains("on `met3` has no place for a strap of 2000 DBU that touches nothing of another net, so it gets none"),
        "{notes:?}"
    );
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
    assert_eq!(check["pad_straps"], 7);
}

#[test]
fn a_strap_of_the_grid_over_the_stack_of_a_pad_strap_is_refused_whatever_the_order() {
    // The pad straps are built before the straps of the grid; the strap of VSS lies over the
    // met4 landing of the stack of a pad strap of VDD, which is via metal in the design.
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let x = f64::from(pad_strap_xs(&ctx, "VDD")[0]) / 1000.0;
    let order = ["rails", "core_ring", "pad_straps", "straps_v", "straps_h"];
    let (mut ctx, reg, _dir) = world(RULES);
    prepare(&mut ctx, &reg, &plan_json(&strap_of_vss_over(x), &order));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "strategy `straps_v`",
            "a shape of net `VSS` on `met4` touches via metal of net `VDD`",
        ],
    );
}

#[test]
fn a_horizontal_strap_over_the_landings_of_the_rail_stacks_of_the_other_net_is_refused() {
    // Rails of VDD at 258.40 um (the second row edge), stacks to the vertical straps on met4
    // with landings on met2 and met3, and a strap of VSS on met3 along that rail.
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_json(&Opts::base(), &["rails", "straps_v", "h3"]);
    plan["patterns"].as_array_mut().unwrap().push(json!({
        "name": "h3", "kind": "straps", "layer": "met3", "direction": "horizontal",
        "width_um": 1.6, "spacing_um": 0.5, "pitch_um": 200.0, "offset_um": 2.72,
    }));
    plan["strategies"][2]["nets"] = json!(["VSS"]);
    prepare(&mut ctx, &reg, &plan);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "strategy `h3`",
            "a shape of net `VSS` on `met3` touches via metal of net `VDD`",
        ],
    );
}

#[test]
fn a_gap_of_zero_between_nets_is_refused_when_the_plan_is_stored() {
    let (mut ctx, reg, _dir) = world(RULES);
    step(
        &mut ctx,
        &reg,
        "floorplan.supply_nets",
        supplies("power", "ground", false),
    )
    .unwrap();
    let mut p = plan_params(3.0, "met3", 2.0, &["rails", "straps_v"]);
    p["patterns"][1]["spacing_um"] = json!(0.0);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn_plan",
        p,
        "FLP0151",
        &["strategy `straps_v` has 2 nets and pattern `straps_v` has a spacing of 0"],
    );
    let mut p = plan_params(3.0, "met3", 2.0, &["rails", "core_ring"]);
    p["patterns"][3]["spacing_um"] = json!(0.0);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn_plan",
        p,
        "FLP0151",
        &["strategy `core_ring` has 2 nets and pattern `core_ring` has a spacing of 0"],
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
            "a shape of net `VSS` on `met4` touches a shape of net `VDD`",
        ],
    );
}

#[test]
fn a_pad_strap_that_crosses_a_band_of_another_net_on_its_layer_has_no_free_place_flp0145() {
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
        "FLP0145",
        &[
            "strategy `pad_straps`",
            "has no strap of 2000 DBU on `met3` that touches nothing of another net",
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
        json!({"strategies": ["core_ring"]}),
        "FLP0147",
        &[
            "core_ring",
            "net `VDD`",
            "met4",
            "overlaps a shape of the I/O cell",
        ],
    );
}

#[test]
fn a_ring_round_a_region_is_a_ring_of_its_own_and_standard_cells_are_no_obstacle() {
    let (mut ctx, reg, _dir) = world(RULES);
    let mut plan = plan_params(3.0, "met3", 2.0, &["rails", "core_ring"]);
    plan["patterns"].as_array_mut().unwrap().push(json!({
        "name": "ring2", "kind": "ring",
        "layers": {"horizontal": "met5", "vertical": "met4"},
        "widths_um": {"horizontal": 2.0, "vertical": 2.0}, "spacing_um": 1.0, "offset_um": 0.4,
    }));
    plan["strategies"].as_array_mut().unwrap().push(json!({
        "name": "ring2", "pattern": "ring2", "nets": ["VDD"], "region_um": [300.0, 300.0, 320.0, 310.0],
    }));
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
    fails(ctx, reg, "floorplan.pdn_plan", plan, "FLP0022", words);
}

#[test]
fn a_ring_is_one_pattern_with_every_value_and_no_field_of_another_kind() {
    let (mut ctx, reg, _dir) = world(RULES);
    step(
        &mut ctx,
        &reg,
        "floorplan.supply_nets",
        supplies("power", "ground", false),
    )
    .unwrap();
    let base = plan_params(3.0, "met3", 2.0, &["rails", "core_ring"]);
    // Every value is required.
    for (field, word) in [
        ("layers", "a ring needs `layers`"),
        ("widths_um", "a ring needs `widths_um`"),
        ("spacing_um", "a ring needs `spacing_um`"),
        ("offset_um", "a ring needs `offset_um`"),
    ] {
        let mut p = base.clone();
        p["patterns"][3].as_object_mut().unwrap().remove(field);
        plan_error(&mut ctx, &reg, p, &["pattern `core_ring`", word]);
    }
    // The fields of the old form are not fields of a ring.
    for (field, value) in [
        ("layer", json!("met4")),
        ("direction", json!("vertical")),
        ("width_um", json!(2.0)),
    ] {
        let mut p = base.clone();
        p["patterns"][3][field] = value;
        plan_error(
            &mut ctx,
            &reg,
            p,
            &[&format!("`{field}` is not a field of this kind")],
        );
    }
    // The width of either direction must be even in DBU.
    for side in ["horizontal", "vertical"] {
        let mut p = base.clone();
        p["patterns"][3]["widths_um"][side] = json!(2.001);
        plan_error(
            &mut ctx,
            &reg,
            p,
            &[&format!("the width of the {side} sides of 2001 DBU is odd")],
        );
    }
    // A layer that is no routing layer.
    let mut p = base.clone();
    p["patterns"][3]["layers"]["vertical"] = json!("nolayer");
    plan_error(&mut ctx, &reg, p, &["nolayer"]);
    // The ring and a second ring on another region are accepted; so is the plan itself.
    step(&mut ctx, &reg, "floorplan.pdn_plan", base).unwrap();
}

// ------------------------------------------------------------------------------------------
// The property test: random chips.

/// One random chip: where the core supply pads are, the grid, the ring and their layers.
#[derive(Clone, Debug)]
struct Chip {
    /// Per guide (bottom, right, top, left) the bits of the two pad pair slots.
    pairs: [u8; 4],
    ring_w: usize,
    spacing: usize,
    offset: usize,
    pitch_v: usize,
    pitch_h: usize,
    off_v: usize,
    off_h: usize,
    pad_width: usize,
    /// The places of the two macros: the first in the left part of the core, the second in the
    /// right part, so that they never overlap.
    macros: [(usize, usize); 2],
}

/// The lower left corners of the macros in microns by chip choice.
fn macro_at(c: &Chip) -> [(i32, i32); 2] {
    let xs = [[270, 330, 390, 450], [520, 580, 640, 680]];
    let ys = [300, 380, 460, 540, 620, 690];
    [0, 1].map(|k| (xs[k][c.macros[k].0], ys[c.macros[k].1]))
}

fn chips() -> impl Strategy<Value = Chip> {
    (
        proptest::array::uniform4(0u8..4),
        (0usize..4,),
        (
            0usize..3,
            0usize..3,
            0usize..4,
            0usize..4,
            0usize..3,
            0usize..3,
            0usize..2,
        ),
        ((0usize..4, 0usize..6), (0usize..4, 0usize..6)),
    )
        .prop_map(
            |(
                mut pairs,
                (ring_w,),
                (spacing, offset, pitch_v, pitch_h, off_v, off_h, pad_width),
                (m0, m1),
            )| {
                // At least one pair, on the bottom guide.
                pairs[0] |= 1;
                Chip {
                    pairs,
                    ring_w,
                    spacing,
                    offset,
                    pitch_v,
                    pitch_h,
                    off_v,
                    off_h,
                    pad_width,
                    macros: [m0, m1],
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
    let widths = [[1.6, 1.6], [2.0, 3.2], [3.2, 2.0], [4.0, 4.0]];
    // The layers of the sky130 grid: sides and straps along y on met4, along x on met5. A ring
    // on the other order, or a strap on the layer of the opposite sides, is refused by the build
    // (`layer_orders_that_cannot_work_are_refused_with_their_code`), and straps of met5 along y
    // cannot reach the rails of met1 with the vias of the library.
    let (rv, rh) = ("met4", "met5");
    // The straps run on the layers of the sides they run to; other orders are refused by the
    // build (`layer_orders_that_cannot_work_are_refused_with_their_code`).
    let (straps_v, straps_h) = (rv, rh);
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
            [20.0, 27.14, 40.0, 6.0][c.pitch_v],
            [20.2, 27.2, 40.4, 6.0][c.pitch_h],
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
            let (mut ctx, reg, _dir) = world_variant(Some(&chip_rules(&c)), Lib::PinMacros);
            for (k, (x, y)) in macro_at(&c).into_iter().enumerate() {
                place_inst_as(
                    &mut ctx,
                    &format!("m{k}"),
                    x * 1000,
                    y * 1000,
                    craft_core::geom::Orient::N,
                    craft_db::PlaceStatus::Fixed,
                );
            }
            let mut order = ORDER.to_vec();
            order.push("macro_pins");
            let plan = plan_json(&chip_opts(&c), &order);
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
                    let _ = codes(&mut ctx);
                    let out = step(
                        &mut ctx,
                        &reg,
                        "floorplan.pdn_check",
                        json!({"require": "clean"}),
                    )
                    .map_err(|e| fail(format!("pdn_check: {}", e.message)))?;
                    // A successful build is clean in every kind the check has: no short, every
                    // core supply pad reached, closed rings, straps on pins and rings, no
                    // floating shape, no crossing without a via.
                    let found: Vec<(String, String)> = ctx
                        .env
                        .events
                        .take_sorted()
                        .0
                        .into_iter()
                        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
                        .collect();
                    if !found.is_empty() {
                        return Err(fail(format!("pdn_check: {found:?} {out}")));
                    }
                    // The four supply pins of the two macros are checked pins and are reached.
                    if out["pins"] != 4 || out["unreached_pins"] != 0 {
                        return Err(fail(format!("macro pins not reached: {out}")));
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
    // Measured with the fixed seed: all 150 chips build. At least 90 in 100 must, so that a
    // change that makes the builder refuse chips it can build fails here.
    assert!(
        built_n.get() * 10 >= 9 * 150,
        "built {} refused {}",
        built_n.get(),
        refused_n.get()
    );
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
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    // A copy of a pad strap of VDD on the net VSS: the same rectangle on one layer.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let net = |n: &str| {
        (0..d.nets.len())
            .find(|&i| *d.nets.alive.get(i) && d.net_name(i) == n)
            .map(craft_core::id::NetId::new)
            .unwrap()
    };
    let (vdd, vss) = (net("VDD"), net("VSS"));
    let id = (0..d.segs.len())
        .find(|&i| {
            *d.segs.alive.get(i)
                && *d.segs.shape.get(i) == craft_db::RouteShape::IoWire
                && *d.segs.net.get(i) == vdd
        })
        .unwrap();
    let mut seg = d.segs.row(craft_core::id::SegId::new(id));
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

/// The instances `a` and `b` exchange their places.
fn swap_insts(ctx: &mut Ctx, a: &str, b: &str) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let find = |n: &str| {
        (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == n)
            .unwrap()
    };
    let at = |i: u32| {
        (
            craft_core::geom::Point {
                x: *d.insts.x.get(i),
                y: *d.insts.y.get(i),
            },
            *d.insts.orient.get(i),
            *d.insts.status.get(i),
        )
    };
    let (ia, ib) = (find(a), find(b));
    let (pa, pb) = (at(ia), at(ib));
    let mut t = ctx.db.begin();
    t.place(craft_core::id::InstId::new(ia), pb.0, pb.1, pb.2)
        .unwrap();
    t.place(craft_core::id::InstId::new(ib), pa.0, pa.1, pa.2)
        .unwrap();
    let _ = t.commit("swap");
}

fn short_names(out: &Value) -> Vec<String> {
    out["short_list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_pad_of_the_other_net_under_a_strap_is_a_short_flp0146() {
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    // The core ground pad takes the place of the core power pad: the strap of VDD on met3 now
    // lies on the pin of VSS, a fixed shape of a pad cell, and the strap of VSS on that of VDD.
    swap_insts(&mut ctx, "vdd_b", "vss_b");
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert!(out["shorts"].as_u64().unwrap() >= 1, "{out}");
    let list = short_names(&out);
    assert!(
        list.iter()
            .any(|l| l.starts_with("VDD and VSS, met3 (") || l.starts_with("VSS and VDD, met3 (")),
        "{list:?}"
    );
    let c = check_clean_codes(&mut ctx, &reg);
    assert!(c.contains(&"FLP0146".to_owned()), "{c:?}");
}

#[test]
fn a_rail_over_the_power_pins_of_a_flipped_cell_is_a_short_flp0146() {
    let (mut ctx, reg, _dir) = all();
    built(&mut ctx, &reg);
    let clean = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert_eq!(clean["shorts"], 0);
    // A cell in the first row (N) turned over: its VPWR pin lies on the rail of VSS.
    place_inst_as(
        &mut ctx,
        "g0",
        300_000,
        255_680,
        craft_core::geom::Orient::FS,
        craft_db::PlaceStatus::Placed,
    );
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert!(out["shorts"].as_u64().unwrap() >= 1, "{out}");
    let list = short_names(&out);
    assert!(
        list.iter()
            .any(|l| l.starts_with("VDD and VSS, met1 (") || l.starts_with("VSS and VDD, met1 (")),
        "{list:?}"
    );
}

#[test]
fn a_ring_band_that_abuts_a_macro_obstruction_is_flp0134() {
    let (mut ctx, reg, _dir) = world_variant(Some(RULES), Lib::Macro);
    // The macro ends at x 248 um, where the left band of the ring starts: no overlap, no spacing.
    place_inst_as(
        &mut ctx,
        "m0",
        238_000,
        400_000,
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Fixed,
    );
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["core_ring"]}),
        "FLP0134",
        &["net `VDD`", "`met4`", "meets a blockage or a macro shape"],
    );
}

#[test]
fn a_ring_band_over_a_macro_with_an_obstruction_on_its_layer_is_flp0134() {
    let (mut ctx, reg, _dir) = world_variant(Some(RULES), Lib::Macro);
    // The macro on the left band of the ring (x 248 to 250 um), fixed.
    place_inst_as(
        &mut ctx,
        "m0",
        243_000,
        400_000,
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Fixed,
    );
    prepare(&mut ctx, &reg, &plan_params(3.0, "met3", 2.0, &ORDER));
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["core_ring"]}),
        "FLP0134",
        &[
            "strategy `core_ring`",
            "net `VDD`",
            "`met4`",
            "meets a blockage or a macro shape with its spacing at (242600, 399600)",
        ],
    );
    // The same ring on a layer the macro does not draw on: the macro is no obstacle.
    let o = Opts {
        ring_v: "met5",
        ring_h: "met4",
        ..Opts::base()
    };
    let (mut ctx, reg, _dir) = world_variant(Some(RULES), Lib::Macro);
    place_inst_as(
        &mut ctx,
        "m0",
        243_000,
        400_000,
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Fixed,
    );
    prepare(&mut ctx, &reg, &plan_json(&o, &ORDER));
    step(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({"strategies": ["core_ring"]}),
    )
    .unwrap();
}

#[test]
fn layer_orders_that_cannot_work_are_refused_with_their_code() {
    // Both axes of the ring on met4, and straps on met4 that run to the band of the other net
    // across the band of the first.
    let o = Opts {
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
        &["strategy `straps_v`", "a shape of net `VSS` on `met4`"],
    );
    // Pad straps on met4 and met5: the pins of the pad have no shape on the core side there.
    for l in ["met4", "met5"] {
        let (mut ctx, reg, _dir) = world(RULES);
        prepare(&mut ctx, &reg, &plan_params(3.0, l, 2.0, &ORDER));
        fails(
            &mut ctx,
            &reg,
            "floorplan.pdn",
            json!({}),
            "FLP0137",
            &["strategy `pad_straps`", &format!("on `{l}`")],
        );
    }
}

#[test]
fn a_strap_that_only_shares_an_edge_with_a_shape_of_another_net_is_flp0144() {
    // Two vertical straps on met4, one of VDD and one of VSS, built by two strategies: the
    // strap of VDD is 265.2 to 266.8 um, that of VSS 266.8 to 268.4 um. They share an edge and
    // overlap nowhere; a short all the same.
    let (mut ctx, reg, _dir) = world(RULES);
    let strap = |name: &str, offset: f64| {
        json!({"name": name, "kind": "straps", "layer": "met4", "direction": "vertical",
               "width_um": 1.6, "spacing_um": 0.5, "pitch_um": 900.0, "offset_um": offset})
    };
    let plan = json!({
        "patterns": [strap("pa", 13.0), strap("pb", 14.6)],
        "strategies": [
            {"name": "a", "pattern": "pa", "nets": ["VDD"]},
            {"name": "b", "pattern": "pb", "nets": ["VSS"]},
        ],
    });
    prepare(&mut ctx, &reg, &plan);
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "strategy `b`",
            "a shape of net `VSS` on `met4` touches a shape of net `VDD` at (265200, ",
        ],
    );
    // One unit apart they are two straps of two nets, and the build goes through.
    let (mut ctx, reg, _dir) = world(RULES);
    let plan = json!({
        "patterns": [strap("pa", 13.0), strap("pb", 14.602)],
        "strategies": [
            {"name": "a", "pattern": "pa", "nets": ["VDD"]},
            {"name": "b", "pattern": "pb", "nets": ["VSS"]},
        ],
    });
    prepare(&mut ctx, &reg, &plan);
    built(&mut ctx, &reg);
}

/// The stored plan with the spacing of the patterns of straps and rings set to 0, which the
/// plan refuses (`FLP0151`) and a record from elsewhere may have.
fn zero_the_gaps(ctx: &mut Ctx, only: &str) {
    use sc_floorplan::pdn::data::PatternKind;
    let snap = ctx.db.snapshot();
    let mut data = sc_floorplan::pdn::data_of(&snap.design).unwrap().clone();
    for p in &mut data.patterns {
        if p.name != only {
            continue;
        }
        match &mut p.kind {
            PatternKind::Straps { spacing, .. } | PatternKind::Ring { spacing, .. } => *spacing = 0,
            _ => {}
        }
    }
    let mut t = ctx.db.begin();
    t.set_extension(std::sync::Arc::new(data)).unwrap();
    let _ = t.commit("zero gap");
}

#[test]
fn two_nets_of_one_strategy_that_touch_are_flp0144_for_straps_and_for_bands() {
    // Straps of VDD and VSS with no gap between them.
    let (mut ctx, reg, _dir) = all();
    zero_the_gaps(&mut ctx, "straps_v");
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "strategy `straps_v`",
            "a shape of net `VDD` on `met4` at (",
            "touches a shape of net `VSS` of the same strategy; give the nets a gap",
        ],
    );
    // The bands of the ring of VDD and VSS with no gap between them.
    let (mut ctx, reg, _dir) = all();
    zero_the_gaps(&mut ctx, "core_ring");
    fails(
        &mut ctx,
        &reg,
        "floorplan.pdn",
        json!({}),
        "FLP0144",
        &[
            "strategy `core_ring`",
            "a shape of net `VDD` on `met4` at (",
            "touches a shape of net `VSS` of the same strategy; give the nets a gap",
        ],
    );
}

// ------------------------------------------------------------------------------------------
// A pad the library cannot decide: `io_pad_cell`.

const ANALOG_NETLIST: &str = "module top (clk, ana);
  input clk;
  inout ana;
  sky130_ef_io__gpiov2_pad p_clk (.PAD(clk));
  sky130_ef_io__analog_pad p_ana (.P_PAD(ana));
  wire w1;
  wire w2;
  sky130_fd_sc_hd__buf_1 g0 (.A(w1), .X(w2));
  sky130_fd_sc_hd__buf_1 g1 (.A(w2), .X(w1));
endmodule
";

const ANALOG_RULES: &str = r#"
[io]
offset_um = 0.0

[io_cells]
corner = "sky130_ef_io__corner_pad"
bond_side = "north"
fillers = ["sky130_ef_io__com_bus_slice_20um", "sky130_ef_io__com_bus_slice_10um",
           "sky130_ef_io__com_bus_slice_5um", "sky130_ef_io__com_bus_slice_1um"]

[[io_group]]
name = "bottom"
guide = "bottom"
ports = ["clk"]
ordered = true
spacing = "packed"
from_um = 300.0

[[io_pad]]
port = "ana"
guide = "right"
at_um = 300.0
"#;

const ANALOG_CELL: &str = r#"
[[io_pad_cell]]
cell = "sky130_ef_io__analog_pad"
pad_pin = "P_PAD"
power_pins = ["VDDA", "VCCD", "VDDIO", "VDDIO_Q", "VCCHIB", "VSWITCH"]
ground_pins = ["VSSA", "VSSD", "VSSIO", "VSSIO_Q"]
"#;

/// The chip of two pads: a GPIO pad and the analog pad, which the library gives no role.
fn analog_world(rules: &str) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v = dir.path().join("top.v");
    std::fs::write(&v, ANALOG_NETLIST).unwrap();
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

#[test]
fn an_analog_pad_is_placed_when_the_rules_name_its_outer_pin() {
    // Without the entry the library gives the analog pad no role (class PAD, no direction, no
    // use on its 14 pins): no pad reaches the port `ana`, and the rule has no pad.
    let (mut ctx, reg, _dir) = analog_world(ANALOG_RULES);
    let e = step(
        &mut ctx,
        &reg,
        "floorplan.place_pads",
        json!({"require": "clean"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0080", "{}", e.message);
    assert!(e.message.contains("ana"), "{}", e.message);
    // With the entry the pad is a signal pad with the outer pin P_PAD.
    let rules = format!("{ANALOG_RULES}{ANALOG_CELL}");
    let (mut ctx, reg, dir) = analog_world(&rules);
    let out = step(
        &mut ctx,
        &reg,
        "floorplan.place_pads",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(out["placed"], 2, "{out}");
    step(&mut ctx, &reg, "floorplan.finish_io", json!({})).unwrap();
    let pin = step(
        &mut ctx,
        &reg,
        "floorplan.pin_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(pin["violations"], json!([]));
    // The pad is on the right guide, at its position, fixed, with the bond pad on the die edge.
    let text = write_def(&mut ctx, &reg, dir.path(), "analog.def");
    let line = text.lines().find(|l| l.contains("p_ana")).unwrap();
    assert!(line.contains("sky130_ef_io__analog_pad"), "{line}");
    assert!(line.contains("FIXED"), "{line}");
}

#[test]
fn the_supply_pins_an_io_pad_cell_names_are_ring_rails() {
    // The LEF gives the analog pad no use on its pins, so without `power_pins` and `ground_pins`
    // none of them is a rail of the ring; with them the rails of its supplies run through it, on
    // the same ring nets as the rails of the GPIO pad next to it.
    let ring = |cell: &str| -> String {
        let rules = format!("{ANALOG_RULES}{cell}");
        let (mut ctx, reg, dir) = analog_world(&rules);
        step(
            &mut ctx,
            &reg,
            "floorplan.place_pads",
            json!({"require": "clean"}),
        )
        .unwrap();
        step(&mut ctx, &reg, "floorplan.finish_io", json!({})).unwrap();
        write_def(&mut ctx, &reg, dir.path(), "ring.def")
    };
    let net_of = |text: &str, pin: &str| -> Option<String> {
        text.lines()
            .find(|l| l.contains(&format!("( p_ana {pin} )")))
            .map(str::to_owned)
    };
    let without =
        ring("\n[[io_pad_cell]]\ncell = \"sky130_ef_io__analog_pad\"\npad_pin = \"P_PAD\"\n");
    let with = ring(ANALOG_CELL);
    for pin in ["VDDA", "VCCD", "VDDIO", "VSSA", "VSSD", "VSSIO"] {
        assert_eq!(net_of(&without, pin), None, "{pin} without the supply pins");
        let line = net_of(&with, pin).unwrap_or_else(|| panic!("{pin} is on no ring net"));
        // The rail is the one net of the pin along the ring: the GPIO pad has it too.
        assert!(line.contains(&format!("( p_clk {pin} )")), "{pin}: {line}");
    }
    // The power rail and the ground rail of the analog pad are two nets.
    let power = net_of(&with, "VDDA").unwrap();
    assert!(!power.contains("( p_ana VSSA )"), "{power}");
}

// ------------------------------------------------------------------------------------------
// The stacks of vias that the build leaves out at a macro pin.

/// The chip with a macro whose `met3` signal pin lies under the strap of the grid at 293.71 um:
/// the stacks from the rails to that strap would touch the pin.
fn pin_world() -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let (mut ctx, reg, dir) = world_variant(Some(&chip_rules_for_pins()), Lib::PinMacros);
    for (name, x, y) in [("m0", 272_710, 300_000), ("m1", 600_000, 600_000)] {
        place_inst_as(
            &mut ctx,
            name,
            x,
            y,
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Fixed,
        );
    }
    let mut order = ORDER.to_vec();
    order.push("macro_pins");
    prepare(&mut ctx, &reg, &plan_json(&Opts::base(), &order));
    (ctx, reg, dir)
}

fn chip_rules_for_pins() -> String {
    chip_rules(&Chip {
        pairs: [1, 0, 0, 0],
        ring_w: 0,
        spacing: 0,
        offset: 0,
        pitch_v: 1,
        pitch_h: 1,
        off_v: 0,
        off_h: 0,
        pad_width: 0,
        macros: [(0, 0), (0, 0)],
    })
}

#[test]
fn a_stack_the_build_left_out_at_a_macro_pin_is_counted_and_nothing_else_is_exempt() {
    let (mut ctx, reg, _dir) = pin_world();
    let out = built(&mut ctx, &reg);
    let _ = codes(&mut ctx);
    // The build left stacks out and says so (FLP0153 is a note of the step).
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "clean"}),
    )
    .unwrap();
    let left = check["left_out_stacks"].as_u64().unwrap();
    assert!(left > 0, "{check} {out}");
    assert_eq!(check["missing_vias"], 0, "{check}");
    // A via removed beside the pin at a crossing whose stack fits is a missing via, and the
    // count of the stacks left out does not change.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let near = |p: craft_core::geom::Point| {
        // The area of the pin `B` of `m0` (292.71 to 294.71 um by 305 to 335 um), 4 um around.
        (288_000..=299_000).contains(&p.x) && (301_000..=339_000).contains(&p.y)
    };
    let victim = (0..d.vias.len()).find(|&i| *d.vias.alive.get(i) && near(*d.vias.at.get(i)));
    let victim = victim.expect("a via near the pin");
    let at = *d.vias.at.get(victim);
    drop(snap);
    assert!(delete_vias_at(&mut ctx, &[(at.x, at.y)]) >= 1);
    let _ = codes(&mut ctx);
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert!(check["missing_vias"].as_u64().unwrap() >= 1, "{check}");
    assert_eq!(check["left_out_stacks"].as_u64().unwrap(), left);
    let c = check_clean_codes(&mut ctx, &reg);
    assert!(c.contains(&"FLP0029".to_owned()), "{c:?}");
}

// ------------------------------------------------------------------------------------------
// The default plan and the supply pins of macros.

/// Places the two macros of `Lib::PinMacros` in the core, away from the pads.
fn place_pin_macros(ctx: &mut Ctx) {
    for (name, x, y) in [("m0", 300_000, 300_000), ("m1", 600_000, 500_000)] {
        place_inst_as(
            ctx,
            name,
            x,
            y,
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Fixed,
        );
    }
}

fn default_plan_names(ctx: &mut Ctx, reg: &sc_app::Registry) -> Vec<String> {
    for d in <sc_app::PdnKnobs as craft_api::knob::Knobs>::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    step(
        ctx,
        reg,
        "floorplan.supply_nets",
        supplies("power", "ground", false),
    )
    .unwrap();
    let out = step(ctx, reg, "floorplan.pdn_plan", json!({})).unwrap();
    assert_eq!(out["default_plan"], true, "{out}");
    out["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_default_plan_connects_the_supply_pins_of_placed_macros() {
    let (mut ctx, reg, _dir) = world_variant(Some(&chip_rules_for_pins()), Lib::PinMacros);
    place_pin_macros(&mut ctx);
    step(
        &mut ctx,
        &reg,
        "floorplan.place_pads",
        json!({"require": "clean"}),
    )
    .unwrap();
    step(&mut ctx, &reg, "floorplan.finish_io", json!({})).unwrap();
    let names = default_plan_names(&mut ctx, &reg);
    assert_eq!(names, ["rails", "straps_v", "straps_h", "macro_pins"]);
    built(&mut ctx, &reg);
    let check = step(
        &mut ctx,
        &reg,
        "floorplan.pdn_check",
        json!({"require": "report"}),
    )
    .unwrap();
    assert_eq!(check["pins"], 4, "{check}");
    assert_eq!(check["unreached_pins"], 0, "{check}");
}

#[test]
fn the_default_plan_of_a_design_without_placed_macros_has_no_macro_pins() {
    // Macros that are not placed give no pin shape.
    let (mut ctx, reg, _dir) = world_variant(Some(&chip_rules_for_pins()), Lib::PinMacros);
    let names = default_plan_names(&mut ctx, &reg);
    assert_eq!(names, ["rails", "straps_v", "straps_h"]);
    let (mut ctx, reg, _dir) = world(RULES);
    let names = default_plan_names(&mut ctx, &reg);
    assert_eq!(names, ["rails", "straps_v", "straps_h"]);
}
