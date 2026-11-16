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
END tcorner2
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
    std::fs::write(&v, NETLIST).unwrap();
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
            "399.5 um",
            "0.5 um",
            "narrowest filler is 1 um",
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
fn several_decided_corners_need_a_name_and_none_is_flp0101() {
    let (mut ctx, reg, dir) = design();
    // The library decides two corner cells (`tcorner` and `tcorner2`), so the file names one.
    let cells = r#"fillers = ["tfill20", "tfill5", "tfill1"]"#;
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
        "FLP0101",
        &[
            "several corner cells",
            "tcorner",
            "tcorner2",
            "io_cells corner",
        ],
    );
    // Without corners nothing is needed.
    finish(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": false, "bond_pads": false, "connect": false}),
    )
    .unwrap();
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
        &[
            "pa0 is not placed",
            "supply pad vdd0 is not made",
            "place_pads",
        ],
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
    // The bond pad is on the net of the port, and the terminal is its pin.
    assert!(net_of(&ctx, "pa0", "PAD").is_some());
    assert_eq!(
        net_of(&ctx, "io_bond_pa0", "PAD"),
        net_of(&ctx, "pa0", "PAD")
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

#[test]
fn the_supply_pins_of_the_ring_are_connected_by_role() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    let out = all(&mut ctx, &reg);
    // The nets VDD and VSS are made: the netlist has none.
    assert_eq!(out["nets_made"], 2);
    let notes = codes(&mut ctx);
    assert_eq!(
        notes.iter().filter(|c| *c == "FLP0109").count(),
        2,
        "{notes:?}"
    );
    // The supply pads, the ring pins of the signal pad pc and the pin of the corner.
    assert_eq!(net_of(&ctx, "vdd0", "VDD").as_deref(), Some("VDD"));
    assert_eq!(net_of(&ctx, "vss0", "VSS").as_deref(), Some("VSS"));
    assert_eq!(net_of(&ctx, "pc", "VDD").as_deref(), Some("VDD"));
    assert_eq!(net_of(&ctx, "pc", "VSS").as_deref(), Some("VSS"));
    assert_eq!(
        net_of(&ctx, "io_corner_bottom_right", "VDD").as_deref(),
        Some("VDD")
    );
    // `connect = false` leaves them.
    let (mut ctx2, reg2, _d2) = placed(CELLS);
    let out = finish(
        &mut ctx2,
        &reg2,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": false}),
    )
    .unwrap();
    assert_eq!(out["connected"], 0);
    assert_eq!(net_of(&ctx2, "vdd0", "VDD"), None);
    // A second run finds them connected and does it again without a note for the nets.
    let out = all(&mut ctx, &reg);
    assert_eq!(out["nets_made"], 0);
}

#[test]
fn a_supply_pin_on_another_net_is_flp0108() {
    let (mut ctx, reg, _dir) = placed(CELLS);
    // Put the ring pin VDD of pc on the net of port `a[1]`.
    {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let pc = sc_core::id::InstId::new(find(&ctx, "pc").unwrap());
        let pa1 = sc_core::id::InstId::new(find(&ctx, "pa1").unwrap());
        let net = d
            .pins_of(pa1)
            .into_iter()
            .find_map(|p| *d.pins.net.get(p.raw()))
            .unwrap()
            .raw();
        // The netlist reader made the pin, unconnected.
        let pin = d
            .pins_of(pc)
            .into_iter()
            .find(|p| d.name(*d.pins.port.get(p.raw())) == "VDD")
            .unwrap();
        drop(snap);
        let mut tx = ctx.db.begin();
        tx.connect(pin, Some(sc_core::id::NetId::new(net))).unwrap();
        let _ = tx.commit("test connect");
    }
    assert!(
        net_of(&ctx, "pc", "VDD").is_some(),
        "the test connection is there"
    );
    fails(
        &mut ctx,
        &reg,
        json!({"fill": true, "corners": true, "bond_pads": false, "connect": true}),
        "FLP0108",
        &["pin VDD of pc", "not on VDD", "core_power"],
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
