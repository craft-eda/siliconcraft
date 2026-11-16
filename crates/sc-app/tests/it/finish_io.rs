//! `floorplan.finish_io` on a sky130 hd library with small test cells (needs `SC_SKY130_HD`).
//!
//! The test cells are those of `place_pads.rs` (a pad of 30 by 60 um with its bond pad in the north
//! half, a supply pad of 20 by 60 um) and a pad with supply pins, a corner of 60 by 60 um
//! (`ENDCAP BOTTOMLEFT`, so it abuts east and north), fillers of 20, 5 and 1 um and a bond pad
//! of 10 by 10 um. The die is 400 by 400 um at (0, 0), the grid is 1 um and the ring is at the die
//! edge.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use sc_core::geom::Orient;
use sc_core::names::NameLookup as _;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, standard};

const EXTRA_LEF: &str = "MACRO tpadp
  CLASS PAD INPUT ;
  ORIGIN 0 0 ;
  SIZE 30 BY 60 ;
  PIN PAD
    DIRECTION INPUT ;
    PORT
      LAYER met2 ;
        RECT 5 40 25 55 ;
    END
  END PAD
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 30 10 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 0 12 30 17 ;
    END
  END VSS
  PIN VCCX
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 20 30 25 ;
    END
  END VCCX
END tpadp
MACRO tcorner
  CLASS ENDCAP BOTTOMLEFT ;
  ORIGIN 0 0 ;
  SIZE 60 BY 60 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 60 10 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 0 12 60 17 ;
    END
  END VSS
END tcorner
MACRO tcornerh
  CLASS ENDCAP BOTTOMLEFT ;
  ORIGIN 0 0 ;
  SIZE 60 BY 60.5 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 60 10 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 0 12 60 17 ;
    END
  END VSS
END tcornerh
MACRO tcorner2
  CLASS ENDCAP TOPLEFT ;
  ORIGIN 0 0 ;
  SIZE 60 BY 60 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 60 10 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 0 12 60 17 ;
    END
  END VSS
END tcorner2
MACRO tpadn
  CLASS PAD INOUT ;
  ORIGIN 0 0 ;
  SIZE 30 BY 60 ;
  PIN PAD
    DIRECTION INPUT ;
    PORT
      LAYER met2 ;
        RECT 5 40 25 55 ;
    END
  END PAD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 0 12 30 17 ;
    END
  END VSS
END tpadn
MACRO tfill20
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 20 BY 60 ;
  OBS
    LAYER met2 ;
      RECT 0 0 20 60 ;
  END
END tfill20
MACRO tfill5
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 5 BY 60 ;
  OBS
    LAYER met2 ;
      RECT 0 0 5 60 ;
  END
END tfill5
MACRO tfill1
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 1 BY 60 ;
  OBS
    LAYER met2 ;
      RECT 0 0 1 60 ;
  END
END tfill1
MACRO tfill3
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 3 BY 60 ;
  OBS
    LAYER met2 ;
      RECT 0 0 3 60 ;
  END
END tfill3
MACRO tfill4
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 4 BY 60 ;
  OBS
    LAYER met2 ;
      RECT 0 0 4 60 ;
  END
END tfill4
MACRO tfillr
  CLASS PAD SPACER ;
  ORIGIN 0 0 ;
  SIZE 20 BY 60 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 10 30 12 36 ;
    END
  END VDD
END tfillr
MACRO tbond
  CLASS COVER ;
  ORIGIN 0 0 ;
  SIZE 10 BY 10 ;
  PIN PAD
    DIRECTION INOUT ;
    PORT
      LAYER met2 ;
        RECT 0 0 10 10 ;
    END
  END PAD
END tbond
END LIBRARY
";

fn sclib(reg: &sc_app::Registry, dir: &Path) -> String {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("pads.lef");
    let base = crate::place_pads::PAD_LEF;
    let text = format!("{}{EXTRA_LEF}", base.strip_suffix("END LIBRARY\n").unwrap());
    std::fs::write(&lef, text).unwrap();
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

/// Pads on `a[0]`, `a[1]`, `b` and `c` (a pad with supply pins); the port `y` has no pad.
const NETLIST: &str = "module top (a, b, c, y);
  input [1:0] a;
  input b;
  input c;
  output y;
  tpad pa0 (.PAD(a[0]));
  tpad pa1 (.PAD(a[1]));
  tpad pb (.PAD(b));
  tpadp pc (.PAD(c));
  sky130_fd_sc_hd__buf_1 g (.A(a[0]), .X(y));
endmodule
";

pub(crate) fn design() -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    design_with(NETLIST)
}

/// The design of [`NETLIST`] with another netlist.
pub(crate) fn design_with(netlist: &str) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path());
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let v = dir.path().join("t.v");
    std::fs::write(&v, netlist).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    run(
        &reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "die_um": [400.0, 400.0],
            "core_um": [92.0, 81.6, 276.0, 272.0],
            "site": "unithd",
            "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
            "pins": "none",
        }),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    (ctx, reg, dir)
}

pub(crate) fn head(extra_cells: &str) -> String {
    format!(
        r#"
[io]
offset_um = 0.0
slot_um = 1.0

[io_cells]
core_power = "tsup"
core_ground = "tsup"
{extra_cells}

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"

[io_ring_nets]
VDD = "VDD"
VSS = "VSS"
"#
    )
}

pub(crate) const CELLS: &str = r#"corner = "tcorner"
fillers = ["tfill20", "tfill5", "tfill1"]"#;

/// A ring on two guides: the bottom has `a[0]`, `a[1]` and a supply pair, the right `b` and `c`.
pub(crate) const RING: &str = r#"
[[io_group]]
name = "bot"
guide = "bottom"
ordered = true
spacing = "packed"
from_um = 40.0
ports = ["a[0]", "a[1]"]

[[io_supply]]
name = "vdd0"
role = "core_power"
guide = "bottom"
after = "a[1]"

[[io_supply]]
name = "vss0"
role = "core_ground"
guide = "bottom"
after = "vdd0"

