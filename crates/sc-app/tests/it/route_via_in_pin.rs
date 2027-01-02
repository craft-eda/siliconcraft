//! Pins with `LEF58_VIAINPINONLY`: invented cells on the sky130 technology LEF whose pins are
//! short bars on met1, a layer the router wires on. `route.detailed` and `route.eco` reach such
//! a pin by a via with its cut inside the bar, and `route.check` reports every other
//! connection. The cut of `M1M2_PR`, 150 square, is wider than met1, 140, so a cut is inside a
//! bar only on its centre line.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_core::geom::{Point, Rect};
use serde_json::{Value, json};

use crate::route_must_join::{check, ctx_of, global, step};
use crate::timing_driven::{new_ctx, run, standard};

const ONLY: &str = "  PROPERTY LEF58_VIAINPINONLY \"VIAINPINONLY ;\" ;\n";
const JOIN: &str = "  PROPERTY LEF58_MUSTJOINALLPORTS \"MUSTJOINALLPORTS ;\" ;\n";

fn um(v: i32) -> String {
    format!("{:.3}", f64::from(v) / 1000.0)
}

/// A pin of `name`, one port per bar of `bars` on met1, each `(x0, x1, y)`: 140 wide about `y`.
fn pin(name: &str, direction: &str, property: &str, bars: &[(i32, i32, i32)]) -> String {
    let mut ports = String::new();
    for &(x0, x1, y) in bars {
        let _ = write!(
            ports,
            "  PORT\n   LAYER met1 ;\n    RECT {} {} {} {} ;\n  END\n",
            um(x0),
            um(y - 70),
            um(x1),
            um(y + 70)
        );
    }
    format!(
        " PIN {name}\n  DIRECTION {direction} ;\n  USE SIGNAL ;\n{property}{ports} END {name}\n"
    )
}

/// The bars of the pins of the cell `one`: `A` and `Y`, on the track y = 850 of the cell.
const A: (i32, i32, i32) = (300, 1200, 850);
const Y: (i32, i32, i32) = (2000, 2900, 850);
/// The two ports of the output of the cell `two`.
const Y2: [(i32, i32, i32); 2] = [(2000, 2900, 850), (2000, 2900, 1870)];

/// The library of the cells `one` and `two`, whose pins have the property when `only`.
fn library(dir: &Path, name: &str, only: bool) -> String {
    let hd = craft_testdata::sky130_hd();
    let p = if only { ONLY } else { "" };
    let cell = |cell: &str, y: &[(i32, i32, i32)], join: &str| {
        format!(
            "MACRO {cell}\n CLASS CORE ;\n ORIGIN 0 0 ;\n SIZE 4.600 BY 2.720 ;\n SYMMETRY X Y ;\n SITE unithd ;\n{}{}END {cell}\n",
            pin("A", "INPUT", p, &[A]),
            pin("Y", "OUTPUT", &format!("{p}{join}"), y)
        )
    };
    let lef = dir.join(format!("{name}.lef"));
    std::fs::write(
        &lef,
        format!(
            "VERSION 5.7 ;\n{}{}END LIBRARY\n",
            cell("one", &[Y], ""),
            cell("two", &Y2, JOIN)
        ),
    )
    .unwrap();
    let out = dir.join(format!("{name}.sclib")).display().to_string();
    let p = json!({
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": [lef],
        "out": out,
    });
    run(&standard(), "lib.build", &mut new_ctx(), p).unwrap();
    out
}

/// `u1` drives `u2` in its row, so a wire on the track of the two pins joins them. `u3` drives
/// `u4` in another row from two ports.
const DESIGN: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN vias ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 23000 10880 ) ;\nROW r0 unithd 0 0 N DO 50 BY 1 STEP 460 0 ;\nROW r1 unithd 0 2720 FS DO 50 BY 1 STEP 460 0 ;\nROW r2 unithd 0 5440 N DO 50 BY 1 STEP 460 0 ;\nROW r3 unithd 0 8160 FS DO 50 BY 1 STEP 460 0 ;\nCOMPONENTS 4 ;\n- u1 one + PLACED ( 2300 2720 ) FS ;\n- u2 one + PLACED ( 9200 2720 ) FS ;\n- u3 two + PLACED ( 2300 8160 ) FS ;\n- u4 one + PLACED ( 13800 8160 ) FS ;\nEND COMPONENTS\nNETS 2 ;\n- n ( u1 Y ) ( u2 A ) + USE SIGNAL ;\n- m ( u3 Y ) ( u4 A ) + USE SIGNAL ;\nEND NETS\nEND DESIGN\n";

