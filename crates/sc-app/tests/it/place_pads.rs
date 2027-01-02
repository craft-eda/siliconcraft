//! `floorplan.place_pads` on a sky130 hd library with small test pads (needs `SC_SKY130_HD`),
//! and on the pinned `sky130_ef_io` library (needs `SC_SKY130_IO` too).
//!
//! The test pads are 30 um wide and 60 um deep with their bond pad shape in the north half (`tpad`),
//! a supply pad of 20 by 60 um with its pins in the south half (`tsup`), and two cells that have
//! no clear outer pin or bond side. The die is 400 by 400 um at (0, 0), so a guide is 400 um long.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use craft_core::geom::Orient;
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, standard};

pub(crate) const PAD_LEF: &str = "VERSION 5.8 ;
MACRO tpad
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
END tpad
MACRO tsup
  CLASS PAD POWER ;
  ORIGIN 0 0 ;
  SIZE 20 BY 60 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 8 20 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 12 5 20 20 ;
    END
  END VSS
END tsup
MACRO tsup2
  CLASS PAD POWER ;
  ORIGIN 0 0 ;
  SIZE 20 BY 60 ;
  PIN VDD
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met2 ;
        RECT 0 5 8 20 ;
    END
  END VDD
  PIN VSS
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met2 ;
        RECT 12 5 20 20 ;
    END
  END VSS
END tsup2
MACRO ttwo
  CLASS PAD INOUT ;
  ORIGIN 0 0 ;
  SIZE 30 BY 60 ;
  PIN A
    DIRECTION INOUT ;
    PORT
      LAYER met2 ;
        RECT 5 40 25 55 ;
    END
  END A
  PIN B
    DIRECTION INOUT ;
    PORT
      LAYER met2 ;
        RECT 5 5 25 20 ;
    END
  END B
END ttwo
MACRO tmid
  CLASS PAD INPUT ;
  ORIGIN 0 0 ;
  SIZE 30 BY 60 ;
  PIN PAD
    DIRECTION INPUT ;
    PORT
      LAYER met2 ;
        RECT 10 25 20 35 ;
    END
  END PAD
END tmid
END LIBRARY
";