[[io_pad]]
port = "b"
guide = "right"
at_um = 100.0

[[io_pad]]
port = "c"
guide = "right"
at_um = 200.0
"#;

pub(crate) fn rules(ctx: &mut Ctx, reg: &sc_app::Registry, dir: &Path, text: &str) {
    let p = dir.join("rules.toml");
    std::fs::write(&p, text).unwrap();
    run(reg, "floorplan.pin_rules", ctx, json!({"file": p})).unwrap();
    run(
        reg,
        "floorplan.place_pads",
        ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
}

/// The design with the ring of [`RING`] placed.
pub(crate) fn placed(cells: &str) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(cells)),
    );
    (ctx, reg, dir)
}

pub(crate) fn finish(
    ctx: &mut Ctx,
    reg: &sc_app::Registry,
    p: Value,
) -> Result<Value, sc_api::diag::Diagnostic> {
    run(reg, "floorplan.finish_io", ctx, p)
}

pub(crate) fn all(ctx: &mut Ctx, reg: &sc_app::Registry) -> Value {
    finish(
        ctx,
        reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": true}),
    )
    .unwrap()
}

pub(crate) fn fails(ctx: &mut Ctx, reg: &sc_app::Registry, p: Value, code: &str, words: &[&str]) {
    let epoch = ctx.db.snapshot().epoch;
    let e = finish(ctx, reg, p).unwrap_err();
    assert_eq!(e.code().as_str(), code, "{}", e.message);
    for w in words {
        assert!(e.message.contains(w), "{w} is not in: {}", e.message);
    }
    assert_eq!(ctx.db.snapshot().epoch, epoch, "{code} changed the design");
}

pub(crate) fn find(ctx: &Ctx, name: &str) -> Option<u32> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len()).find(|&i| *d.insts.alive.get(i) && d.name(*d.insts.name.get(i)) == name)
}

/// The lower-left corner in DBU, the orientation and the status of an instance.
pub(crate) fn at(ctx: &Ctx, name: &str) -> ((i32, i32), Orient, PlaceStatus) {
    let i = find(ctx, name).unwrap_or_else(|| panic!("no instance {name}"));
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (
        (*d.insts.x.get(i), *d.insts.y.get(i)),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    )
}

pub(crate) fn names_with(ctx: &Ctx, prefix: &str) -> Vec<String> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut v: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.name(*d.insts.name.get(i)).to_owned())
        .filter(|n| n.starts_with(prefix))
        .collect();
    v.sort();
    v
}

pub(crate) fn codes(ctx: &mut Ctx) -> Vec<String> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

/// The net of the pin `pin` of instance `inst`, by name.
pub(crate) fn net_of(ctx: &Ctx, inst: &str, pin: &str) -> Option<String> {
    let i = find(ctx, inst).unwrap();
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    d.pins_of(sc_core::id::InstId::new(i))
        .into_iter()
        .find_map(|p| {
            (d.name(*d.pins.port.get(p.raw())) == pin)
                .then(|| {
                    d.pins
                        .net
                        .get(p.raw())
                        .map(|n| d.name(*d.nets.name.get(n.raw())).to_owned())
                })
                .flatten()
        })
}

#[test]
fn a_ring_on_two_guides_gets_a_corner_and_fill() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    let out = all(&mut ctx, &reg);
    assert_eq!(out["corners"], 1);
    assert_eq!(out["fillers"], 29);
    assert_eq!(out["deleted"], 0);
    assert_eq!(out["guides"], json!(["bottom", "right"]));
    // The corner at the lower right: drawn to abut east and north, it abuts west and north.
    assert_eq!(
        at(&ctx, "io_corner_bottom_right"),
        ((340_000, 0), Orient::FN, PlaceStatus::Fixed)
    );
    // The bottom guide runs from 0 to the corner at 340: two 20 um fillers before the pads
    // at 40 um, ten after the supply pads that end at 140 um.
    assert_eq!(names_with(&ctx, "io_fill_bottom_").len(), 12);
    assert_eq!(at(&ctx, "io_fill_bottom_0").0, (0, 0));
    assert_eq!(at(&ctx, "io_fill_bottom_20000").0, (20_000, 0));
    assert_eq!(at(&ctx, "io_fill_bottom_140000").0, (140_000, 0));
    assert_eq!(at(&ctx, "io_fill_bottom_320000").0, (320_000, 0));
    // The right guide runs from the corner at 60 um: 40 um before the pad at 100 um.
    assert_eq!(names_with(&ctx, "io_fill_right_").len(), 17);
    assert_eq!(
        at(&ctx, "io_fill_right_60000"),
        ((340_000, 60_000), Orient::E, PlaceStatus::Fixed)
    );
    // The gap from 130 to 200 um takes three 20 um fillers and two 5 um fillers.
    assert_eq!(at(&ctx, "io_fill_right_130000").0, (340_000, 130_000));
    assert_eq!(at(&ctx, "io_fill_right_170000").0, (340_000, 170_000));
    assert_eq!(at(&ctx, "io_fill_right_190000").0, (340_000, 190_000));
    // The corner joins the two guides: one run.
    assert_eq!(out["runs"], 1);
    // Every cell the step made is in the record, with its kind.
    let snap = ctx.db.snapshot();
    let made = &sc_pins::record_of(&snap.design).unwrap().made;
    let count = |k| made.iter().filter(|m| m.kind == k).count();
    assert_eq!(count(sc_pins::MadeKind::SupplyPad), 2);
    assert_eq!(count(sc_pins::MadeKind::Corner), 1);
    assert_eq!(count(sc_pins::MadeKind::Filler), 29);
    assert_eq!(count(sc_pins::MadeKind::Terminal), 4);
    assert!(made.iter().all(|m| m.kind != sc_pins::MadeKind::BondPad));
}

