//! `floorplan.place_macro` on a generated sky130 design with two blocks (needs
//! `SC_SKY130_HD`): the macros given in the step, a TOML file or a placed DEF are fixed where
//! they are given, the halos, tap cells and cell placement work around them, and every check
//! of the command fails with its code and changes nothing.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code; corners a and b"
)]

use sc_core::geom::Orient;
use sc_core::names::NameLookup as _;
use sc_db::{MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{generated, new_ctx, run, standard};

/// A library of sky130 hd and two blocks of 40 by 54.4 um with an input pin `A`: `tblock`
/// (`SYMMETRY X Y R90`) and `tblockx` (`SYMMETRY X`).
fn sclib_with_blocks(reg: &sc_app::Registry, dir: &std::path::Path) -> String {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    for (name, sym) in [("tblock", "X Y R90"), ("tblockx", "X")] {
        let lef = dir.join(format!("{name}.lef"));
        std::fs::write(
            &lef,
            format!(
                "VERSION 5.8 ;\nMACRO {name}\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE 40 BY 54.4 ;\n  \
                 SYMMETRY {sym} ;\n  PIN A\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        \
                 RECT 0 10 0.28 10.28 ;\n    END\n  END A\nEND {name}\nEND LIBRARY\n"
            ),
        )
        .unwrap();
        cells.push(lef.display().to_string());
    }
    let out = dir.join("hdb.sclib").display().to_string();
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

/// The generated design of 1200 cells with the macros `m0` (`tblock`) and `m1` (`tblockx`),
/// after `floorplan.init` with movable macros; returns the context and the core.
fn floorplanned(reg: &sc_app::Registry, dir: &std::path::Path) -> (Ctx, [i32; 4]) {
    let lib = sclib_with_blocks(reg, dir);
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
            "  tblock m0 (.A(in0));\n  tblockx m1 (.A(in1));\nendmodule\n",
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
    let out = run(
        reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "utilisation": 0.25, "aspect_ratio": 1.0, "core_margin_um": 2.0, "site": "unithd",
            "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            "macros": "movable",
        }),
    )
    .unwrap();
    let c = &out["core"];
    let core = ["x0", "y0", "x1", "y1"].map(|k| i32::try_from(c[k].as_i64().unwrap()).unwrap());
    let _ = ctx.env.events.take_sorted();
    (ctx, core)
}

/// The position, orientation and status of instance `name`.
fn place_of(ctx: &Ctx, name: &str) -> (i32, i32, Orient, PlaceStatus) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == name)
        .unwrap();
    (
        *d.insts.x.get(i),
        *d.insts.y.get(i),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    )
}

/// A corner on the manufacturing grid of sky130 (5 DBU) at `dx`, `dy` um from the core corner.
fn corner_um(core: [i32; 4], dx: f64, dy: f64) -> [f64; 2] {
    let up = |v: i32| f64::from((v + 4) / 5 * 5) / 1000.0;
    [up(core[0]) + dx, up(core[1]) + dy]
}

fn code_and_message(e: &sc_api::diag::Diagnostic) -> (&str, &str) {
    (e.code().as_str(), e.message.as_str())
}

/// The macros given in the step are fixed where they are given; the halos, the tap cells, the
/// global placement, the legalisation and the detailed placement keep them there and place
/// the cells around them, legally.
#[test]
fn placed_macros_stay_fixed_through_the_placement_flow() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, core) = floorplanned(&reg, dir.path());
    let a = corner_um(core, 20.0, 20.0);
    let b = corner_um(core, 100.0, 30.0);
    let out = run(
        &reg,
        "floorplan.place_macro",
        &mut ctx,
        json!({"status": "fixed", "macros": [
            {"instance": "m0", "at_um": a, "orient": "FW"},
            {"instance": "m1", "at_um": b, "orient": "FS"},
        ]}),
    )
    .unwrap();
    assert_eq!(out, json!({"placed": 2, "replaced": 0, "skipped": 0}));
    let dbu = |um: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "a test corner in range")]
        let v = (um * 1000.0).round() as i32;
        v
    };
    let want0 = (dbu(a[0]), dbu(a[1]), Orient::FW, PlaceStatus::Fixed);
    let want1 = (dbu(b[0]), dbu(b[1]), Orient::FS, PlaceStatus::Fixed);
    assert_eq!(place_of(&ctx, "m0"), want0);
    assert_eq!(place_of(&ctx, "m1"), want1);
    run(
        &reg,
        "floorplan.macro_halos",
        &mut ctx,
        json!({"halo_um": 2.0}),
    )
    .unwrap();
    run(
        &reg,
        "floorplan.tapcells",
        &mut ctx,
        json!({"tap_master": "sky130_fd_sc_hd__tapvpwrvgnd_1", "distance_um": 14.0}),
    )
    .unwrap();
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
    run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
    assert_eq!(place_of(&ctx, "m0"), want0);
    assert_eq!(place_of(&ctx, "m1"), want1);
    // No standard cell inside a macro outline (40 by 54.4 um, turned for `FW`).
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    let boxes = [
        (want0.0, want0.1, want0.0 + 54_400, want0.1 + 40_000),
        (want1.0, want1.1, want1.0 + 40_000, want1.1 + 54_400),
    ];
    for i in 0..d.insts.len() {
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if !*d.insts.alive.get(i) || m.name.starts_with("tblock") {
            continue;
        }
        let (x, y) = (*d.insts.x.get(i), *d.insts.y.get(i));
        let (x1, y1) = (x + m.size.x, y + m.size.y);
        for (bx0, by0, bx1, by1) in boxes {
            let apart = x1 <= bx0 || x >= bx1 || y1 <= by0 || y >= by1;
            assert!(apart, "{} at ({x}, {y}) is inside a macro", m.name);
        }
    }
}

