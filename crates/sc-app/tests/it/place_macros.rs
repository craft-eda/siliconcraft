//! `floorplan.place_macros` on a generated sky130 design with block instances (needs
//! `SC_SKY130_HD`): the macros end fixed, legal and inside the core, the same at 1, 8 and 16
//! threads; the cells place around them; every refusal has its code and changes nothing.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use craft_api::knob::Knobs as _;
use craft_core::geom::Orient;
use craft_db::library::MasterClass;
use craft_db::{MasterRef, PlaceStatus};
use craft_kernel::Ctx;
use sc_macro::hier::MacroHierKnobs;
use sc_macro::re2map::MacroRe2mapKnobs;
use serde_json::{Value, json};

use crate::timing_driven::{generated, new_ctx, run, standard};

/// A library of sky130 hd and the block `tblk`: 40 by 54.4 um, `SYMMETRY X Y`, its one signal
/// pin `A` on the bottom edge.
pub(crate) fn sclib_with_block(reg: &sc_app::Registry, dir: &std::path::Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("tblk.lef");
    std::fs::write(
        &lef,
        "VERSION 5.8 ;\nMACRO tblk\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE 40 BY 54.4 ;\n  \
         SYMMETRY X Y ;\n  PIN A\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        \
         RECT 20 0 20.28 0.28 ;\n    END\n  END A\nEND tblk\nEND LIBRARY\n",
    )
    .unwrap();
    cells.push(lef.display().to_string());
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

pub(crate) fn ctx_with_knobs() -> Ctx {
    let mut ctx = new_ctx();
    for d in MacroHierKnobs::defs()
        .into_iter()
        .chain(MacroRe2mapKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

/// The generated design of 1200 cells with `macros` instances of `tblk` (`m0`, `m1`, ...),
/// each on its own input, after `floorplan.init` at `utilisation` with movable macros.
pub(crate) fn floorplanned(
    reg: &sc_app::Registry,
    dir: &std::path::Path,
    macros: usize,
    utilisation: f64,
) -> Ctx {
    let lib = sclib_with_block(reg, dir);
    let mut ctx = ctx_with_knobs();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let mut inst = String::new();
    for k in 0..macros {
        writeln!(inst, "  tblk m{k} (.A(in{k}));").unwrap();
    }
    let v = dir.join("d.v");
    std::fs::write(
        &v,
        generated::verilog(1200, 20_261_108).replace("endmodule\n", &format!("{inst}endmodule\n")),
    )
    .unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v], "top": "top"}),
    )
    .unwrap();
    run(
        reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "utilisation": utilisation, "aspect_ratio": 1.0, "core_margin_um": 2.0,
            "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            "macros": "movable",
        }),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// A block instance: name, corner, orientation, status.
pub(crate) type MacroRow = (String, i32, i32, Orient, PlaceStatus);

/// Every block instance.
pub(crate) fn macros_of(ctx: &Ctx) -> Vec<MacroRow> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter(|&i| {
            matches!(*d.insts.master.get(i), MasterRef::LibCell(c)
                if libs.master(c).class == MasterClass::Block)
        })
        .map(|i| {
            (
                d.inst_name(i).into_owned(),
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                *d.insts.orient.get(i),
                *d.insts.status.get(i),
            )
        })
        .collect()
}

pub(crate) fn place(
    reg: &sc_app::Registry,
    ctx: &mut Ctx,
    p: Value,
) -> Result<Value, craft_api::diag::Diagnostic> {
    run(reg, "floorplan.place_macros", ctx, p)
}

/// The macros of `placer` under two labels of the step, from one floorplan.
pub(crate) fn under_two_labels(placer: &str) -> [Vec<MacroRow>; 2] {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = floorplanned(&reg, dir.path(), 12, 0.3);
    let params = json!({"placer": placer, "halo_um": 2.0, "channel_um": [10.0, 10.0]});
    ["macros", "m"].map(|label| {
        let mut ctx = ctx_with_knobs();
        ctx.db = base.db.fork();
        label.clone_into(&mut ctx.env.step);
        place(&reg, &mut ctx, params.clone()).unwrap();
        assert_eq!(
            ctx.env.stream, None,
            "the next command has the streams of its step"
        );
        macros_of(&ctx)
    })
}

