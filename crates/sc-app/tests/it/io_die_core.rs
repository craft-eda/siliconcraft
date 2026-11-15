//! `floorplan.init` with an explicit die and core and pad instances, on a generated sky130
//! design with two pads (needs `SC_SKY130_HD`): the plan holds the die and core as given, the
//! pads stay outside the core and add no area, a placed pad is fixed where it is, and the
//! global placement, the legalisation and the detailed placement leave every pad alone.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::geom::{Orient, Point};
use sc_core::names::NameLookup as _;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{generated, new_ctx, run, standard};

/// A library of sky130 hd and a signal pad `tpad` of 40 by 40 um with the pin `PAD`.
fn sclib_with_pad(reg: &sc_app::Registry, dir: &std::path::Path) -> String {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("tpad.lef");
    std::fs::write(
        &lef,
        "VERSION 5.8 ;\nMACRO tpad\n  CLASS PAD INPUT ;\n  ORIGIN 0 0 ;\n  SIZE 40 BY 40 ;\n  \
         PIN PAD\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        \
         RECT 0 10 0.28 10.28 ;\n    END\n  END PAD\nEND tpad\nEND LIBRARY\n",
    )
    .unwrap();
    cells.push(lef.display().to_string());
    let out = dir.join("hdp.sclib").display().to_string();
    run(
        reg,
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        }),
    )
    .unwrap();
    out
}

/// 1200 generated cells and the pads `pad0` and `pad1`, no floorplan.
fn netlist(reg: &sc_app::Registry, dir: &std::path::Path) -> Ctx {
    let lib = sclib_with_pad(reg, dir);
    let mut ctx = new_ctx();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let v = dir.join("d.v");
    std::fs::write(
        &v,
        generated::verilog(1200, 20_261_107).replace(
            "endmodule\n",
            "  tpad pad0 (.PAD(in0));\n  tpad pad1 (.PAD(in1));\nendmodule\n",
        ),
    )
    .unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v], "top": "top"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// The die (0, 0, 300, 300) um and a core of 400 sites by 70 rows of `unithd` (0.46 by 2.72 um)
/// from (50.6, 51.68) um, with `pins = "none"`.
fn args() -> Value {
    json!({
        "die_um": [300.0, 300.0],
        "core_um": [50.6, 51.68, 234.6, 242.08],
        "site": "unithd",
        "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        "pins": "none",
    })
}

fn inst_index(ctx: &Ctx, name: &str) -> u32 {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == name)
        .unwrap()
}

fn place_of(ctx: &Ctx, name: &str) -> (i32, i32, Orient, PlaceStatus) {
    let i = inst_index(ctx, name);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (
        *d.insts.x.get(i),
        *d.insts.y.get(i),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    )
}

fn place(ctx: &mut Ctx, name: &str, at: (i32, i32), status: PlaceStatus) {
    let i = inst_index(ctx, name);
    let mut t = ctx.db.begin();
    t.place(
        sc_core::id::InstId::new(i),
        Point { x: at.0, y: at.1 },
        Orient::N,
        status,
    )
    .unwrap();
    let _ = t.commit("place pad");
}

#[test]
fn pads_floorplan_with_a_given_die_and_core_and_placement_leaves_them() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    // `pad0` is placed on the left of the core before the floorplan; `init` fixes it there.
    place(&mut ctx, "pad0", (5_000, 60_000), PlaceStatus::Placed);
    let out = run(&reg, "floorplan.init", &mut ctx, args()).unwrap();
    assert_eq!(
        out["die"],
        json!({"x0": 0, "y0": 0, "x1": 300_000, "y1": 300_000})
    );
    assert_eq!(
        out["core"],
        json!({"x0": 50_600, "y0": 51_680, "x1": 234_600, "y1": 242_080})
    );
    assert_eq!(out["rows"], 70);
    assert_eq!(out["sites_per_row"], 400);
    assert_eq!(out["io_pins"], 0);
    assert_eq!(out["pads"], 2);
    // The pads add nothing: the cell area is that of the 1200 cells alone.
    let cells_only = out["cell_area_um2"].as_f64().unwrap();
    assert!(cells_only > 0.0 && cells_only < 20_000.0, "{cells_only}");
    let notes = ctx.env.events.take_sorted();
    assert!(
        notes
            .0
            .iter()
            .any(|(_, _, d)| d.code().as_str() == "FLP0077"),
        "{notes:?}"
    );
    assert_eq!(
        place_of(&ctx, "pad0"),
        (5_000, 60_000, Orient::N, PlaceStatus::Fixed)
    );
    // `pad1` is placed, not fixed, above the core after the floorplan.
    place(&mut ctx, "pad1", (100_000, 250_000), PlaceStatus::Placed);

    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
    run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
    assert_eq!(
        place_of(&ctx, "pad0"),
        (5_000, 60_000, Orient::N, PlaceStatus::Fixed)
    );
    assert_eq!(
        place_of(&ctx, "pad1"),
        (100_000, 250_000, Orient::N, PlaceStatus::Placed)
    );
}

#[test]
fn a_failed_run_changes_nothing_and_names_its_code() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = netlist(&reg, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let with = |k: &str, v: Value| {
        let mut p = args();
        p.as_object_mut().unwrap().insert(k.into(), v);
        p
    };
    let cases = [
        (with("utilisation", json!(0.5)), "FLP0069"),
        (
            {
                let mut p = args();
                p.as_object_mut().unwrap().remove("core_um");
                p
            },
            "FLP0070",
        ),
        (
            {
                let mut p = args();
                let o = p.as_object_mut().unwrap();
                o.remove("core_um");
                o.remove("die_um");
                p
            },
            "FLP0071",
        ),
        (
            with("core_um", json!([50.6, 51.68, 234.6, 302.08])),
            "FLP0073",
        ),
        (
            with("core_um", json!([50.0, 51.68, 234.6, 242.08])),
            "FLP0074",
        ),
    ];
    for (p, want) in cases {
        let e = run(&reg, "floorplan.init", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), want, "{}", e.message);
        assert_eq!(ctx.db.snapshot().epoch, epoch, "{want} changed the design");
    }
    // A pad that is placed over the core.
    place(&mut ctx, "pad0", (60_000, 60_000), PlaceStatus::Placed);
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "floorplan.init", &mut ctx, args()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0076", "{}", e.message);
    assert!(ctx.db.snapshot().design.die.is_none());
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}