#[test]
fn a_second_run_removes_what_the_first_made_and_gives_the_same_ring() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let before = (
        names_with(&ctx, "io_"),
        at(&ctx, "io_fill_right_60000"),
        at(&ctx, "io_corner_bottom_right"),
    );
    let out = all(&mut ctx, &reg);
    assert_eq!(out["deleted"], 30);
    assert_eq!(out["fillers"], 29);
    let after = (
        names_with(&ctx, "io_"),
        at(&ctx, "io_fill_right_60000"),
        at(&ctx, "io_corner_bottom_right"),
    );
    assert_eq!(before, after);
    // A pad that moves changes the fill: the pad b at 100 um goes to 105 um.
    let p = dir.path().join("rules2.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            head(CELLS),
            RING.replace("at_um = 100.0", "at_um = 105.0")
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    // place_pads leaves the cells of the finish alone (they are stale until the finish runs).
    assert_eq!(names_with(&ctx, "io_fill_right_").len(), 17);
    let out = all(&mut ctx, &reg);
    assert_eq!(out["deleted"], 30);
    // The gap from 60 to 105 um takes two 20 um fillers and a 5 um filler.
    assert_eq!(at(&ctx, "io_fill_right_80000").0, (340_000, 80_000));
    assert_eq!(at(&ctx, "io_fill_right_100000").0, (340_000, 100_000));
    assert_eq!(at(&ctx, "pb").0, (340_000, 105_000));
}

#[test]
fn undo_takes_the_whole_finish_back() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    let epoch = ctx.db.snapshot().epoch;
    all(&mut ctx, &reg);
    assert!(ctx.db.snapshot().epoch > epoch);
    assert_eq!(names_with(&ctx, "io_").len(), 30);
    assert!(ctx.db.undo().is_ok());
    assert_eq!(names_with(&ctx, "io_").len(), 0);
    assert_eq!(net_of(&ctx, "vdd0", "VDD"), None);
    // The ring nets of the record are back to none as well.
    assert_eq!(ring_of(&ctx), []);
}

#[test]
fn a_pad_in_the_corner_square_is_flp0100_and_changes_nothing() {
    let (mut ctx, reg, dir) = design();
    let text = format!(
        "{}{}",
        head(CELLS),
        RING.replace("at_um = 100.0", "at_um = 30.0")
    );
    rules(&mut ctx, &reg, dir.path(), &text);
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": true}),
        "FLP0100",
        &["pad b", "guide right", "bottom_right", "tcorner"],
    );
    // Without corners the square is not reserved and the pad stays.
    let out = finish(
        &mut ctx,
        &reg,
        json!({"fill": false, "corners": false, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert_eq!(out["corners"], 0);
    assert_eq!(out["fillers"], 0);
}

#[test]
fn a_gap_that_does_not_fill_is_flp0104_with_its_position_and_length() {
    let (mut ctx, reg, dir) = design();
    // The corner is 60.5 um high, so the grid of the right guide starts at 60.5 um and its pads
    // are at 100.5 um and 200.5 um. The guide is 400 um long and has no end corner, so the gap
    // after the last pad (230.5 to 400 um) takes eight 20 um, one 5 um and four 1 um fillers and
    // leaves half a micron.
    let cells = r#"corner = "tcornerh"
fillers = ["tfill20", "tfill5", "tfill1"]"#;
    let ring = RING
        .replace("at_um = 100.0", "at_um = 100.5")
        .replace("at_um = 200.0", "at_um = 200.5");
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{ring}", head(cells)),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0104",
        &[
            "guide right",
            "at 230.5 um along the guide",
            "169.5 um long",
            "no combination of the fillers fills it exactly",
            "tfill1 1 um",
        ],
    );
    // A pad that is not on the grid from the corner is refused when the rules are read.
    let (mut ctx2, reg2, dir2) = design();
    let p = dir2.path().join("off.toml");
    std::fs::write(&p, format!("{}{RING}", head(cells))).unwrap();
    let e = run(&reg2, "floorplan.pin_rules", &mut ctx2, json!({"file": p})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0060", "{}", e.message);
    assert!(
        e.message.contains("at_um = 100 um")
            && e.message
                .contains("from the inner edge of the corner at 60.5 um"),
        "{}",
        e.message
    );
}

#[test]
fn several_decided_corners_need_a_name_at_the_grid_and_none_is_flp0101() {
    let (mut ctx, reg, dir) = design();
    // The library decides three corner cells (`tcorner`, `tcornerh` and `tcorner2`), so the file
    // names one: the grid of the right guide starts at the inner edge of its corner, so reading
    // the rules is where the corner is needed (`PIN0068`).
    let cells = r#"fillers = ["tfill20", "tfill5", "tfill1"]"#;
    let p = dir.path().join("rules.toml");
    std::fs::write(&p, format!("{}{RING}", head(cells))).unwrap();
    let e = run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0068", "{}", e.message);
    for w in [
        "several corner cells",
        "tcorner",
        "tcorner2",
        "io_cells corner",
    ] {
        assert!(e.message.contains(w), "{w}: {}", e.message);
    }
    // Two guides with rules that do not meet need no corner, and a ring with the corner named
    // finishes; `corners = false` leaves it out.
    let (mut ctx, reg, dir) = placed(CELLS);
    let out = finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": false, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert_eq!(out["corners"], 0);
    // The corner of the stored rules is no longer a library corner: named wrongly it is `PIN0051`.
    let bad = format!(
        "{}{RING}",
        head("corner = \"sky130_fd_sc_hd__buf_1\"\nfillers = [\"tfill20\"]")
    );
    let p = dir.path().join("core.toml");
    std::fs::write(&p, bad).unwrap();
    let e = run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0051", "{}", e.message);
    assert!(
        e.message
            .contains("io_cells corner names sky130_fd_sc_hd__buf_1")
            && e.message.contains("cell of the core rows"),
        "{}",
        e.message
    );
}

#[test]
fn no_fillers_is_flp0103() {
    let (mut ctx, reg, dir) = design();
    let cells = r#"corner = "tcorner""#;
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(cells)),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0103",
        &["io_cells fillers"],
    );
}