fn sclib(reg: &sc_app::Registry, dir: &Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("pads.lef");
    std::fs::write(&lef, PAD_LEF).unwrap();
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

/// Pads on `a[0]` to `a[3]`, `b` and `c`; the port `y` has no pad.
const NETLIST: &str = "module top (a, b, c, y);
  input [3:0] a;
  input b;
  input c;
  output y;
  tpad pa0 (.PAD(a[0]));
  tpad pa1 (.PAD(a[1]));
  tpad pa2 (.PAD(a[2]));
  tpad pa3 (.PAD(a[3]));
  tpad pb (.PAD(b));
  tpad pc (.PAD(c));
  sky130_fd_sc_hd__buf_1 g (.A(a[0]), .X(y));
endmodule
";

/// A design with the pad netlist `v` and the die of 400 by 400 um, rules not yet read.
fn design_with(netlist: &str, init: bool) -> (Ctx, sc_app::Registry, tempfile::TempDir) {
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
    if init {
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
    }
    let _ = ctx.env.events.take_sorted();
    (ctx, reg, dir)
}

fn design() -> (Ctx, sc_app::Registry, tempfile::TempDir) {
    design_with(NETLIST, true)
}

/// The head of every rule file: grid 1 um, pad at the die edge, one supply cell for both roles.
const HEAD: &str = r#"
[io]
offset_um = 0.0
slot_um = 1.0

[io_cells]
core_power = "tsup"
core_ground = "tsup"

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"

[io_ring_nets]
VDD = "VDD"
VSS = "VSS"
"#;

fn rules(ctx: &mut Ctx, reg: &sc_app::Registry, dir: &Path, body: &str) {
    let p = dir.join("rules.toml");
    std::fs::write(&p, format!("{HEAD}{body}")).unwrap();
    run(reg, "floorplan.pin_rules", ctx, json!({"file": p})).unwrap();
    let _ = ctx.env.events.take_sorted();
}

fn find(ctx: &Ctx, name: &str) -> u32 {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

/// The lower-left corner in DBU, the orientation and the status of an instance.
fn at(ctx: &Ctx, name: &str) -> ((i32, i32), Orient, PlaceStatus) {
    let i = find(ctx, name);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (
        (*d.insts.x.get(i), *d.insts.y.get(i)),
        *d.insts.orient.get(i),
        *d.insts.status.get(i),
    )
}

fn place(
    ctx: &mut Ctx,
    reg: &sc_app::Registry,
    p: Value,
) -> Result<Value, craft_api::diag::Diagnostic> {
    run(reg, "floorplan.place_pads", ctx, p)
}

fn fails(ctx: &mut Ctx, reg: &sc_app::Registry, p: Value, code: &str, words: &[&str]) {
    let epoch = ctx.db.snapshot().epoch;
    let e = place(ctx, reg, p).unwrap_err();
    assert_eq!(e.code().as_str(), code, "{}", e.message);
    for w in words {
        assert!(e.message.contains(w), "{w} is not in: {}", e.message);
    }
    assert_eq!(ctx.db.snapshot().epoch, epoch, "{code} changed the design");
}

fn codes(ctx: &mut Ctx) -> Vec<String> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

/// The rules of all six pad ports: the bottom group of the tests and `rest` for the others.
fn all_pads(bottom: &str, rest: &str) -> String {
    format!("{bottom}{rest}")
}

const REST_TOP: &str = r#"
[[io_group]]
name = "rest"
guide = "top"
ports = ["a[3]", "b", "c"]
ordered = true
spacing = "packed"
"#;

const BOTTOM: &str = r#"
[[io_group]]
name = "g0"
guide = "bottom"
ports = ["a[2]", "a[0]", "a[1]"]
ordered = true
spacing = "packed"
from_um = 10.0

[[io_supply]]
name = "vdd0"
role = "core_power"
guide = "bottom"
after = "a[0]"

[[io_supply]]
name = "vss0"
role = "core_ground"
guide = "bottom"
after = "vdd0"
"#;

#[test]
fn packed_group_and_supply_chain_after_a_pad() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(out["placed"], 6);
    assert_eq!(out["created"], 2);
    assert_eq!(out["guides"], json!(["bottom", "top"]));
    // Bottom, `S`: a[2] from 10, then the cluster of a[0] (30) with vdd0 (20) and vss0 (20)
    // right after it, then a[1].
    let fixed = PlaceStatus::Fixed;
    assert_eq!(at(&ctx, "pa2"), ((10_000, 0), Orient::S, fixed));
    assert_eq!(at(&ctx, "pa0"), ((40_000, 0), Orient::S, fixed));
    assert_eq!(at(&ctx, "vdd0"), ((70_000, 0), Orient::N, fixed));
    assert_eq!(at(&ctx, "vss0"), ((90_000, 0), Orient::N, fixed));
    assert_eq!(at(&ctx, "pa1"), ((110_000, 0), Orient::S, fixed));
    // Top, `N`: the group goes from the right end, 30 um each: x = 400 - pos - 30.
    assert_eq!(at(&ctx, "pa3"), ((370_000, 340_000), Orient::FN, fixed));
    assert_eq!(at(&ctx, "pb"), ((340_000, 340_000), Orient::FN, fixed));
    assert_eq!(at(&ctx, "pc"), ((310_000, 340_000), Orient::FN, fixed));
    // The pins of a supply pad are connected to nothing.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let i = find(&ctx, "vdd0");
    assert_eq!(
        d.pins_of(craft_core::id::InstId::new(i)),
        Vec::<craft_core::id::PinId>::new()
    );
}

#[test]
fn even_and_pitch_spacing_and_every_guide() {
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        r#"
[[io_group]]
name = "e"
guide = "top"
ports = ["a[0]", "a[1]"]
ordered = true
spacing = "even"

[[io_group]]
name = "p"
guide = "right"
ports = ["a[2]", "a[3]", "b"]
ordered = true
spacing = "pitch"
pitch_um = 50.0
from_um = 20.0

[[io_pad]]
port = "c"
guide = "left"
at_um = 100.0
"#,
    );
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(out["guides"], json!(["right", "top", "left"]));
    let fixed = PlaceStatus::Fixed;
    // Even on the top guide: two pads of 30 in 400, gaps of 340 / 3 = 113.33 um, rounded down to
    // the grid: pad starts at 113 and 113 + 113.33 + 30 + ... = 256.
    assert_eq!(at(&ctx, "pa0"), ((257_000, 340_000), Orient::FN, fixed));
    assert_eq!(at(&ctx, "pa1"), ((114_000, 340_000), Orient::FN, fixed));
    // Pitch on the right guide, `E`: y = 20, 70, 120; x = 400 - 60.
    assert_eq!(at(&ctx, "pa2"), ((340_000, 20_000), Orient::E, fixed));
    assert_eq!(at(&ctx, "pa3"), ((340_000, 70_000), Orient::E, fixed));
    assert_eq!(at(&ctx, "pb"), ((340_000, 120_000), Orient::E, fixed));
    // Absolute on the left guide, `W`: from the top, y = 400 - 100 - 30.
    assert_eq!(at(&ctx, "pc"), ((0, 270_000), Orient::FE, fixed));
}