/// The placed rectangle of a bar of a cell at `at` with orientation `FS`.
fn placed(at: (i32, i32), bar: (i32, i32, i32)) -> Rect {
    let y = at.1 + 2720 - bar.2;
    Rect::new(
        Point {
            x: at.0 + bar.0,
            y: y - 70,
        },
        Point {
            x: at.0 + bar.1,
            y: y + 70,
        },
    )
}

/// The pins of [`DESIGN`] with a net: net and rectangle.
fn pins() -> Vec<(&'static str, Rect)> {
    vec![
        ("n", placed((2300, 2720), Y)),
        ("n", placed((9200, 2720), A)),
        ("m", placed((2300, 8160), Y2[0])),
        ("m", placed((2300, 8160), Y2[1])),
        ("m", placed((13800, 8160), A)),
    ]
}

/// [`DESIGN`] routed with `lib` at `threads` threads: the session, the output of the step and
/// the DEF file.
fn routed(dir: &Path, lib: &str, threads: usize) -> (craft_kernel::Ctx, Value, PathBuf) {
    let placed = dir.join("placed.def");
    std::fs::write(&placed, DESIGN).unwrap();
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
        .install(|| {
            let mut ctx = ctx_of(lib, &placed);
            global(&mut ctx);
            let out = step(&mut ctx, "route.detailed", json!({}));
            let def = dir.join(format!("routed{threads}.def"));
            step(
                &mut ctx,
                "io.write_def",
                json!({"out": def.display().to_string(), "def_version": "5.8"}),
            );
            (ctx, out, def)
        })
}

/// The routed shapes of the design: net, layer name and rectangle.
fn shapes(ctx: &craft_kernel::Ctx) -> Vec<(String, String, Rect)> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let (shapes, _) = sc_drc::extract::shapes_of(d, libs, &|_, _| None).unwrap();
    shapes
        .iter()
        .filter(|s| s.class == sc_drc::Class::Routed)
        .filter_map(|s| {
            let sc_drc::Owner::Net(n) = s.owner else {
                return None;
            };
            Some((
                sc_io::def::write::net_name(d, craft_core::id::NetId::new(n)).unwrap(),
                libs.layers()[usize::from(s.layer)].name.clone(),
                s.rect,
            ))
        })
        .collect()
}

/// Per pin of [`pins`], whether a cut of `via` of its net has its centre on the centre line of
/// the bar and lies within it along the bar.
fn cut_in(ctx: &craft_kernel::Ctx) -> Vec<bool> {
    let shapes = shapes(ctx);
    pins()
        .iter()
        .map(|&(net, bar)| {
            shapes.iter().any(|(n, layer, r)| {
                n == net
                    && layer == "via"
                    && (r.lo.y + r.hi.y) == (bar.lo.y + bar.hi.y)
                    && r.lo.x >= bar.lo.x
                    && r.hi.x <= bar.hi.x
            })
        })
        .collect()
}

#[test]
fn a_pin_reached_by_a_via_only_is_routed_through_a_cut_inside_it() {
    let dir = tempfile::tempdir().unwrap();
    let plain = library(dir.path(), "plain", false);
    let only = library(dir.path(), "only", true);
    // Without the property the net is one wire of met1 between the two pins, no via at all, and
    // `route.check` with the property reports both.
    let (ctx, _, def) = routed(dir.path(), &plain, 1);
    assert_eq!(cut_in(&ctx)[..2], [false, false]);
    let mut ctx = ctx_of(&only, &def);
    assert!(check(&mut ctx, "DRC0113") >= 2, "{:?}", shapes(&ctx));

    let (mut ctx, out, def) = routed(dir.path(), &only, 1);
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["violations"].as_u64(), Some(0), "{out}");
    assert_eq!(out["pins_without_access"].as_u64(), Some(0), "{out}");
    assert_eq!(cut_in(&ctx), [true; 5], "{:?}", shapes(&ctx));
    assert_eq!(check(&mut ctx, "DRC0113"), 0);
    assert_eq!(check(&mut ctx, "DRC0112"), 0);
    let (_, _, def8) = routed(dir.path(), &only, 8);
    assert_eq!(
        std::fs::read_to_string(def).unwrap(),
        std::fs::read_to_string(def8).unwrap()
    );
}