/// The TOML file and the placed DEF give the same placement as the step; the components of
/// the DEF that are not macros are skipped and counted.
#[test]
fn a_file_and_a_placed_def_give_the_same_placement() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, core) = floorplanned(&reg, dir.path());
    let a = corner_um(core, 20.0, 20.0);
    let b = corner_um(core, 100.0, 30.0);
    let file = dir.path().join("macros.toml");
    std::fs::write(
        &file,
        format!(
            "[[macro]]\ninstance = \"m0\"\nat_um = [{}, {}]\norient = \"S\"\n\n\
             [[macro]]\ninstance = \"m1\"\nat_um = [{}, {}]\norient = \"N\"\n",
            a[0], a[1], b[0], b[1]
        ),
    )
    .unwrap();
    let out = run(
        &reg,
        "floorplan.place_macro",
        &mut ctx,
        json!({"status": "placed", "file": file}),
    )
    .unwrap();
    assert_eq!(out["placed"], 2);
    let p0 = place_of(&ctx, "m0");
    let p1 = place_of(&ctx, "m1");
    assert_eq!((p0.2, p0.3), (Orient::S, PlaceStatus::Placed));
    // Write the design as DEF and place the macros of a fresh design from it.
    let def = dir.path().join("out.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": def, "def_version": "5.8"}),
    )
    .unwrap();
    let (mut fresh, _) = floorplanned(&reg, dir.path());
    let out = run(
        &reg,
        "floorplan.place_macro",
        &mut fresh,
        json!({"status": "fixed", "def": def}),
    )
    .unwrap();
    assert_eq!(out["placed"], 2);
    // Every other component (the 1200 cells) is skipped.
    assert_eq!(out["skipped"], 1200);
    assert_eq!(
        place_of(&fresh, "m0"),
        (p0.0, p0.1, p0.2, PlaceStatus::Fixed)
    );
    assert_eq!(
        place_of(&fresh, "m1"),
        (p1.0, p1.1, p1.2, PlaceStatus::Fixed)
    );
}

/// Runs the step with `params` on a fresh floorplanned design and returns its error, after
/// checking that the design is unchanged.
fn refused(
    reg: &sc_app::Registry,
    dir: &std::path::Path,
    params: &Value,
) -> sc_api::diag::Diagnostic {
    let (mut ctx, _) = floorplanned(reg, dir);
    let epoch = ctx.db.snapshot().epoch;
    let e = run(reg, "floorplan.place_macro", &mut ctx, params.clone()).unwrap_err();
    assert_eq!(ctx.db.snapshot().epoch, epoch, "{e:?}");
    e
}