#[test]
fn offset_moves_the_ring_in_and_supply_pads_turn_the_other_way() {
    let (mut ctx, reg, dir) = design();
    let p = dir.path().join("rules.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            HEAD.replace("offset_um = 0.0", "offset_um = 5.0"),
            r#"
[[io_group]]
name = "top"
guide = "top"
ports = ["a[0]", "a[1]", "a[2]"]
ordered = true
spacing = "packed"

[[io_group]]
name = "left"
guide = "left"
ports = ["a[3]", "b", "c"]
ordered = true
spacing = "packed"

[[io_supply]]
name = "vdd_t"
role = "core_power"
guide = "top"
at_um = 300.0

[[io_supply]]
name = "vdd_r"
role = "core_power"
guide = "right"
at_um = 300.0

[[io_supply]]
name = "vdd_b"
role = "core_power"
guide = "bottom"
at_um = 300.0

[[io_supply]]
name = "vdd_l"
role = "core_power"
guide = "left"
at_um = 300.0
"#
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    let fixed = PlaceStatus::Fixed;
    // The pad is 60 deep at 5 um from the edge: the top pads start at y = 400 - 5 - 60.
    assert_eq!(at(&ctx, "pa0"), ((370_000, 335_000), Orient::FN, fixed));
    assert_eq!(at(&ctx, "pa3"), ((5_000, 370_000), Orient::FE, fixed));
    // The supply pad has its pins in the south half, so it is turned the other way: the pad of
    // the bottom guide stays `N`, the top guide `S`, the right `W` and the left `E`.
    assert_eq!(at(&ctx, "vdd_b"), ((300_000, 5_000), Orient::N, fixed));
    assert_eq!(at(&ctx, "vdd_t"), ((80_000, 335_000), Orient::FS, fixed));
    assert_eq!(at(&ctx, "vdd_r"), ((335_000, 300_000), Orient::W, fixed));
    assert_eq!(at(&ctx, "vdd_l"), ((5_000, 80_000), Orient::FW, fixed));
}

#[test]
fn a_ring_on_two_opposite_sides_only() {
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        r#"
[[io_group]]
name = "b"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]"]
ordered = true
spacing = "even"

[[io_group]]
name = "t"
guide = "top"
ports = ["a[3]", "b", "c"]
ordered = true
spacing = "even"
"#,
    );
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(out["guides"], json!(["bottom", "top"]));
    assert_eq!(out["created"], 0);
    // Even: 3 pads of 30 in 400, gaps of 310 / 4 = 77.5 um, rounded down to the grid.
    let xs: Vec<i32> = ["pa0", "pa1", "pa2"]
        .iter()
        .map(|n| at(&ctx, n).0.0)
        .collect();
    assert_eq!(xs, [77_000, 185_000, 292_000]);
    assert_eq!(at(&ctx, "pc").0.0, 400_000 - 292_000 - 30_000);
    // No pad on the sides: the left and right guides hold nothing.
    for n in ["pa0", "pa3"] {
        let ((x, _), _, _) = at(&ctx, n);
        assert!((0..400_000).contains(&x));
    }
}

#[test]
fn the_guides_param_places_only_those_guides() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    let out = place(
        &mut ctx,
        &reg,
        json!({"guides": ["top"], "require": "clean"}),
    )
    .unwrap();
    assert_eq!(out["guides"], json!(["top"]));
    assert_eq!(out["created"], 0);
    // The bottom pads were not touched: they are still unplaced.
    assert_eq!(at(&ctx, "pa0").2, PlaceStatus::Unplaced);
    assert_eq!(at(&ctx, "pb").2, PlaceStatus::Fixed);
    fails(
        &mut ctx,
        &reg,
        json!({"guides": ["diagonal"], "require": "clean"}),
        "FLP0091",
        &["diagonal", "not a guide", "bottom, top"],
    );
    fails(
        &mut ctx,
        &reg,
        json!({"guides": ["left"], "require": "clean"}),
        "FLP0091",
        &["left", "a guide without I/O rules"],
    );
}

#[test]
fn a_guide_that_does_not_fit_or_overlaps_is_an_error_with_numbers() {
    // Four pads of 30 um from 300 um need 120 um; the guide has 100 um left.
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &all_pads(
            r#"
[[io_group]]
name = "tight"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]"]
ordered = true
spacing = "packed"
from_um = 300.0
"#,
            r#"
[[io_group]]
name = "rest"
guide = "top"
ports = ["b", "c"]
ordered = true
spacing = "packed"
"#,
        ),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0085",
        &[
            "io_group tight",
            "guide bottom",
            "need 120 um",
            "interval has 100 um",
        ],
    );
    // Report: the top guide is placed, the bottom keeps its (unplaced) pads, one note counts.
    let out = place(&mut ctx, &reg, json!({"require": "report"})).unwrap();
    assert_eq!(out["guides"], json!(["top"]));
    assert_eq!(out["skipped"], json!(["bottom"]));
    assert_eq!(codes(&mut ctx), ["FLP0088"]);
    assert_eq!(at(&ctx, "pa0").2, PlaceStatus::Unplaced);
    assert_eq!(at(&ctx, "pb").2, PlaceStatus::Fixed);
}