#[test]
fn a_pad_that_is_not_placed_is_flp0098() {
    let (mut ctx, reg, dir) = design();
    let text = format!("{}{RING}", head(CELLS));
    let p = dir.path().join("rules.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0098",
        &["pa0 is not placed", "place_pads"],
    );
    // A supply pad that is not made is its own code.
    let (mut ctx, reg, dir) = design();
    let text = format!("{}{RING}", head(CELLS));
    let p = dir.path().join("rules.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let id = sc_core::id::InstId::new(find(&ctx, "vdd0").unwrap());
    let mut tx = ctx.db.begin();
    tx.delete_inst(id).unwrap();
    let _ = tx.commit("test delete");
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0122",
        &["supply pad vdd0 is not made", "place_pads"],
    );
}

#[test]
fn pads_on_opposite_guides_have_no_corner_and_two_runs() {
    let (mut ctx, reg, dir) = design();
    // The pads of `b` and `c` move to the top guide: the bottom and the top guide have pads, so no
    // two guides that have pads meet.
    let text = format!(
        "{}{}",
        head(CELLS),
        RING.replace("guide = \"right\"", "guide = \"top\"")
    );
    rules(&mut ctx, &reg, dir.path(), &text);
    let out = all(&mut ctx, &reg);
    assert_eq!(out["corners"], 0);
    assert_eq!(out["runs"], 2);
    assert_eq!(out["guides"], json!(["bottom", "top"]));
    // Each guide is filled from end to end, 400 um with the pads in it.
    assert_eq!(at(&ctx, "io_fill_bottom_0").0, (0, 0));
    assert_eq!(at(&ctx, "io_fill_bottom_380000").0, (380_000, 0));
    assert_eq!(at(&ctx, "io_fill_top_0").0, (380_000, 340_000));
    assert!(find(&ctx, "io_corner_bottom_right").is_none());
}

#[test]
fn the_terminal_of_a_pad_port_is_on_its_pad_and_the_edge_pin_is_gone() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    // A pin of the pad port `a[0]` on the die edge, as an earlier pin step could have left it.
    {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let top = d.top.unwrap();
        let port = d
            .module_ports(top)
            .into_iter()
            .find(|&p| d.port_names(p).0 == "a[0]")
            .unwrap();
        drop(snap);
        let mut tx = ctx.db.begin();
        let pin = tx.add_io_pin(sc_core::id::PortId::new(port)).unwrap();
        tx.place_io_pin(
            pin,
            sc_core::geom::Point { x: 0, y: 5000 },
            Orient::N,
            PlaceStatus::Fixed,
        )
        .unwrap();
        let _ = tx.commit("test pin");
    }
    all(&mut ctx, &reg);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let top = d.top.unwrap();
    let pin_of = |name: &str| {
        let port = d
            .module_ports(top)
            .into_iter()
            .find(|&p| d.port_names(p).0 == name)
            .unwrap();
        d.io_pins_of(sc_core::id::PortId::new(port))
    };
    // pa0 is at 40 um on the bottom guide, turned S: its pad pin (5, 40) to (25, 55) lands at
    // (45, 5) to (65, 20) um, centre (55, 12.5) um.
    let pins = pin_of("a[0]");
    assert_eq!(pins.len(), 1, "the old pin is gone, one terminal is there");
    let i = pins[0].raw();
    assert_eq!(
        *d.io_pins.at.get(i),
        sc_core::geom::Point {
            x: 55_000,
            y: 12_500
        }
    );
    let s = *d.io_pins.shape.get(i);
    assert_eq!(
        (s.lo.x, s.lo.y, s.hi.x, s.hi.y),
        (-10_000, -7_500, 10_000, 7_500)
    );
    assert_eq!(*d.io_pins.status.get(i), PlaceStatus::Fixed);
    // The port without a pad has none.
    assert_eq!(pin_of("y").len(), 0);
    // A pad port of the right guide: pb at 100 um turned E.
    assert_eq!(pin_of("b").len(), 1);
}

#[test]
fn bond_pads_sit_on_the_pad_pins_and_carry_the_terminals() {
    let (mut ctx, reg, _dir) = placed(&format!("{CELLS}\nbond_pad = \"tbond\""));
    let out = finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": true, "connect": true}),
    )
    .unwrap();
    assert_eq!(out["bond_pads"], 4);
    // pa0: pad pin centre at (55, 12.5) um, bond pad 10 by 10 um turned S, lower-left at
    // (50, 7.5) um.
    assert_eq!(
        at(&ctx, "io_bond_pa0"),
        ((50_000, 7_500), Orient::S, PlaceStatus::Fixed)
    );
    // A bond pad is physical only: it gets no pin row on the net of the port, so the timer and
    // the router see the port net as it was, and the terminal is its pin shape.
    assert!(net_of(&ctx, "pa0", "PAD").is_some());
    assert_eq!(net_of(&ctx, "io_bond_pa0", "PAD"), None);
    assert!(
        ring_of(&ctx)
            .iter()
            .all(|r| r.cells.iter().all(|c| !c.starts_with("io_bond_")))
    );
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let port = d
        .module_ports(d.top.unwrap())
        .into_iter()
        .find(|&p| d.port_names(p).0 == "a[0]")
        .unwrap();
    let pins = d.io_pins_of(sc_core::id::PortId::new(port));
    assert_eq!(
        *d.io_pins.at.get(pins[0].raw()),
        sc_core::geom::Point {
            x: 55_000,
            y: 12_500
        }
    );
    let s = *d.io_pins.shape.get(pins[0].raw());
    assert_eq!(
        (s.lo.x, s.hi.x, s.lo.y, s.hi.y),
        (-5_000, 5_000, -5_000, 5_000)
    );
    drop(snap);
    // No bond pad cell named: a note, no bond pad.
    let (mut ctx2, reg2, _d2) = placed(CELLS);
    let out = finish(
        &mut ctx2,
        &reg2,
        json!({"fill": false, "corners": false, "bond_pads": true, "connect": false}),
    )
    .unwrap();
    assert_eq!(out["bond_pads"], 0);
    assert!(codes(&mut ctx2).contains(&"FLP0119".to_owned()));
}

