//! `floorplan.place_pins` on a generated sky130 design (needs `SC_SKY130_HD`) with a block
//! against the left core edge and one against the bottom core edge: no pin lands behind a
//! block on a layer it occupies, a layer it does not occupy routes over it, the slots behind
//! the blocks are the note `PIN0074`, a boundary with too few slots left in front of them is
//! `PIN0075`, and the pins are the same at 1 and 8 threads. Also a region rule with `assign`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use craft_core::geom::Point;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{generated, new_ctx, run, standard};

/// The pin points of the block `wall` (8 inputs on its left side) and `floor` (8 inputs on its
/// bottom side), in um from its lower-left corner.
const WALL: (f64, f64) = (30.0, 120.0);
const FLOOR: (f64, f64) = (120.0, 30.0);

/// A library of sky130 hd and the blocks `wall` (obstructions on met1 to met4) and `floor`
/// (obstructions on met1 to met3, so met4 routes over it).
fn sclib_with_blocks(reg: &sc_app::Registry, dir: &std::path::Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let block = |name: &str, (w, h): (f64, f64), pin: &str, left: bool, obs: &[&str]| {
        let mut s = format!(
            "VERSION 5.8 ;\nMACRO {name}\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE {w} BY {h} ;\n"
        );
        for k in 0..8 {
            let at = 10.0 + 12.0 * f64::from(k);
            let (x0, y0, x1, y1) = if left {
                (0.0, at, 0.28, at + 0.28)
            } else {
                (at, 0.0, at + 0.28, 0.28)
            };
            write!(
                s,
                "  PIN {pin}{k}\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        RECT {x0} {y0} {x1} {y1} ;\n    END\n  END {pin}{k}\n"
            )
            .unwrap();
        }
        s.push_str("  OBS\n");
        for l in obs {
            write!(
                s,
                "    LAYER {l} ;\n      RECT 1 1 {} {} ;\n",
                w - 1.0,
                h - 1.0
            )
            .unwrap();
        }
        write!(s, "  END\nEND {name}\nEND LIBRARY\n").unwrap();
        let path = dir.join(format!("{name}.lef"));
        std::fs::write(&path, s).unwrap();
        path.display().to_string()
    };
    cells.push(block(
        "wall",
        WALL,
        "A",
        true,
        &["met1", "met2", "met3", "met4"],
    ));
    cells.push(block("floor", FLOOR, "B", false, &["met1", "met2", "met3"]));
    let out = dir.join("blocks.sclib").display().to_string();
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

/// The generated design with `m0` (`wall`, inputs `in0` to `in7`) and `m1` (`floor`, inputs
/// `in8` to `in15`), floorplanned, the blocks fixed against the left and the bottom core edge
/// with halos of 2 um, tap cells and a first placement. Returns the context, the core and the
/// halo boxes of the two blocks (DBU).
fn placed(reg: &sc_app::Registry, dir: &std::path::Path) -> (Ctx, [i32; 4], [[i32; 4]; 2]) {
    let lib = sclib_with_blocks(reg, dir);
    let mut ctx = new_ctx();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let mut inst = String::new();
    for (name, master, pin, from) in [("m0", "wall", "A", 0), ("m1", "floor", "B", 8)] {
        let conns: Vec<String> = (0..8)
            .map(|k| format!(".{pin}{k}(in{})", from + k))
            .collect();
        writeln!(inst, "  {master} {name} ({});", conns.join(", ")).unwrap();
    }
    let v = dir.join("d.v");
    std::fs::write(
        &v,
        generated::verilog(1200, 20_261_207).replace("endmodule\n", &format!("{inst}endmodule\n")),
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
            "utilisation": 0.2, "aspect_ratio": 1.0, "core_margin_um": 2.0, "site": "unithd",
            "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2", "met4"],
            "macros": "movable", "pins": "none",
        }),
    )
    .unwrap();
    let c = &out["core"];
    let core = ["x0", "y0", "x1", "y1"].map(|k| i32::try_from(c[k].as_i64().unwrap()).unwrap());
    assert!(
        core[2] - core[0] > 200_000 && core[3] - core[1] > 200_000,
        "{core:?}"
    );
    // Corners on the manufacturing grid (5 DBU), at the core edges.
    let up = |v: i32| (v + 4) / 5 * 5;
    let wall = [up(core[0]), up(core[1]) + 40_000];
    let floor = [up(core[0]) + 60_000, up(core[1])];
    let um = |v: i32| f64::from(v) / 1000.0;
    run(
        reg,
        "floorplan.place_macro",
        &mut ctx,
        json!({"status": "fixed", "macros": [
            {"instance": "m0", "at_um": [um(wall[0]), um(wall[1])], "orient": "N"},
            {"instance": "m1", "at_um": [um(floor[0]), um(floor[1])], "orient": "N"},
        ]}),
    )
    .unwrap();
    run(
        reg,
        "floorplan.macro_halos",
        &mut ctx,
        json!({"halo_um": 2.0}),
    )
    .unwrap();
    run(
        reg,
        "floorplan.tapcells",
        &mut ctx,
        json!({"tap_master": "sky130_fd_sc_hd__tapvpwrvgnd_1", "distance_um": 14.0}),
    )
    .unwrap();
    run(reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let _ = ctx.env.events.take_sorted();
    #[allow(clippy::cast_possible_truncation, reason = "test sizes in range")]
    let dbu = |v: f64| (v * 1000.0).round() as i32;
    let halo = 2000;
    let boxes = [
        [
            wall[0] - halo,
            wall[1] - halo,
            wall[0] + dbu(WALL.0) + halo,
            wall[1] + dbu(WALL.1) + halo,
        ],
        [
            floor[0] - halo,
            floor[1] - halo,
            floor[0] + dbu(FLOOR.0) + halo,
            floor[1] + dbu(FLOOR.1) + halo,
        ],
    ];
    (ctx, core, boxes)
}

