//! `route.diodes` on the routed sky130 DEF: a clean design is left as it is, a long wire gets a
//! diode on a free site, a diode with no free site within reach moves the cells around it, and
//! the refusals (no antenna cell, no diffusion area, fillers, no place) name their codes. The
//! cell LEF of the kit has no `ANTENNADIFFAREA` on its diode, so most tests read the library
//! with that one line added.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::cell::OnceCell;

use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

pub(crate) const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");
const DIODE: &str = "sky130_fd_sc_hd__diode_2";

/// The library of a test: the sky130 library as the kit has it, or with the LEF of its diode
/// edited.
#[derive(Clone, Copy)]
pub(crate) enum Kit {
    /// As the kit has it.
    Plain,
    /// The diffusion area 0.4347 square microns, the junction area of the SPICE model.
    Area,
    /// The diode is a plain core cell.
    NoAntennaCell,
    /// The diode is 1000 microns wide.
    Wide,
}

fn edited(kit: Kit) -> (tempfile::TempDir, &'static str) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = Vec::new();
    for e in std::fs::read_dir(hd.join("cells")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "lef") {
            continue;
        }
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy() == format!("{DIODE}.lef"))
        {
            let mut t = std::fs::read_to_string(&p).unwrap().replace(
                "    ANTENNAGATEAREA  0.000000 ;",
                "    ANTENNADIFFAREA  0.434700 ;\n    ANTENNAGATEAREA  0.000000 ;",
            );
            match kit {
                Kit::NoAntennaCell => t = t.replace("CLASS CORE ANTENNACELL ;", "CLASS CORE ;"),
                Kit::Wide => t = t.replace("SIZE  0.920000 BY", "SIZE  1000.000000 BY"),
                _ => {}
            }
            let q = dir.path().join(p.file_name().unwrap());
            std::fs::write(&q, t).unwrap();
            cells.push(q.display().to_string());
        } else {
            cells.push(p.display().to_string());
        }
    }
    cells.sort();
    let out = dir.path().join("hd.sclib").display().to_string();
    run(
        &reg,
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
    (dir, out.leak())
}

/// The library of `k`, built once for each test. Its folder is removed when the thread of the
/// test ends.
fn kit(k: Kit) -> &'static str {
    type Lib = OnceCell<(tempfile::TempDir, &'static str)>;
    thread_local! {
        static AREA: Lib = const { Lib::new() };
        static NO_CELL: Lib = const { Lib::new() };
        static WIDE: Lib = const { Lib::new() };
    }
    let lib = match k {
        Kit::Plain => return sclib(&standard()),
        Kit::Area => &AREA,
        Kit::NoAntennaCell => &NO_CELL,
        Kit::Wide => &WIDE,
    };
    lib.with(|l| l.get_or_init(|| edited(k)).1)
}

pub(crate) fn loaded(text: &str, dir: &std::path::Path, k: Kit) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [kit(k)]}),
    )
    .unwrap();
    let def = dir.join("design.def");
    std::fs::write(&def, text).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// The wire of net `a` made 300 microns long: far over every limit.
pub(crate) fn long() -> String {
    let t = ROUTED.replace(
        "+ ROUTED met3 ( 460 19380 0 ) ( 3910 * )",
        "+ ROUTED met3 ( 460 19380 0 ) ( 300000 * )",
    );
    assert_ne!(t, ROUTED);
    t
}

fn diodes(ctx: &mut craft_kernel::Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
    run(&standard(), "route.diodes", ctx, p)
}

fn count_diodes(ctx: &craft_kernel::Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&r| *d.insts.alive.get(r) && d.inst_name(r).starts_with("antenna_diode_"))
        .count()
}

#[test]
fn a_design_without_a_violation_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path(), Kit::Area);
    let epoch = ctx.db.snapshot().epoch;
    let out = diodes(
        &mut ctx,
        json!({"require": "clean", "fillers": "refuse", "reach_um": 10.0}),
    )
    .unwrap();
    assert_eq!(out["violations_before"], 0, "{out}");
    assert_eq!(out["diodes"], 0, "{out}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn a_long_wire_gets_a_diode_on_a_free_site_and_no_cell_moves() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::Area);
    let out = diodes(
        &mut ctx,
        json!({"require": "clean", "fillers": "refuse", "reach_um": 100.0}),
    )
    .unwrap();
    assert_eq!(out["cell"], DIODE, "{out}");
    assert_eq!(out["nets"], json!(["a"]), "{out}");
    assert_eq!(out["nets_changed"], 1, "{out}");
    assert_eq!(out["diodes"], out["placed_free"], "{out}");
    assert_eq!(out["cells_moved"], 0, "{out}");
    assert_eq!(out["gates_left"], json!({}), "{out}");
    assert_eq!(out["violations_before"], 1, "{out}");
    assert_eq!(out["diodes"], 1, "{out}");
    assert_eq!(out["gates_served"], 1, "{out}");
    assert_eq!(out["nets_of_moved"], json!([]), "{out}");
    assert_eq!(count_diodes(&ctx), 1);
    let d = out["distance_um"]["max"].as_f64().unwrap();
    assert!((d - 1.707).abs() < 1e-9, "{out}");
    assert_eq!(
        out["distance_um"]["median"], out["distance_um"]["max"],
        "{out}"
    );
    let c = run(
        &standard(),
        "place.check",
        &mut ctx,
        json!({"require": "legal"}),
    );
    assert!(c.is_ok(), "{c:?}");
    assert!(out["density_after"].as_f64().unwrap() > out["density_before"].as_f64().unwrap());
}