#[test]
fn overlapping_and_outside_pads_are_errors() {
    let (mut ctx, reg, dir) = design();
    let rest = r#"
[[io_group]]
name = "rest"
guide = "top"
ports = ["a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "packed"
"#;
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &all_pads(
            r#"
[[io_pad]]
port = "a[0]"
guide = "bottom"
at_um = 10.0

[[io_pad]]
port = "a[1]"
guide = "bottom"
at_um = 20.0
"#,
            rest,
        ),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0086",
        &[
            "1 overlapping pads on guide bottom",
            "a[0] (from 10 um)",
            "a[1] (from 20 um, 30 um wide)",
        ],
    );
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &all_pads(
            r#"
[[io_pad]]
port = "a[0]"
guide = "bottom"
at_um = 390.0

[[io_pad]]
port = "a[1]"
guide = "bottom"
at_um = 10.0
"#,
            rest,
        ),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0087",
        &[
            "1 pads are not inside guide bottom (0 to 400 um)",
            "a[0] at 390 um to 420 um",
        ],
    );
    // Touching pads do not overlap.
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &all_pads(
            r#"
[[io_pad]]
port = "a[0]"
guide = "bottom"
at_um = 10.0

[[io_pad]]
port = "a[1]"
guide = "bottom"
at_um = 40.0
"#,
            rest,
        ),
    );
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
}

#[test]
fn port_and_pad_mismatches_are_errors() {
    let (mut ctx, reg, dir) = design();
    // A rule for `y`, which has no pad.
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]", "b", "c", "y"]
ordered = true
spacing = "packed"
"#,
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0080",
        &["port y (guide bottom)", "no outer pin of a signal pad"],
    );
    // No rule for `b` and `c`.
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]"]
ordered = true
spacing = "packed"
"#,
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0081",
        &[
            "2 pad ports have no I/O rule: b, c",
            "no automatic pad order",
        ],
    );
    // An unordered group.
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        &all_pads(
            r#"
[[io_group]]
name = "free"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]"]
ordered = false
spacing = "packed"
"#,
            r#"
[[io_pad]]
port = "b"
guide = "top"
at_um = 0.0

[[io_pad]]
port = "c"
guide = "top"
at_um = 100.0
"#,
        ),
    );
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0084",
        &["io_group free on guide bottom", "not ordered"],
    );
}

#[test]
fn a_stored_rule_whose_port_is_gone() {
    // A port that is deleted after the rules were set.
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    let port = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let top = d.top.unwrap();
        d.module_ports(top)
            .into_iter()
            .find(|&p| d.port_names(p).0 == "c")
            .unwrap()
    };
    let mut t = ctx.db.begin();
    t.delete_port(craft_core::id::PortId::new(port)).unwrap();
    let _ = t.commit("drop c");
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "PIN0009",
        &["name the port c", "no longer has"],
    );
}

#[test]
fn no_rules_no_die_and_a_pad_cell_without_a_clear_pin_or_side() {
    // No rule file at all.
    let (mut ctx, reg, _dir) = design();
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0090",
        &["no I/O rules"],
    );
    // Rules but no die.
    let (mut ctx, reg, dir) = design_with(NETLIST, false);
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0092",
        &["no die"],
    );
    // A pad with two pins and no Liberty marker.
    let two = NETLIST.replace("tpad pb (.PAD(b));", "ttwo pb (.A(b));");
    let (mut ctx, reg, dir) = design_with(&two, true);
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0082",
        &["pad instance pb", "ttwo", "2 signal pins"],
    );
    // A pad whose pin is in the middle of the cell.
    let mid = NETLIST.replace("tpad pb (.PAD(b));", "tmid pb (.PAD(b));");
    let (mut ctx, reg, dir) = design_with(&mid, true);
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0093",
        &["pad instance pb", "tmid", "do not lie on one side"],
    );
}

#[test]
fn a_net_with_two_ports_or_two_pads_is_ambiguous() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    let (port_y, net_c, pin_pb) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let top = d.top.unwrap();
        let port = |n: &str| {
            craft_core::id::PortId::new(
                d.module_ports(top)
                    .into_iter()
                    .find(|&p| d.port_names(p).0 == n)
                    .unwrap(),
            )
        };
        let net = d.ports.net_of(port("c")).unwrap();
        let pb = craft_core::id::InstId::new(find(&ctx, "pb"));
        (port("y"), net, d.pins_of(pb)[0])
    };
    // `y` joins the net of `c`: the pad pc has two ports.
    let mut t = ctx.db.begin();
    t.connect_port(port_y, Some(net_c)).unwrap();
    let _ = t.commit("alias");
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0083",
        &["pad instance pc", "2 top ports", "a pad has one port"],
    );
    // The pad `pb` joins the same net: now a port reaches two pads (and the net has two ports,
    // which is found first, so give `y` back its own net first).
    let mut t = ctx.db.begin();
    t.connect_port(port_y, None).unwrap();
    t.connect(pin_pb, Some(net_c)).unwrap();
    let _ = t.commit("second pad");
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0083",
        &["port c reaches the outer pins of two pads", "pb", "pc"],
    );
}