/// The pins of the top ports: name, point and layer name, in port order.
fn pins(ctx: &Ctx) -> Vec<(String, Point, String)> {
    let d = &ctx.db.snapshot().design;
    let libs = d.libs.as_deref().unwrap();
    let t = &d.io_pins;
    let mut v: Vec<(u32, String, Point, String)> = (0..t.len())
        .filter(|&i| *t.alive.get(i))
        .map(|i| {
            let port = *t.port.get(i);
            let layer = t.layer_of(craft_core::id::IoPinId::new(i)).unwrap();
            (
                port.raw(),
                d.port_names(port.raw()).0,
                *t.at.get(i),
                libs.layers()[layer.index()].name.clone(),
            )
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| (x.1, x.2, x.3)).collect()
}

fn diags(ctx: &mut Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn assign() -> Value {
    json!({"method": "assign", "anchor": "net", "section_slots": 200})
}

#[test]
fn no_pin_lands_behind_a_block_and_a_free_layer_routes_over_it() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, _core, [wall, floor]) = placed(&reg, dir.path());
    let die = ctx.db.snapshot().design.die.unwrap();
    for method in ["assign", "nearest"] {
        let mut p = assign();
        p["method"] = json!(method);
        run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
        let notes = diags(&mut ctx);
        let note = notes.iter().find(|d| d.0 == "PIN0074").unwrap();
        assert!(
            note.1
                .contains("free slots lie behind macros and take no pin (bottom "),
            "{note:?}"
        );
        let v = pins(&ctx);
        assert_eq!(v.len(), 1 + 200 + 50);
        // The left edge (met3, which the wall occupies): no pin strictly inside its halo span.
        let behind_wall: Vec<_> = v
            .iter()
            .filter(|p| p.1.x == die.lo.x && p.1.y > wall[1] && p.1.y < wall[3])
            .collect();
        assert!(behind_wall.is_empty(), "{method}: {behind_wall:?}");
        // The inputs of the wall sit in front of the open core: off its span.
        for k in 0..8 {
            let (_, at, _) = v.iter().find(|p| p.0 == format!("in{k}")).unwrap();
            assert!(
                !(at.x == die.lo.x && at.y > wall[1] && at.y < wall[3]),
                "{method}: in{k} at {at:?}"
            );
        }
        // The bottom edge under the floor: met4 only (met2 is closed, met4 routes over it), and
        // the inputs of the floor use it.
        let under: Vec<_> = v
            .iter()
            .filter(|p| p.1.y == die.lo.y && p.1.x > floor[0] && p.1.x < floor[2])
            .collect();
        assert!(under.iter().all(|p| p.2 == "met4"), "{method}: {under:?}");
        assert!(
            under
                .iter()
                .any(|p| (8..16).any(|k| p.0 == format!("in{k}"))),
            "{method}: {under:?}"
        );
    }
}