/// The ring nets stored in the record.
pub(crate) fn ring_of(ctx: &Ctx) -> Vec<sc_pins::RingRun> {
    let snap = ctx.db.snapshot();
    sc_pins::record_of(&snap.design).unwrap().ring.clone()
}

/// The number of pin rows and of nets of the design.
fn pins_and_nets(ctx: &Ctx) -> (usize, usize) {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let pins = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.pins_of(sc_core::id::InstId::new(i)).len())
        .sum();
    let nets = (0..d.nets.len()).filter(|&i| *d.nets.alive.get(i)).count();
    (pins, nets)
}

#[test]
fn the_ring_nets_are_a_rule_of_the_record_and_make_no_pin_row_and_no_net() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    let before = pins_and_nets(&ctx);
    let out = all(&mut ctx, &reg);
    // Nothing the netlist, the router, the timer or the writers see: no pin row, no net.
    assert_eq!(pins_and_nets(&ctx), before);
    assert_eq!(net_of(&ctx, "vdd0", "VDD"), None);
    assert_eq!(net_of(&ctx, "pc", "VDD"), None);
    assert_eq!(net_of(&ctx, "io_corner_bottom_right", "VDD"), None);
    // One run (the corner joins the guides), named by its lowest then leftmost cell.
    let ring = ring_of(&ctx);
    assert_eq!(ring.len(), 1);
    assert_eq!(out["runs"], 1);
    assert_eq!(ring[0].name, "io_fill_bottom_0");
    // The cells: the four pads, the two supply pads, the corner and the 29 fillers.
    assert_eq!(ring[0].cells.len(), 36);
    for c in [
        "pa0",
        "pa1",
        "pb",
        "pc",
        "vdd0",
        "vss0",
        "io_corner_bottom_right",
    ] {
        assert!(ring[0].cells.iter().any(|x| x == c), "{c}");
    }
    // The rails: `VDD` and `VSS` are listed (the chip nets), the unlisted `VCCX` is cut by the
    // supply pads (they have pins but no `VCCX`, so the chain of the bottom guide ends there)
    // and has a ring net of its own for each of its two segments.
    let segs: Vec<(&str, &str, Vec<&str>)> = ring[0]
        .pins
        .iter()
        .map(|p| {
            (
                p.pin.as_str(),
                p.net.as_str(),
                p.cells.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    // In the order of the boxes: lowest, then leftmost.
    let all_cells = vec![
        "pa0",
        "pa1",
        "vdd0",
        "vss0",
        "io_corner_bottom_right",
        "pb",
        "pc",
    ];
    assert_eq!(
        segs,
        [
            ("VCCX", "pa0.VCCX_RING", vec!["pa0", "pa1"]),
            ("VCCX", "pb.VCCX_RING", vec!["pb", "pc"]),
            ("VDD", "VDD", all_cells.clone()),
            ("VSS", "VSS", all_cells),
        ]
    );
    assert_eq!(out["rails"], 4);
    let notes = codes(&mut ctx);
    assert_eq!(
        notes.iter().filter(|c| *c == "FLP0128").count(),
        1,
        "{notes:?}"
    );
    // A second run gives the same rule.
    all(&mut ctx, &reg);
    assert_eq!(ring_of(&ctx), ring);
    // `connect = false` stores none, and forgets the earlier ones.
    finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert_eq!(ring_of(&ctx), []);
}

#[test]
fn io_write_def_states_the_ring_nets_in_specialnets_only() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let out = dir.path().join("ring.def");
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": out.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    let special = &text[text.find("SPECIALNETS").unwrap()..text.find("END SPECIALNETS").unwrap()];
    // The listed rails are the chip nets, with the pins of the cells that have them, power and
    // ground by the LEF use; `vdd0`, `pc` and the corner have VDD.
    let vdd = special.lines().find(|l| l.contains(" - VDD ")).unwrap();
    for c in [
        "( vdd0 VDD )",
        "( pc VDD )",
        "( pa0 VDD )",
        "( io_corner_bottom_right VDD )",
    ] {
        assert!(vdd.contains(c), "{c}: {vdd}");
    }
    assert!(vdd.ends_with("+ USE POWER ;"), "{vdd}");
    let vss = special.lines().find(|l| l.contains(" - VSS ")).unwrap();
    assert!(
        vss.contains("( vss0 VSS )") && vss.ends_with("+ USE GROUND ;"),
        "{vss}"
    );
    assert!(
        special.contains(" - pa0.VCCX_RING ( pa0 VCCX ) ( pa1 VCCX ) + USE POWER ;")
            && special.contains(" - pb.VCCX_RING ( pb VCCX ) ( pc VCCX ) + USE POWER ;"),
        "{special}"
    );
    // Not in NETS: the nets are no nets of the design.
    let nets = &text[text.find("\nNETS ").unwrap()..text.find("END NETS").unwrap()];
    assert!(!nets.contains("VDD") && !nets.contains("_RING"), "{nets}");
    // Without the ring nets the section is gone.
    finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": out.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    assert!(
        !std::fs::read_to_string(&out)
            .unwrap()
            .contains("SPECIALNETS")
    );
}

#[test]
fn a_cell_that_is_gone_makes_the_stored_ring_stale_when_the_def_is_written() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    let id = sc_core::id::InstId::new(find(&ctx, "io_fill_bottom_0").unwrap());
    let mut tx = ctx.db.begin();
    tx.delete_inst(id).unwrap();
    let _ = tx.commit("test delete");
    let out = dir.path().join("stale.def");
    let e = run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": out.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0129", "{}", e.message);
    assert!(
        e.message
            .contains("the stored run io_fill_bottom_0 is the run io_fill_bottom_20000 now"),
        "{}",
        e.message
    );
}