#[test]
fn the_default_require_is_clean_with_a_note_and_the_run_is_repeatable_for_signal_pads() {
    let (mut ctx, reg, dir) = design();
    rules(
        &mut ctx,
        &reg,
        dir.path(),
        r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "even"
"#,
    );
    let out = place(&mut ctx, &reg, json!({})).unwrap();
    assert_eq!(out["placed"], 6);
    assert_eq!(codes(&mut ctx), ["FLP0089"]);
    let first = at(&ctx, "pa0");
    // Pads without a supply pad can be placed again, at the same place.
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(at(&ctx, "pa0"), first);
}

#[test]
fn place_pins_leaves_pad_ports_alone() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    // A pin that is not fixed on a pad port stays too: the step does not remove it.
    let port = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let top = d.top.unwrap();
        d.module_ports(top)
            .into_iter()
            .find(|&p| d.port_names(p).0 == "b")
            .unwrap()
    };
    let mut t = ctx.db.begin();
    let pin = t.add_io_pin(craft_core::id::PortId::new(port)).unwrap();
    t.place_io_pin(
        pin,
        craft_core::geom::Point { x: 1000, y: 0 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("a pin on a pad port");
    let out = run(
        &reg,
        "floorplan.place_pins",
        &mut ctx,
        json!({"method": "nearest", "anchor": "net"}),
    )
    .unwrap();
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let pins: Vec<String> = (0..d.io_pins.len())
        .filter(|&i| *d.io_pins.alive.get(i))
        .map(|i| d.port_names(d.io_pins.port.get(i).raw()).0)
        .collect();
    // Only `y` has no pad: one pin placed, none for the six pad ports, and the pin of `b` stays.
    assert_eq!(out["placed"], 1, "{out} {pins:?}");
    assert_eq!(out["removed"], 0, "{out}");
    assert_eq!(pins, ["b", "y"]);
}

#[test]
fn thread_count_does_not_change_the_plan() {
    let run_with = |threads: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let (mut ctx, reg, dir) = design();
                rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
                place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
                ["pa0", "pa1", "pa2", "pa3", "pb", "pc", "vdd0", "vss0"]
                    .map(|n| at(&ctx, n))
                    .to_vec()
            })
    };
    assert_eq!(run_with(1), run_with(4));
}

// ------------------------------------------------------------------------------------------
// The pinned sky130 I/O library.

/// A small ring with sky130 GPIO pads (needs `SC_SKY130_IO`): the die is 3000 by 3000 um.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one design, one rule file, the checks"
)]
fn a_small_ring_on_sky130_ef_io() {
    use crate::io_cells::sky130;
    let (mut ctx, reg) = sky130();
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("top.v");
    std::fs::write(
        &v,
        "module top (clk, din, dout, rst);
  input clk;
  input din;
  output dout;
  input rst;
  sky130_ef_io__gpiov2_pad p_clk (.PAD(clk));
  sky130_ef_io__gpiov2_pad p_din (.PAD(din));
  sky130_ef_io__gpiov2_pad p_dout (.PAD(dout));
  sky130_ef_io__gpiov2_pad p_rst (.PAD(rst));
endmodule
",
    )
    .unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    // The pads need only the die (the netlist has no cell with an area for `floorplan.init`).
    let mut t = ctx.db.begin();
    t.set_die(Some(craft_core::geom::Rect {
        lo: craft_core::geom::Point { x: 0, y: 0 },
        hi: craft_core::geom::Point {
            x: 3_000_000,
            y: 3_000_000,
        },
    }))
    .unwrap();
    let _ = t.commit("die");
    let p = dir.path().join("ring.toml");
    std::fs::write(
        &p,
        r#"
[io]
offset_um = 0.0

[io_cells]
corner = "sky130_ef_io__corner_pad"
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
from_um = 400.0

[[io_group]]
name = "right"
guide = "right"
ports = ["dout"]
ordered = true
spacing = "packed"
from_um = 500.0

[[io_pad]]
port = "rst"
guide = "top"
at_um = 1000.0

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
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        (out["placed"].clone(), out["created"].clone()),
        (json!(4), json!(4))
    );
    let fixed = PlaceStatus::Fixed;
    // The GPIO pad is 80 by 197.965 um with its pad in the north half: `S` on the bottom guide.
    assert_eq!(at(&ctx, "p_clk"), ((400_000, 0), Orient::S, fixed));
    assert_eq!(at(&ctx, "p_din"), ((480_000, 0), Orient::S, fixed));
    // The supply pads follow `din` (80 um wide, ending at 560 um) and each other.
    // Their pad pin (VCCD_PAD, VSSD_PAD) is in the upper half of the 197.965 um cell, as the
    // pad of the GPIO: `S` on the bottom guide, `E` on the right.
    assert_eq!(at(&ctx, "vdd_b"), ((560_000, 0), Orient::S, fixed));
    assert_eq!(at(&ctx, "vss_b"), ((635_000, 0), Orient::S, fixed));
    // Right guide, `E`: x = 3000 - 197.965, y from 500.
    assert_eq!(at(&ctx, "p_dout"), ((2_802_035, 500_000), Orient::E, fixed));
    // Top guide, `N`: x = 3000 - 1000 - 80.
    assert_eq!(
        at(&ctx, "p_rst"),
        ((1_920_000, 2_802_035), Orient::FN, fixed)
    );
}