#[test]
fn the_pins_are_the_same_at_1_and_8_threads() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, _, _) = placed(&reg, dir.path());
    let mut at = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| run(&reg, "floorplan.place_pins", &mut ctx, assign()).unwrap());
        let v = pins(&ctx);
        ctx.db.undo().unwrap();
        v
    };
    let one = at(1);
    assert_eq!(one.len(), 251);
    assert_eq!(at(8), one);
}

#[test]
fn too_few_slots_in_front_of_the_blocks_is_pin0075_and_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, _, [wall, _]) = placed(&reg, dir.path());
    // Leave only the left edge (met3): the wall closes most of it.
    let die = ctx.db.snapshot().design.die.unwrap();
    let um = |v: i32| f64::from(v) / 1000.0;
    let rules = dir.path().join("pins.toml");
    let w = um(die.hi.x - die.lo.x);
    let h = um(die.hi.y - die.lo.y);
    std::fs::write(
        &rules,
        format!(
            "[[exclude]]\nedge = \"bottom\"\nfrom_um = 0.0\nto_um = {w}\n[[exclude]]\nedge = \"top\"\nfrom_um = 0.0\nto_um = {w}\n[[exclude]]\nedge = \"right\"\nfrom_um = 0.0\nto_um = {h}\n"
        ),
    )
    .unwrap();
    run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": rules}),
    )
    .unwrap();
    let _ = diags(&mut ctx);
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "floorplan.place_pins", &mut ctx, assign()).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0075", "{}", e.message);
    assert!(
        e.message.starts_with("251 ports to place and ")
            && e.message.contains(" free slots in front of the macros; ")
            && e.message
                .contains("free slots lie behind macros (bottom 0, right 0, top 0, left "),
        "{}",
        e.message
    );
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let _ = wall;
}

#[test]
fn assign_keeps_every_pin_in_its_region() {
    // Every port on the top edge in a window that holds few more slots than ports; the sections
    // of the top edge reach past the window.
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (mut ctx, _, _) = placed(&reg, dir.path());
    let die = ctx.db.snapshot().design.die.unwrap();
    // 251 ports, met2 and met4 slots: met2 every 0.92 um, met4 every 1.38 um (two tracks), so
    // 145 um hold 236 slots; 156 um hold a few more than the 251 ports.
    let from = 40.0;
    let to = from + 156.0;
    let rules = dir.path().join("pins.toml");
    std::fs::write(
        &rules,
        format!("[[region]]\nports = [\"*\"]\nedge = \"top\"\nfrom_um = {from}\nto_um = {to}\n"),
    )
    .unwrap();
    run(
        &reg,
        "floorplan.pin_rules",
        &mut ctx,
        json!({"file": rules}),
    )
    .unwrap();
    let _ = diags(&mut ctx);
    let mut p = assign();
    p["section_slots"] = json!(40);
    run(&reg, "floorplan.place_pins", &mut ctx, p).unwrap();
    let v = pins(&ctx);
    assert_eq!(v.len(), 251);
    #[allow(clippy::cast_possible_truncation, reason = "test sizes in range")]
    let dbu = |v: f64| (v * 1000.0).round() as i32;
    for (name, at, _) in &v {
        assert!(
            at.y == die.hi.y && at.x >= die.lo.x + dbu(from) && at.x <= die.lo.x + dbu(to),
            "{name} at {at:?}"
        );
    }
}