#[test]
fn a_filler_is_turned_by_its_bond_side() {
    // As drawn with the pad side north (the default of cells with no pad pin and no side), the
    // fillers take the orientation of the pads: `S` on the bottom guide, `E` on the right.
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    assert_eq!(at(&ctx, "io_fill_bottom_0").1, Orient::S);
    assert_eq!(at(&ctx, "io_fill_right_60000").1, Orient::E);
    // Drawn the other way (the bond pad side south, as the IHP cells are): `N` and `W`.
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(&format!("{CELLS}\nbond_side = \"south\""))),
    );
    all(&mut ctx, &reg);
    assert_eq!(at(&ctx, "io_fill_bottom_0").1, Orient::N);
    assert_eq!(at(&ctx, "io_fill_right_60000").1, Orient::W);
}

#[test]
fn a_filler_whose_side_cannot_be_told_and_whose_rails_are_not_symmetric_is_flp0127() {
    let (mut ctx, reg, dir) = design();
    // `tfillr` has one rail shape off the middle in x and in y, in the same proportion: no side
    // is clear, and the cell turned is not the cell as drawn.
    let cells = "corner = \"tcorner\"\nfillers = [\"tfillr\", \"tfill5\", \"tfill1\"]";
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(cells)),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0127",
        &["filler tfillr", "io_cells bond_side"],
    );
    // Named, the side is known and the finish runs.
    let (mut ctx, reg, dir) = design();
    let cells = "corner = \"tcorner\"\nfillers = [\"tfillr\", \"tfill5\", \"tfill1\"]\nbond_side = \"north\"";
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(cells)),
    );
    let out = all(&mut ctx, &reg);
    assert!(out["fillers"].as_u64().unwrap() > 0);
}

#[test]
fn fill_uses_the_fewest_fillers() {
    // Fillers of 4, 3 and 1 um: the gap of 70 um between the pads of the right guide takes
    // sixteen of 4 and two of 3 (18 cells), where the widest first takes seventeen of 4 and two
    // of 1 (19).
    let (mut ctx, reg, dir) = design();
    let cells = "corner = \"tcorner\"\nfillers = [\"tfill4\", \"tfill3\", \"tfill1\"]";
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(cells)),
    );
    all(&mut ctx, &reg);
    let snap = ctx.db.snapshot();
    let made = &sc_pins::record_of(&snap.design).unwrap().made;
    let cell_of = |n: &str| made.iter().find(|m| m.name == n).unwrap().cell.clone();
    assert_eq!(cell_of("io_fill_right_130000"), "tfill4");
    assert_eq!(cell_of("io_fill_right_190000"), "tfill4");
    assert_eq!(cell_of("io_fill_right_194000"), "tfill3");
    assert_eq!(cell_of("io_fill_right_197000"), "tfill3");
    let gap: usize = made
        .iter()
        .filter(|m| m.kind == sc_pins::MadeKind::Filler && m.name.starts_with("io_fill_right_"))
        .filter(|m| {
            let p: i64 = m.name["io_fill_right_".len()..].parse().unwrap();
            (130_000..200_000).contains(&p)
        })
        .count();
    assert_eq!(gap, 18);
}

/// The DEF of the design with its ring nets, or the error it gives.
fn write_def_of(
    ctx: &mut Ctx,
    reg: &sc_app::Registry,
    dir: &Path,
) -> Result<String, sc_api::diag::Diagnostic> {
    let out = dir.join("ring2.def");
    run(
        reg,
        "io.write_def",
        ctx,
        json!({"out": out.display().to_string(), "def_version": "5.8"}),
    )?;
    Ok(std::fs::read_to_string(&out).unwrap())
}

#[test]
fn a_pad_that_moved_makes_the_stored_ring_stale_and_the_def_is_refused() {
    // Finished without fill: the bottom pads and the supply pads are one run.
    let (mut ctx, reg, dir) = placed(CELLS);
    finish(
        &mut ctx,
        &reg,
        json!({"fill": false, "corners": true, "bond_pads": false, "connect": true}),
    )
    .unwrap();
    write_def_of(&mut ctx, &reg, dir.path()).unwrap();
    // pa0 moves 10 um left: it no longer abuts pa1, so the run splits.
    move_to(&mut ctx, "pa0", 30_000, 0);
    let e = write_def_of(&mut ctx, &reg, dir.path()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0129", "{}", e.message);
    assert!(
        e.message
            .contains("the cell pa1 is no longer in the run pa0")
            && e.message.contains("run floorplan.finish_io again"),
        "{}",
        e.message
    );
    // The finish again gives a ring the DEF accepts.
    finish(
        &mut ctx,
        &reg,
        json!({"fill": false, "corners": true, "bond_pads": false, "connect": true}),
    )
    .unwrap();
    write_def_of(&mut ctx, &reg, dir.path()).unwrap();
}

#[test]
fn a_rule_change_after_the_finish_makes_the_stored_ring_stale() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    // The chip net of the core supply is renamed in the rules: the stored rail is on `VDD`.
    let text = format!("{}{RING}", head(CELLS)).replace("\"VDD\"", "\"VDDX\"");
    let p = dir.path().join("renamed.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let e = write_def_of(&mut ctx, &reg, dir.path()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0129", "{}", e.message);
    assert!(
        e.message.contains("the rail ") && e.message.contains(" on VDD "),
        "{}",
        e.message
    );
    all(&mut ctx, &reg);
    let text = write_def_of(&mut ctx, &reg, dir.path()).unwrap();
    assert!(text.contains(" - VDDX "), "{text}");
}