/// The violations of the property of [`DESIGN`] with the wiring `route` on the net `n`.
fn findings(dir: &Path, lib: &str, route: &str) -> u64 {
    let def = dir.join("hand.def");
    std::fs::write(
        &def,
        DESIGN.replace(
            "( u2 A ) + USE SIGNAL ;",
            &format!("( u2 A ) + USE SIGNAL\n  + ROUTED {route} ;"),
        ),
    )
    .unwrap();
    let mut ctx = ctx_of(lib, &def);
    check(&mut ctx, "DRC0113")
}

/// The pins of `n` lie on y = 4590: `u1/Y` from x = 4300 to 5200, `u2/A` from 9500 to 10400.
#[test]
fn route_check_reports_a_planar_connection_and_a_via_beside_the_pin() {
    let dir = tempfile::tempdir().unwrap();
    let only = library(dir.path(), "only", true);
    let f = |route: &str| findings(dir.path(), &only, route);
    // A via in each pin, joined on met3.
    let legal = "met1 ( 4830 4590 ) M1M2_PR NEW met2 ( 4830 4590 ) M2M3_PR NEW met3 ( 4830 4590 ) ( 9890 * ) M2M3_PR NEW met2 ( 9890 4590 ) M1M2_PR";
    assert_eq!(f(legal), 0);
    // A patch of met1 from such a via connects nothing.
    assert_eq!(f(&format!("{legal} NEW met1 ( 4830 4590 ) ( 5750 * )")), 0);
    // One wire of met1 from pin to pin: both are reached on their layer.
    assert_eq!(f("met1 ( 4830 4590 ) ( 9890 * )"), 2);
    // The wire of `u1/Y` runs on met1 to a via beside it.
    assert_eq!(
        f(
            "met1 ( 4830 4590 ) ( 5750 * ) M1M2_PR NEW met2 ( 5750 4590 ) M2M3_PR NEW met3 ( 5750 4590 ) ( 9890 * ) M2M3_PR NEW met2 ( 9890 4590 ) M1M2_PR"
        ),
        1
    );
    // The same beside a legal via: the planar connection stays one.
    assert_eq!(
        f(&format!(
            "{legal} NEW met1 ( 4830 4590 ) ( 5750 * ) M1M2_PR"
        )),
        1
    );
    // The cut 5 off the centre line of the bar holds neither expansion.
    assert_eq!(
        f(
            "met1 ( 4830 4595 ) M1M2_PR NEW met2 ( 4830 4595 ) M2M3_PR NEW met3 ( 4830 4595 ) ( 9890 * ) M2M3_PR NEW met2 ( 9890 4595 ) M1M2_PR"
        ),
        2
    );
}