#[test]
fn a_diode_with_no_site_within_reach_moves_the_cells_around_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::Area);
    let out = diodes(
        &mut ctx,
        json!({"require": "clean", "fillers": "refuse", "reach_um": 0.0}),
    )
    .unwrap();
    assert_eq!(out["placed_free"], 0, "{out}");
    assert_eq!(out["placed_moved"], 1, "{out}");
    assert_eq!(out["cells_moved"], 1, "{out}");
    assert_eq!(out["nets_of_moved"], json!(["a", "d0", "q1"]), "{out}");
    assert_eq!(out["nets_of_moved_cells"], 3, "{out}");
    let d = out["distance_um"]["max"].as_f64().unwrap();
    assert!((d - 1.853).abs() < 1e-9, "{out}");
    let c = run(
        &standard(),
        "place.check",
        &mut ctx,
        json!({"require": "legal"}),
    );
    assert!(c.is_ok(), "{c:?}");
    assert_eq!(count_diodes(&ctx), 1);
}

#[test]
fn the_result_is_the_same_at_one_and_eight_threads() {
    let at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = loaded(&long(), dir.path(), Kit::Area);
        craft_kernel::run_at(threads, || {
            diodes(
                &mut ctx,
                json!({"require": "clean", "fillers": "refuse", "reach_um": 0.0}),
            )
            .unwrap()
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

#[test]
fn a_library_without_an_antenna_cell_is_rte0064() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::NoAntennaCell);
    let err = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": 10.0}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0064", "{err:?}");
}

#[test]
fn the_kit_diode_without_a_diffusion_area_is_rte0066() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::Plain);
    let epoch = ctx.db.snapshot().epoch;
    let err = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": 10.0}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0066", "{err:?}");
    assert!(err.message.contains(DIODE), "{err:?}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let err = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": 10.0, "cell": "sky130_fd_sc_hd__inv_1"}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0066", "{err:?}");
}

#[test]
fn a_filler_cell_is_refused_before_anything_changes() {
    let dir = tempfile::tempdir().unwrap();
    let text = long().replace(
        "COMPONENTS 33 ;",
        "COMPONENTS 34 ;\n    - FILL_0 sky130_fd_sc_hd__fill_1 + FIXED ( 2300 2720 ) N ;",
    );
    let mut ctx = loaded(&text, dir.path(), Kit::Area);
    let epoch = ctx.db.snapshot().epoch;
    let err = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": 10.0}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0067", "{err:?}");
    assert!(err.message.contains("FILL_0"), "{err:?}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    // With `remove` the filler goes in the same transaction as the diode.
    let out = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "remove", "reach_um": 10.0}),
    )
    .unwrap();
    assert_eq!(out["fillers_removed"], 1, "{out}");
    assert_eq!(out["diodes"], 1, "{out}");
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    assert!(!(0..d.insts.len()).any(|r| *d.insts.alive.get(r) && d.inst_name(r) == "FILL_0"));
}

#[test]
fn a_diode_wider_than_every_row_is_left_with_no_place_and_clean_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::Wide);
    let epoch = ctx.db.snapshot().epoch;
    let left = dir.path().join("left.tsv");
    let out = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": 10.0, "left_out": left.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["diodes"], 0, "{out}");
    assert_eq!(out["gates_left"], json!({"no_place": 1}), "{out}");
    let text = std::fs::read_to_string(&left).unwrap();
    let lines: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(
        lines[0].starts_with("a\tmet3\t") && lines[0].ends_with("\tno_place"),
        "{text}"
    );
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let err = diodes(
        &mut ctx,
        json!({"require": "clean", "fillers": "refuse", "reach_um": 10.0}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0069", "{err:?}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn a_negative_reach_is_rte0072() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path(), Kit::Area);
    let err = diodes(
        &mut ctx,
        json!({"require": "report", "fillers": "refuse", "reach_um": -1.0}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0072", "{err:?}");
}

#[test]
fn the_netlist_writer_keeps_the_diode_on_its_net_and_its_pin_has_a_capacitance() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(&long(), dir.path(), Kit::Area);
    let out = diodes(
        &mut ctx,
        json!({"require": "clean", "fillers": "refuse", "reach_um": 100.0}),
    )
    .unwrap();
    assert_eq!(out["diodes"], 1, "{out}");
    let v = dir.path().join("out.v");
    run(
        &standard(),
        "io.write_verilog",
        &mut ctx,
        json!({"out": v.display().to_string(), "hierarchy": "stored"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&v).unwrap();
    let at = text
        .find("antenna_diode_0")
        .unwrap_or_else(|| panic!("no diode in the netlist:\n{text}"));
    let inst = &text[text[..at].rfind(DIODE).unwrap()..at + text[at..].find(");").unwrap()];
    assert!(inst.contains(".DIODE(a)"), "{inst}");
    // The timer sums the capacitance of every pin on a net: the diode pin has one.
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_ref().unwrap();
    let m = (0..libs.cell_count())
        .map(|i| libs.master(craft_core::id::LibCellId::new(i)))
        .find(|m| m.name == DIODE)
        .unwrap();
    let cap = m.pins.iter().find(|p| p.name == "DIODE").unwrap().cap_ff;
    assert!(cap > 0.0, "{cap}");
}