#[test]
fn a_ring_net_is_no_signal_net_and_no_supply_net_of_the_other_polarity() {
    let (mut ctx, reg, dir) = placed(CELLS);
    all(&mut ctx, &reg);
    // A signal net of the top module named like the chip net `VDD`.
    let top = ctx.db.snapshot().design.top.unwrap();
    let mut tx = ctx.db.begin();
    tx.add_net("VDD", top).unwrap();
    let _ = tx.commit("test net");
    let e = write_def_of(&mut ctx, &reg, dir.path()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0131", "{}", e.message);
    assert!(
        e.message.contains("the ring net VDD") && e.message.contains("no supply net"),
        "{}",
        e.message
    );
    // Declared as the supply net of the same polarity, it is the net the ring joins.
    let nets = |vdd: &str, vss: &str| {
        json!({"nets": [
            {"name": "VDD", "use": vdd, "pins": ["VDD"]},
            {"name": "VSS", "use": vss, "pins": ["VSS"]},
        ]})
    };
    run(
        &reg,
        "floorplan.supply_nets",
        &mut ctx,
        nets("power", "ground"),
    )
    .unwrap();
    write_def_of(&mut ctx, &reg, dir.path()).unwrap();
    // As the supply net of the other polarity it would short the grid and the ring (the
    // patterns match no pin: the power grid would refuse the pins of the library).
    let swapped = json!({"nets": [
        {"name": "VDD", "use": "ground", "pins": ["NOPE"]},
        {"name": "VSS", "use": "power", "pins": ["NONE"]},
    ]});
    run(&reg, "floorplan.supply_nets", &mut ctx, swapped).unwrap();
    let e = write_def_of(&mut ctx, &reg, dir.path()).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0132", "{}", e.message);
    assert!(
        e.message
            .contains("the ring net VDD has power pins and is the ground supply net"),
        "{}",
        e.message
    );
}

#[test]
fn a_pad_with_pins_and_no_rail_cuts_the_rail_and_each_side_needs_a_supply_pad() {
    // The pad of `b` draws `VSS` and no `VDD`: it cuts the `VDD` chain, so `pc` on the right
    // guide is a segment of its own and has no supply pad of `VDD`.
    let netlist = NETLIST.replace("tpad pb", "tpadn pb");
    let (mut ctx, reg, dir) = design_with(&netlist);
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(CELLS)),
    );
    all(&mut ctx, &reg);
    let ring = ring_of(&ctx);
    let vdd: Vec<Vec<&str>> = ring[0]
        .pins
        .iter()
        .filter(|p| p.pin == "VDD")
        .map(|p| p.cells.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        vdd,
        [
            vec!["pa0", "pa1", "vdd0", "vss0", "io_corner_bottom_right"],
            vec!["pc"]
        ]
    );
    let nets: Vec<&str> = ring[0]
        .pins
        .iter()
        .filter(|p| p.pin == "VDD")
        .map(|p| p.net.as_str())
        .collect();
    assert_eq!(nets, ["VDD", "VDD"], "both segments are on the chip net");
    let _ = ctx.env.events.take_sorted();
    run(
        &reg,
        "floorplan.pin_check",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    let (d, _) = ctx.env.events.take_sorted();
    let found: Vec<(String, String)> = d
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .filter(|d| d.0 == "FLP0113")
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    let msg = &found[0].1;
    assert!(
        msg.contains("the 1 cells of the rail VDD in the run")
            && msg.contains("have no supply pad for VDD"),
        "{msg}"
    );
}

#[test]
fn the_ring_nets_are_not_joined_across_cells_that_do_not_abut() {
    // Two opposite guides: the two runs share no rail, whatever the names.
    let (mut ctx, reg, dir) = design();
    let text = format!(
        "{}{}",
        head(CELLS),
        RING.replace("guide = \"right\"", "guide = \"top\"")
    );
    rules(&mut ctx, &reg, dir.path(), &text);
    all(&mut ctx, &reg);
    let ring = ring_of(&ctx);
    assert_eq!(ring.len(), 2);
    for r in &ring {
        for seg in &r.pins {
            assert!(seg.cells.iter().all(|c| r.cells.contains(c)), "{}", r.name);
        }
    }
    let vdd_cells: Vec<Vec<String>> = ring
        .iter()
        .flat_map(|r| {
            r.pins
                .iter()
                .filter(|p| p.pin == "VDD")
                .map(|p| p.cells.clone())
        })
        .collect();
    assert_eq!(vdd_cells.len(), 2);
    assert!(vdd_cells[0].iter().all(|c| !vdd_cells[1].contains(c)));
}

#[test]
fn corners_false_with_fill_keeps_the_fill_out_of_the_corner_squares() {
    // The lanes start and end at the corners of the grid, made or not: the bottom guide fills to
    // 340 um, the right guide from 60 um, and no filler overlaps.
    let (mut ctx, reg, _dir) = placed(CELLS);
    let out = finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": false, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert_eq!(out["corners"], 0);
    assert!(find(&ctx, "io_fill_bottom_340000").is_none());
    assert!(find(&ctx, "io_fill_bottom_320000").is_some());
    assert!(find(&ctx, "io_fill_right_0").is_none());
    assert!(find(&ctx, "io_fill_right_60000").is_some());
    let out = run(
        &reg,
        "floorplan.pin_check",
        &mut ctx,
        json!({"require": "report"}),
    )
    .unwrap();
    let codes: Vec<&str> = out["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap())
        .collect();
    assert!(
        !codes.contains(&"FLP0105") && !codes.contains(&"FLP0110"),
        "{codes:?}"
    );
}

#[test]
fn place_pads_after_the_finish_keeps_the_cells_of_the_finish() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    all(&mut ctx, &reg);
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    assert!(find(&ctx, "io_corner_bottom_right").is_some());
    assert_eq!(names_with(&ctx, "io_fill_").len(), 29);
    let snap = ctx.db.snapshot();
    let made = &sc_pins::record_of(&snap.design).unwrap().made;
    assert!(made.iter().any(|m| m.kind == sc_pins::MadeKind::Corner));
    assert_eq!(
        made.iter()
            .filter(|m| m.kind == sc_pins::MadeKind::Filler)
            .count(),
        29
    );
}

#[test]
fn an_instance_with_the_name_of_a_cell_the_finish_makes_is_flp0106() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    let top = ctx.db.snapshot().design.top.unwrap();
    let lib_cell = {
        let snap = ctx.db.snapshot();
        snap.design
            .libs
            .as_deref()
            .unwrap()
            .cell("sky130_fd_sc_hd__buf_1")
            .unwrap()
    };
    let mut tx = ctx.db.begin();
    tx.add_inst(
        "io_corner_bottom_right",
        top,
        sc_db::MasterRef::LibCell(lib_cell),
    )
    .unwrap();
    let _ = tx.commit("test inst");
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0106",
        &["io_corner_bottom_right"],
    );
}