/// Two cells whose pin has a bar of li1 and a strap of met1, as a clock pin of sky130 has: a cut
/// of `L1M1_PR` that leaves the li1 bar and lies in the met1 strap is inside the pin.
#[test]
fn a_cut_is_inside_a_pin_by_its_shape_on_the_layer_above() {
    let dir = tempfile::tempdir().unwrap();
    let hd = craft_testdata::sky130_hd();
    let lef = dir.path().join("strap.lef");
    std::fs::write(
        &lef,
        format!(
            "VERSION 5.7 ;\nMACRO strap\n CLASS CORE ;\n ORIGIN 0 0 ;\n SIZE 4.600 BY 2.720 ;\n SYMMETRY X Y ;\n SITE unithd ;\n PIN Y\n  DIRECTION INOUT ;\n  USE SIGNAL ;\n{ONLY}  PORT\n   LAYER li1 ;\n    RECT 2.000 0.600 2.200 1.100 ;\n  END\n  PORT\n   LAYER met1 ;\n    RECT 2.000 0.780 2.900 0.920 ;\n  END\n END Y\nEND strap\nEND LIBRARY\n"
        ),
    )
    .unwrap();
    let lib = dir.path().join("strap.sclib").display().to_string();
    let p = json!({
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": [lef],
        "out": lib,
    });
    run(&standard(), "lib.build", &mut new_ctx(), p).unwrap();
    // The cut, 170 wide about x = 4420, leaves the li1 bar (4300 to 4500) by 5.
    let design = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN strap ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 23000 10880 ) ;\nROW r1 unithd 0 2720 FS DO 50 BY 1 STEP 460 0 ;\nCOMPONENTS 2 ;\n- u1 strap + PLACED ( 2300 2720 ) FS ;\n- u2 strap + PLACED ( 9200 2720 ) FS ;\nEND COMPONENTS\nNETS 1 ;\n- n ( u1 Y ) ( u2 Y ) + USE SIGNAL ;\nEND NETS\nEND DESIGN\n";
    let def = dir.path().join("strap.def");
    let route = "li1 ( 4420 4590 ) L1M1_PR NEW met1 ( 4420 4590 ) M1M2_PR NEW met2 ( 4420 4590 ) M2M3_PR NEW met3 ( 4420 4590 ) ( 11320 * ) M2M3_PR NEW met2 ( 11320 4590 ) M1M2_PR NEW li1 ( 11320 4590 ) L1M1_PR";
    std::fs::write(
        &def,
        design.replace(
            "+ USE SIGNAL ;",
            &format!("+ USE SIGNAL\n  + ROUTED {route} ;"),
        ),
    )
    .unwrap();
    let mut ctx = ctx_of(&lib, &def);
    assert_eq!(check(&mut ctx, "DRC0113"), 0);
    // And the router, on the same cells, connects them and breaks the rule nowhere.
    std::fs::write(&def, design).unwrap();
    let mut ctx = ctx_of(&lib, &def);
    global(&mut ctx);
    let out = step(&mut ctx, "route.detailed", json!({}));
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["violations"].as_u64(), Some(0), "{out}");
    assert_eq!(check(&mut ctx, "DRC0113"), 0);
}

/// A routing blockage over the via of a pin makes `route.eco` rip the net: the pin is reached
/// at another point of the bar, by a cut inside it again.
#[test]
fn a_repair_that_moves_a_pin_connection_keeps_the_cut_inside() {
    let dir = tempfile::tempdir().unwrap();
    let only = library(dir.path(), "only", true);
    let (ctx, _, def) = routed(dir.path(), &only, 1);
    let bar = pins()[0].1;
    // The cut of `n` in `u1/Y`.
    let (x, y) = shapes(&ctx)
        .iter()
        .find(|(n, l, r)| n == "n" && l == "via" && r.lo.x >= bar.lo.x && r.hi.x <= bar.hi.x)
        .map(|(_, _, r)| (i32::midpoint(r.lo.x, r.hi.x), i32::midpoint(r.lo.y, r.hi.y)))
        .expect("a via in the pin");
    let blocked = std::fs::read_to_string(&def).unwrap().replace(
        "END NETS\n",
        &format!(
            "END NETS\nBLOCKAGES 1 ;\n- LAYER met2 RECT ( {} {} ) ( {} {} ) ;\nEND BLOCKAGES\n",
            x - 20,
            y - 20,
            x + 20,
            y + 20
        ),
    );
    let def = dir.path().join("blocked.def");
    std::fs::write(&def, blocked).unwrap();
    let mut ctx = ctx_of(&only, &def);
    assert!(check(&mut ctx, "DRC0001") > 0, "the blockage meets the via");
    global(&mut ctx);
    let out = step(&mut ctx, "route.eco", json!({}));
    assert_eq!(out["opens"].as_u64(), Some(0), "{out}");
    assert_eq!(out["violations"].as_u64(), Some(0), "{out}");
    assert_eq!(cut_in(&ctx), [true; 5], "{:?}", shapes(&ctx));
    assert_eq!(check(&mut ctx, "DRC0113"), 0);
}