#[test]
fn a_supply_pad_goes_to_the_next_grid_position_after_the_pad() {
    let (mut ctx, reg, dir) = design();
    let p = dir.path().join("rules.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            HEAD.replace("slot_um = 1.0", "slot_um = 5.0"),
            r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]"]
ordered = true
spacing = "packed"

[[io_pad]]
port = "a[2]"
guide = "top"
at_um = 10.0

[[io_pad]]
port = "a[3]"
guide = "top"
at_um = 200.0

[[io_pad]]
port = "b"
guide = "left"
at_um = 0.0

[[io_pad]]
port = "c"
guide = "left"
at_um = 100.0

[[io_supply]]
name = "vdd0"
role = "core_power"
guide = "bottom"
after = "a[0]"

[[io_supply]]
name = "vdd1"
role = "core_power"
guide = "top"
after = "a[2]"
"#
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    // The pad a[0] ends at 30 um, a multiple of 5 um: the supply pad abuts it. The packed pad
    // a[1] starts after the cluster (30 + 20 = 50 um).
    assert_eq!(at(&ctx, "vdd0").0, (30_000, 0));
    assert_eq!(at(&ctx, "pa1").0, (50_000, 0));
    // On the top guide, from the right: a[2] at 10 um ends at 40, the supply pad follows.
    assert_eq!(at(&ctx, "vdd1").0, (400_000 - 40_000 - 20_000, 340_000));
}

#[test]
fn a_pad_length_off_the_grid_is_an_error() {
    let (mut ctx, reg, dir) = design();
    let p = dir.path().join("rules.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            HEAD.replace("slot_um = 1.0", "slot_um = 4.0"),
            r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "packed"
"#
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0095",
        &[
            "pad cell tpad",
            "30 um long along guide bottom",
            "grid of 4 um",
        ],
    );
}

/// The rules of the pad on `a[0]` at `a0` um on the bottom guide and of the pad on `a[1]` at
/// `a1` um on the right guide, with the other four pads in a group on the top guide.
fn two_guides(a0: f64, a1: f64) -> String {
    format!(
        r#"
[[io_pad]]
port = "a[0]"
guide = "bottom"
at_um = {a0}

[[io_pad]]
port = "a[1]"
guide = "right"
at_um = {a1}
{REST_FOUR}"#
    )
}

const REST_FOUR: &str = r#"
[[io_group]]
name = "rest"
guide = "top"
ports = ["a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "packed"
"#;

#[test]
fn pads_of_two_guides_can_overlap_at_a_corner() {
    // The bottom pad at 370 um fills x 340 to 400 (it is 30 wide, `S`: 370 to 400) and y 0 to 60;
    // the right pad at 0 um fills x 340 to 400 and y 0 to 30: they overlap in the corner.
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &two_guides(370.0, 0.0));
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0094",
        &[
            "pad a[0] (guide bottom, placed now",
            "pad a[1] (guide right, placed now",
        ],
    );
    // Report: both guides are left out, the top guide is placed.
    let out = place(&mut ctx, &reg, json!({"require": "report"})).unwrap();
    assert_eq!(out["guides"], json!(["top"]));
    assert_eq!(out["skipped"], json!(["bottom", "right"]));
    assert_eq!(codes(&mut ctx), ["FLP0088"]);
    // Pads apart are fine.
    rules(&mut ctx, &reg, dir.path(), &two_guides(300.0, 30.0));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
}

#[test]
fn a_pad_placed_now_cannot_overlap_a_pad_that_stays() {
    let (mut ctx, reg, dir) = design();
    // Place the right guide only, with its pad in the corner; the bottom pad stays unplaced.
    rules(&mut ctx, &reg, dir.path(), &two_guides(10.0, 0.0));
    place(
        &mut ctx,
        &reg,
        json!({"guides": ["right"], "require": "clean"}),
    )
    .unwrap();
    // Now the bottom pad goes into the corner: it overlaps the right pad that stays.
    rules(&mut ctx, &reg, dir.path(), &two_guides(370.0, 0.0));
    fails(
        &mut ctx,
        &reg,
        json!({"guides": ["bottom"], "require": "clean"}),
        "FLP0094",
        &[
            "pad a[0] (guide bottom, placed now",
            "pad a[1] (guide right, kept",
        ],
    );
}

#[test]
fn a_pad_outside_the_die_is_an_error() {
    // Offset 395 um with a pad 60 um deep leaves the die.
    let (mut ctx, reg, dir) = design();
    let p = dir.path().join("rules.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            HEAD.replace("offset_um = 0.0", "offset_um = 395.0"),
            r#"
[[io_group]]
name = "g"
guide = "bottom"
ports = ["a[0]", "a[1]", "a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "packed"
"#
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0097",
        &[
            "6 pads of guide bottom are not inside the die",
            "offset 395 um",
        ],
    );
}

fn exists(ctx: &Ctx, name: &str) -> bool {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len()).any(|i| *d.insts.alive.get(i) && d.inst_name(i) == name)
}