#[test]
fn the_macro_placement_does_not_depend_on_the_label_of_the_step() {
    let [a, b] = under_two_labels("hier");
    assert_eq!(a.len(), 12);
    assert_eq!(a, b);
}

/// Twelve macros are placed fixed, upright, on the grid, inside the core and apart by at least
/// two halos; the result is the same at 1, 8 and 16 threads; the cells then place legally
/// around them.
#[test]
fn macros_are_placed_legally_and_the_same_at_any_thread_count() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = floorplanned(&reg, dir.path(), 12, 0.3);
    let params = json!({"placer": "hier", "halo_um": 2.0, "channel_um": [10.0, 10.0]});
    let mut results = Vec::new();
    for threads in [1, 8, 16] {
        let mut ctx = ctx_with_knobs();
        ctx.db = base.db.fork();
        let out = craft_kernel::run_at(threads, || place(&reg, &mut ctx, params.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(out["placed"], json!(12), "{out}");
        assert_eq!(out["placer"], json!("hier"));
        let notes = ctx.env.events.take_sorted();
        assert!(
            notes
                .0
                .iter()
                .any(|e| e.2.code().as_str() == "MAC0007" && e.2.message.contains("macro tiles")),
            "{:?}",
            notes.0
        );
        results.push(macros_of(&ctx));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
    let ms = &results[0];
    assert_eq!(ms.len(), 12);
    let snap = base.db.snapshot();
    let core =
        sc_floorplan::pdn::build::core(&snap.design, snap.design.libs.as_deref().unwrap()).unwrap();
    let boxes: Vec<[i32; 4]> = ms
        .iter()
        .map(|(n, x, y, o, s)| {
            assert_eq!(*s, PlaceStatus::Fixed, "{n}");
            assert!(
                matches!(o, Orient::N | Orient::FN | Orient::FS | Orient::S),
                "{n} {o:?}"
            );
            assert_eq!((x % 5, y % 5), (0, 0), "{n} off the grid");
            [*x, *y, x + 40_000, y + 54_400]
        })
        .collect();
    for (k, b) in boxes.iter().enumerate() {
        assert!(
            b[0] >= core.lo.x && b[1] >= core.lo.y && b[2] <= core.hi.x && b[3] <= core.hi.y,
            "m{k} {b:?} outside {core:?}"
        );
        for c in &boxes[k + 1..] {
            // Two halos of 2 um apart at least, on one axis.
            let apart = b[2] + 4000 <= c[0]
                || c[2] + 4000 <= b[0]
                || b[3] + 4000 <= c[1]
                || c[3] + 4000 <= b[1];
            assert!(apart, "{b:?} and {c:?} closer than two halos");
        }
    }
    // The pin of `tblk` is on its bottom edge in `N`: no pin side faces a core edge closer than
    // half the channel (5 um).
    for (n, _, y, o, _) in ms {
        if matches!(o, Orient::N | Orient::FN) {
            assert!(y - core.lo.y >= 5000, "{n} faces the bottom edge: {ms:?}");
        } else {
            assert!(
                core.hi.y - (y + 54_400) >= 5000,
                "{n} faces the top edge: {ms:?}"
            );
        }
    }
    // Some tile was pushed onto the bottom or top core edge.
    assert!(
        ms.iter()
            .any(|m| m.2 == core.lo.y || m.2 + 54_400 == core.hi.y),
        "{ms:?} {core:?}"
    );
    let mut ctx = ctx_with_knobs();
    ctx.db = base.db.fork();
    place(&reg, &mut ctx, params).unwrap();
    run(
        &reg,
        "floorplan.macro_halos",
        &mut ctx,
        json!({"halo_um": 2.0}),
    )
    .unwrap();
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
    assert_eq!(macros_of(&ctx), *ms);
}

/// A macro whose pins face the core edge it sits on is mirrored to face the core: the one
/// signal pin of `tblk` is on its bottom edge, so a macro on the bottom row of the core is
/// `FS` or `S` when its nets are above it.
#[test]
fn a_macro_on_the_bottom_edge_turns_its_pins_to_the_core() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = floorplanned(&reg, dir.path(), 1, 0.3);
    place(
        &reg,
        &mut ctx,
        json!({"placer": "hier", "halo_um": 2.0, "channel_um": [10.0, 10.0]}),
    )
    .unwrap();
    let snap = ctx.db.snapshot();
    let core =
        sc_floorplan::pdn::build::core(&snap.design, snap.design.libs.as_deref().unwrap()).unwrap();
    let ms = macros_of(&ctx);
    let (_, x, y, o, _) = &ms[0];
    let on = [
        *x - core.lo.x < 5,
        *y - core.lo.y < 5,
        core.hi.x - (x + 40_000) < 5,
        core.hi.y - (y + 54_400) < 5,
    ];
    assert!(on.iter().any(|b| *b), "not on an edge: {ms:?} {core:?}");
    if on[1] {
        assert!(matches!(o, Orient::FS | Orient::S), "{ms:?}");
    }
    if on[3] {
        assert!(matches!(o, Orient::N | Orient::FN), "{ms:?}");
    }
}

/// A channel wider than the core refuses with `MAC0004`, names the levers and changes nothing.
#[test]
fn macros_that_do_not_fit_are_refused_with_the_levers() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = floorplanned(&reg, dir.path(), 4, 0.3);
    let epoch = ctx.db.snapshot().epoch;
    let e = place(
        &reg,
        &mut ctx,
        json!({"placer": "hier", "halo_um": 2.0, "channel_um": [5000.0, 5000.0]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "MAC0004", "{}", e.message);
    for lever in ["utilisation", "channel_um", "halo_um", "tblk"] {
        assert!(e.message.contains(lever), "{}", e.message);
    }
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert!(macros_of(&ctx).iter().all(|m| m.4 == PlaceStatus::Unplaced));
}

/// A negative halo is `MAC0001`; a design without a macro gets the note `MAC0003` and is not
/// changed.
#[test]
fn bad_levers_and_designs_without_macros() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = floorplanned(&reg, dir.path(), 2, 0.3);
    let epoch = ctx.db.snapshot().epoch;
    let e = place(
        &reg,
        &mut ctx,
        json!({"placer": "hier", "halo_um": -1.0, "channel_um": [10.0, 10.0]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "MAC0001");
    assert!(e.message.contains("`halo_um` is -1"), "{}", e.message);
    assert_eq!(ctx.db.snapshot().epoch, epoch);

    let mut ctx = floorplanned(&reg, dir.path(), 0, 0.3);
    let epoch = ctx.db.snapshot().epoch;
    let out = place(
        &reg,
        &mut ctx,
        json!({"placer": "hier", "halo_um": 2.0, "channel_um": [10.0, 10.0]}),
    )
    .unwrap();
    assert_eq!(out["placed"], json!(0));
    let notes = ctx.env.events.take_sorted();
    assert!(
        notes.0.iter().any(|e| e.2.code().as_str() == "MAC0003"),
        "{:?}",
        notes.0
    );
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

/// Dense packing: sixteen macros take most of a core at utilisation 0.85. The placer packs
/// them legally; the mixed-size global placement on the same design leaves them overlapping
/// (`PLC0502`).
#[test]
fn a_dense_packing_that_the_mixed_size_legaliser_misses() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = floorplanned(&reg, dir.path(), 16, 0.85);
    let mut ctx = ctx_with_knobs();
    ctx.db = base.db.fork();
    let out = place(
        &reg,
        &mut ctx,
        json!({"placer": "hier", "halo_um": 1.0, "channel_um": [2.0, 2.0]}),
    )
    .unwrap();
    assert_eq!(out["placed"], json!(16));
    let mut ctx = ctx_with_knobs();
    ctx.db = base.db.fork();
    let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0502", "{}", e.message);
}