#[test]
fn each_check_of_the_command_has_its_code_and_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (_, core) = floorplanned(&reg, dir.path());
    let a = corner_um(core, 20.0, 20.0);
    let one = |name: &str, at: [f64; 2], orient: &str| json!({"status": "fixed", "macros": [{"instance": name, "at_um": at, "orient": orient}]});
    // No source, or two.
    let e = refused(&reg, dir.path(), &json!({"status": "fixed"}));
    assert_eq!(
        code_and_message(&e),
        (
            "FLP0067",
            "floorplan.place_macro takes exactly one of `macros`, `file` and `def`, and has 0"
        )
    );
    let e = refused(
        &reg,
        dir.path(),
        &json!({"status": "fixed", "macros": [], "file": "x.toml"}),
    );
    assert_eq!(e.code().as_str(), "FLP0067");
    // The checks of the plan reach the command with their codes.
    let e = refused(&reg, dir.path(), &one("nope", a, "N"));
    assert_eq!(
        code_and_message(&e),
        ("FLP0056", "macro `nope` is not an instance of the design")
    );
    let e = refused(&reg, dir.path(), &one("m1", a, "FN"));
    assert_eq!(
        code_and_message(&e),
        (
            "FLP0059",
            "macro `m1` of `tblockx` is given orientation FN; its SYMMETRY is X, which allows N, FS"
        )
    );
    let e = refused(&reg, dir.path(), &one("m0", [a[0] + 0.001, a[1]], "N"));
    assert_eq!(e.code().as_str(), "FLP0060");
    assert!(
        e.message.contains("manufacturing grid of 5 DBU"),
        "{}",
        e.message
    );
    let e = refused(&reg, dir.path(), &one("m0", [-50.0, a[1]], "N"));
    assert_eq!(e.code().as_str(), "FLP0062");
    let e = refused(
        &reg,
        dir.path(),
        &json!({"status": "fixed", "macros": [
            {"instance": "m0", "at_um": a, "orient": "N"},
            {"instance": "m1", "at_um": [a[0] + 10.0, a[1] + 10.0], "orient": "N"},
        ]}),
    );
    assert_eq!(e.code().as_str(), "FLP0064");
    assert!(
        e.message.starts_with("macros `m0` and `m1` overlap in "),
        "{}",
        e.message
    );
    // A corner that is not a whole number of DBU.
    let e = refused(&reg, dir.path(), &one("m0", [a[0] + 0.0001, a[1]], "N"));
    assert_eq!(e.code().as_str(), "FLP0065");
    assert!(
        e.message.starts_with("macro `m0` is given the corner"),
        "{}",
        e.message
    );
    // A file that is not the TOML form.
    let bad = dir.path().join("bad.toml");
    std::fs::write(
        &bad,
        "[[macro]]\ninstance = \"m0\"\nat = [1, 2]\norient = \"N\"\n",
    )
    .unwrap();
    let e = refused(&reg, dir.path(), &json!({"status": "fixed", "file": bad}));
    assert_eq!(e.code().as_str(), "FLP0066");
    assert!(
        e.message.contains("is not a macro placement file"),
        "{}",
        e.message
    );
}

/// A placed DEF whose macro component has no position is `FLP0068`; one that names a block
/// instance the design lacks is `FLP0056`.
#[test]
fn a_def_macro_without_a_position_or_unknown_to_the_design_is_refused() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, core) = floorplanned(&reg, dir.path());
    let a = corner_um(core, 20.0, 20.0);
    run(
        &reg,
        "floorplan.place_macro",
        &mut ctx,
        json!({"status": "fixed", "macros": [{"instance": "m0", "at_um": a, "orient": "N"}]}),
    )
    .unwrap();
    let def = dir.path().join("out.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": def, "def_version": "5.8"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&def).unwrap();
    // `m1` is not placed in the written design.
    assert!(text.contains("- m1 tblockx + UNPLACED ;"), "{text}");
    let e = refused(&reg, dir.path(), &json!({"status": "fixed", "def": def}));
    assert_eq!(
        code_and_message(&e),
        (
            "FLP0068",
            format!(
                "component `m1` of {} is a macro and has no position",
                def.display()
            )
            .as_str()
        )
    );
    let renamed = dir.path().join("renamed.def");
    let b = corner_um(core, 100.0, 30.0);
    #[allow(clippy::cast_possible_truncation, reason = "a test corner in range")]
    let placed = format!(
        "- m1 tblockx + PLACED ( {} {} ) N ;",
        (b[0] * 1000.0).round() as i32,
        (b[1] * 1000.0).round() as i32
    );
    std::fs::write(
        &renamed,
        text.replace("- m1 tblockx + UNPLACED ;", &placed)
            .replace("- m0 tblock ", "- zz tblock "),
    )
    .unwrap();
    let e = refused(
        &reg,
        dir.path(),
        &json!({"status": "fixed", "def": renamed}),
    );
    assert_eq!(
        code_and_message(&e),
        ("FLP0056", "macro `zz` is not an instance of the design")
    );
}