fn made_pads(ctx: &Ctx) -> Vec<(String, String)> {
    sc_pins::record_of(&ctx.db.snapshot().design)
        .unwrap()
        .made
        .iter()
        .map(|m| (m.name.clone(), m.cell.clone()))
        .collect()
}

fn made(ctx: &Ctx) -> Vec<String> {
    made_pads(ctx).into_iter().map(|m| m.0).collect()
}

/// The name of the cell of an instance.
fn cell_of(ctx: &Ctx, name: &str) -> String {
    let i = find(ctx, name);
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    match *d.insts.master.get(i) {
        craft_db::MasterRef::LibCell(c) => d.libs.as_ref().unwrap().master(c).name.clone(),
        craft_db::MasterRef::Module(_) => String::new(),
    }
}

#[test]
fn a_second_run_moves_the_pads_the_first_made() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    let first = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        (&first["created"], &first["moved_supply"]),
        (&json!(2), &json!(0))
    );
    assert_eq!(made(&ctx), ["vdd0", "vss0"]);
    let names = ["pa0", "pa1", "pa2", "pa3", "pb", "pc", "vdd0", "vss0"];
    let before: Vec<_> = names.iter().map(|n| at(&ctx, n)).collect();
    let insts = ctx.db.snapshot().design.insts.len();
    // The same rule file again: the made pads are not taken names.
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    assert_eq!(made(&ctx), ["vdd0", "vss0"]);
    let second = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        (&second["created"], &second["moved_supply"]),
        (&json!(0), &json!(2))
    );
    assert_eq!(second["deleted"], 0);
    let after: Vec<_> = names.iter().map(|n| at(&ctx, n)).collect();
    assert_eq!(before, after);
    assert_eq!(ctx.db.snapshot().design.insts.len(), insts);
    assert_eq!(made(&ctx), ["vdd0", "vss0"]);
}

#[test]
fn a_row_that_is_gone_loses_its_pad_and_a_user_instance_is_not_taken() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert!(exists(&ctx, "vss0"));
    // The file without the row `vss0`.
    let without = BOTTOM.replace(
        r#"
[[io_supply]]
name = "vss0"
role = "core_ground"
guide = "bottom"
after = "vdd0"
"#,
        "",
    );
    rules(&mut ctx, &reg, dir.path(), &all_pads(&without, REST_TOP));
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        (&out["deleted"], &out["moved_supply"]),
        (&json!(1), &json!(1))
    );
    assert!(!exists(&ctx, "vss0") && exists(&ctx, "vdd0"));
    assert_eq!(made(&ctx), ["vdd0"]);
    // An instance of a row name that the steps did not make is `PIN0050`.
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    {
        let top = ctx.db.snapshot().design.top.unwrap();
        let cell = ctx
            .db
            .snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell("sky130_fd_sc_hd__buf_1")
            .unwrap();
        let mut t = ctx.db.begin();
        t.add_inst(
            craft_db::ROOT_SCOPE,
            "vdd0",
            top,
            craft_db::MasterRef::LibCell(cell),
        )
        .unwrap();
        let _ = t.commit("a user instance");
    }
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "PIN0050",
        &["supply pad vdd0", "did not make"],
    );
}