/// Moves instance `name` to `(px, py)` DBU, keeping its orientation and status.
pub(crate) fn move_to(ctx: &mut Ctx, name: &str, px: i32, py: i32) {
    let idx = find(ctx, name).unwrap();
    let (orient, status) = {
        let snap = ctx.db.snapshot();
        (
            *snap.design.insts.orient.get(idx),
            *snap.design.insts.status.get(idx),
        )
    };
    let mut tx = ctx.db.begin();
    tx.place(
        sc_core::id::InstId::new(idx),
        sc_core::geom::Point { x: px, y: py },
        orient,
        status,
    )
    .unwrap();
    let _ = tx.commit("test move");
}

#[test]
fn a_pad_off_its_guide_is_flp0099_and_two_overlapping_pads_are_flp0105() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    // pa0 is moved 10 um up, away from the die edge.
    move_to(&mut ctx, "pa0", 40_000, 10_000);
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0099",
        &["pad a[0] is not on its guide bottom", "outer edge"],
    );
    // On the guide again but past the end of it: pb at 380 um is 30 um long on a guide of 400.
    move_to(&mut ctx, "pa0", 40_000, 0);
    move_to(&mut ctx, "pb", 340_000, 380_000);
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0099",
        &["pad b is not on its guide right", "not inside the guide"],
    );
    // pb back, pa1 over pa0.
    move_to(&mut ctx, "pb", 340_000, 100_000);
    move_to(&mut ctx, "pa1", 60_000, 0);
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
        "FLP0105",
        &["pad a[0] (guide bottom) overlaps pad a[1] (guide bottom)"],
    );
}

#[test]
fn the_grid_of_a_guide_starts_at_the_inner_edge_of_its_corner() {
    // The corner `tcornerh` is 60 um wide and 60.5 um high: the bottom guide, whose start corner
    // (lower left) has no neighbour with pads, starts at 0, the right guide at 60.5 um. Packed
    // pads start there, spread pads stay on that grid and between the corners.
    let cells = r#"corner = "tcornerh"
fillers = ["tfill20", "tfill5", "tfill1"]"#;
    for (spacing, want_b, want_c) in [("packed", 60_500, 90_500), ("even", 153_500, 276_500)] {
        let (mut ctx, reg, dir) = design();
        let text = format!(
            r#"{}
[[io_group]]
name = "bot"
guide = "bottom"
ordered = true
spacing = "packed"
ports = ["a[0]", "a[1]"]

[[io_group]]
name = "rt"
guide = "right"
ordered = true
spacing = "{spacing}"
ports = ["b", "c"]
"#,
            head(cells)
        );
        let p = dir.path().join("grid.toml");
        std::fs::write(&p, text).unwrap();
        run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
        run(
            &reg,
            "floorplan.place_pads",
            &mut ctx,
            json!({"require": "clean"}),
        )
        .unwrap();
        assert_eq!(at(&ctx, "pa0").0, (0, 0), "{spacing}");
        assert_eq!(at(&ctx, "pa1").0, (30_000, 0), "{spacing}");
        assert_eq!(at(&ctx, "pb").0, (340_000, want_b), "{spacing}");
        assert_eq!(at(&ctx, "pc").0, (340_000, want_c), "{spacing}");
        // The pad check counts from the same corner: no pad is off its guide or its grid.
        let out = run(
            &reg,
            "floorplan.pin_check",
            &mut ctx,
            json!({"require": "report"}),
        )
        .unwrap();
        let bad: Vec<&Value> = out["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| ["FLP0098", "FLP0099", "FLP0123"].contains(&v["code"].as_str().unwrap()))
            .collect();
        assert!(bad.is_empty(), "{spacing}: {bad:?}");
    }
}

#[test]
fn bond_side_names_the_side_of_a_supply_pad_that_has_no_pad_pin() {
    // `tsup` has its pins in the south half and no Liberty pad pin, so its bond side is south
    // by its shapes (N on the bottom guide); `bond_side = "north"` overrides the shapes.
    let (ctx, _reg, _dir) = placed(CELLS);
    assert_eq!(at(&ctx, "vdd0").1, Orient::N);
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &format!("{}{RING}", head(&format!("{CELLS}\nbond_side = \"north\""))),
    );
    assert_eq!(at(&ctx, "vdd0").1, Orient::S);
    // A signal pad is not changed: its Liberty-less pad pin is the outer pin.
    assert_eq!(at(&ctx, "pa0").1, Orient::S);
}

#[test]
fn an_even_group_stays_between_the_corners_of_its_guide() {
    // The bottom guide has the lower right corner at its end (60 um wide): the pads spread over
    // 0 to 340 um, 280 um free, so the first is a third of that after the start (93.33 um, on
    // the grid 93 um) and the second two thirds after the first pad (216.67 um, 216 um).
    let cells = r#"corner = "tcornerh"
fillers = ["tfill20", "tfill5", "tfill1"]"#;
    let (mut ctx, reg, dir) = design();
    let text = format!(
        r#"{}
[[io_group]]
name = "bot"
guide = "bottom"
ordered = true
spacing = "even"
ports = ["a[0]", "a[1]"]

[[io_group]]
name = "rt"
guide = "right"
ordered = true
spacing = "packed"
ports = ["b", "c"]
"#,
        head(cells)
    );
    let p = dir.path().join("even.toml");
    std::fs::write(&p, text).unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    run(
        &reg,
        "floorplan.place_pads",
        &mut ctx,
        json!({"require": "clean"}),
    )
    .unwrap();
    assert_eq!(at(&ctx, "pa0").0, (93_000, 0));
    assert_eq!(at(&ctx, "pa1").0, (216_000, 0));
}