#[test]
fn place_pins_needs_no_bond_side() {
    // A pad whose pad pin is in the middle of the cell, and no I/O rules at all: the mapping of
    // the ports to the pads is enough for `floorplan.place_pins`.
    let mid = NETLIST.replace("tpad pb (.PAD(b));", "tmid pb (.PAD(b));");
    let (mut ctx, reg, dir) = design_with(&mid, true);
    let pads: Vec<u32> = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| d.inst_name(i).starts_with('p'))
            .collect()
    };
    let mut t = ctx.db.begin();
    for (k, i) in pads.iter().enumerate() {
        t.place(
            craft_core::id::InstId::new(*i),
            craft_core::geom::Point {
                x: 10_000 * i32::try_from(k).unwrap(),
                y: 0,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = t.commit("pads");
    let out = run(
        &reg,
        "floorplan.place_pins",
        &mut ctx,
        json!({"method": "nearest", "anchor": "net"}),
    )
    .unwrap();
    assert_eq!(out["placed"], 1, "{out}");
    // The same design with the I/O rules is `FLP0093` for `floorplan.place_pads`.
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "FLP0093",
        &["pad instance pb", "tmid"],
    );
}

#[test]
fn a_supply_pad_of_a_guide_that_is_not_placed_takes_part_in_the_overlap_check() {
    let (mut ctx, reg, dir) = design();
    let body = |a0: f64| {
        format!(
            r#"
[[io_pad]]
port = "a[0]"
guide = "bottom"
at_um = {a0}

[[io_group]]
name = "rest"
guide = "top"
ports = ["a[1]", "a[2]", "a[3]", "b", "c"]
ordered = true
spacing = "packed"

[[io_supply]]
name = "vdd_r"
role = "core_power"
guide = "right"
at_um = 0.0
"#
        )
    };
    rules(&mut ctx, &reg, dir.path(), &body(100.0));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    // `vdd_r` is at the low end of the right guide: x 340 to 400, y 0 to 20.
    assert_eq!(at(&ctx, "vdd_r").0, (340_000, 0));
    // The bottom pad moves to the end of the bottom guide (x 370 to 400, y 0 to 60).
    rules(&mut ctx, &reg, dir.path(), &body(370.0));
    fails(
        &mut ctx,
        &reg,
        json!({"guides": ["bottom"], "require": "clean"}),
        "FLP0094",
        &[
            "pad a[0] (guide bottom, placed now",
            "pad vdd_r (guide right, kept",
        ],
    );
}

#[test]
fn a_user_instance_with_a_made_name_is_not_ours() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        made_pads(&ctx),
        [
            ("vdd0".to_owned(), "tsup".to_owned()),
            ("vss0".to_owned(), "tsup".to_owned())
        ]
    );
    // The user deletes `vdd0` and adds an instance of their own of the same name.
    {
        let (top, cell) = {
            let snap = ctx.db.snapshot();
            let d = &snap.design;
            (
                d.top.unwrap(),
                d.libs
                    .as_ref()
                    .unwrap()
                    .cell("sky130_fd_sc_hd__buf_1")
                    .unwrap(),
            )
        };
        let old = craft_core::id::InstId::new(find(&ctx, "vdd0"));
        let mut t = ctx.db.begin();
        t.delete_inst(old).unwrap();
        t.add_inst(
            craft_db::ROOT_SCOPE,
            "vdd0",
            top,
            craft_db::MasterRef::LibCell(cell),
        )
        .unwrap();
        let _ = t.commit("a user instance");
    }
    fails(
        &mut ctx,
        &reg,
        json!({"require": "clean"}),
        "PIN0050",
        &["supply pad vdd0", "did not make"],
    );
    assert_eq!(cell_of(&ctx, "vdd0"), "sky130_fd_sc_hd__buf_1");
    // The rule file read again says the same.
    let p = dir.path().join("rules.toml");
    let e = run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0050", "{}", e.message);
    // Without the row `vdd0` (`vss0` follows `a[0]` then) the instance is not deleted.
    let without = BOTTOM
        .replace(
            r#"
[[io_supply]]
name = "vdd0"
role = "core_power"
guide = "bottom"
after = "a[0]"
"#,
            "",
        )
        .replace("after = \"vdd0\"", "after = \"a[0]\"");
    rules(&mut ctx, &reg, dir.path(), &all_pads(&without, REST_TOP));
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(out["deleted"], 0);
    assert_eq!(cell_of(&ctx, "vdd0"), "sky130_fd_sc_hd__buf_1");
    assert_eq!(made(&ctx), ["vss0"]);
}

#[test]
fn a_pad_whose_row_changed_its_cell_is_made_again_and_undo_restores_the_record() {
    let (mut ctx, reg, dir) = design();
    rules(&mut ctx, &reg, dir.path(), &all_pads(BOTTOM, REST_TOP));
    place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    let before = made_pads(&ctx);
    // The role `core_power` takes the cell `tsup2` now.
    let p = dir.path().join("rules2.toml");
    std::fs::write(
        &p,
        format!(
            "{}{}",
            HEAD.replace("core_power = \"tsup\"", "core_power = \"tsup2\""),
            all_pads(BOTTOM, REST_TOP)
        ),
    )
    .unwrap();
    run(&reg, "floorplan.pin_rules", &mut ctx, json!({"file": p})).unwrap();
    let out = place(&mut ctx, &reg, json!({"require": "clean"})).unwrap();
    assert_eq!(
        (&out["deleted"], &out["created"], &out["moved_supply"]),
        (&json!(1), &json!(1), &json!(1))
    );
    assert_eq!(cell_of(&ctx, "vdd0"), "tsup2");
    assert_eq!(cell_of(&ctx, "vss0"), "tsup");
    assert_eq!(
        made_pads(&ctx),
        [
            ("vdd0".to_owned(), "tsup2".to_owned()),
            ("vss0".to_owned(), "tsup".to_owned())
        ]
    );
    // Undo of the step restores the instance and the list.
    ctx.db.undo().unwrap();
    assert_eq!(cell_of(&ctx, "vdd0"), "tsup");
    assert_eq!(made_pads(&ctx), before);
    // Undo of the rule file and of the first run takes the pads and the list away again.
    ctx.db.undo().unwrap();
    ctx.db.undo().unwrap();
    assert!(!exists(&ctx, "vdd0") && !exists(&ctx, "vss0"));
    assert_eq!(made_pads(&ctx), Vec::<(String, String)>::new());
}
