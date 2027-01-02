//! The vias of the `VIARULE GENERATE` rules of an invented technology: a rule whose pads have no
//! overhang across and 30 nm along, so only the via with both pads along their layers leaves
//! rectangles on a layer that takes nothing else.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, standard};

/// M1 and M3 run along x, M2 along y; M2 and M3 take rectangles only. Both rules write the
/// enclosure as `enclosure` on both metals.
fn tech_lef(enclosure: &str) -> String {
    let mut s = String::from(
        "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n\
         UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\n\
         SITE core\n CLASS CORE ;\n SIZE 0.1 BY 0.8 ;\nEND core\n",
    );
    for (n, dir) in [(1, "HORIZONTAL"), (2, "VERTICAL"), (3, "HORIZONTAL")] {
        let rect_only = if n == 1 {
            ""
        } else {
            " PROPERTY LEF58_RECTONLY \"RECTONLY ;\" ;\n"
        };
        write!(
            s,
            "LAYER M{n}\n TYPE ROUTING ;\n DIRECTION {dir} ;\n PITCH 0.1 ;\n WIDTH 0.04 ;\n \
             SPACING 0.04 ;\n{rect_only}END M{n}\n"
        )
        .unwrap();
        if n < 3 {
            write!(
                s,
                "LAYER V{n}\n TYPE CUT ;\n WIDTH 0.04 ;\n SPACING 0.05 ;\nEND V{n}\n"
            )
            .unwrap();
        }
    }
    for n in [1, 2] {
        write!(
            s,
            "VIARULE g{n} GENERATE\n LAYER M{n} ;\n  ENCLOSURE {enclosure} ;\n LAYER M{} ;\n  \
             ENCLOSURE {enclosure} ;\n LAYER V{n} ;\n  RECT -0.02 -0.02 0.02 0.02 ;\n  \
             SPACING 0.09 BY 0.09 ;\nEND g{n}\n",
            n + 1
        )
        .unwrap();
    }
    s.push_str("END LIBRARY\n");
    s
}

const CELL_LEF: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\n\
    MACRO c\n CLASS CORE ;\n ORIGIN 0 0 ;\n SIZE 0.4 BY 0.8 ;\n SITE core ;\n\
    PIN A\n  DIRECTION INPUT ;\n  PORT\n   LAYER M1 ;\n    RECT 0.05 0.23 0.35 0.27 ;\n  END\n END A\n\
    PIN Y\n  DIRECTION OUTPUT ;\n  PORT\n   LAYER M1 ;\n    RECT 0.05 0.53 0.35 0.57 ;\n  END\n END Y\n\
    END c\nEND LIBRARY\n";

/// Two nets between two cells far apart, so each turns from M2 to M3 on the way.
const DEF: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\n\
    UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 4000 3200 ) ;\n\
    ROW r0 core 0 0 N DO 40 BY 1 STEP 100 0 ;\n\
    ROW r2 core 0 1600 N DO 40 BY 1 STEP 100 0 ;\n\
    COMPONENTS 2 ;\n - u1 c + PLACED ( 400 0 ) N ;\n - u2 c + PLACED ( 2800 1600 ) N ;\n\
    END COMPONENTS\n\
    NETS 2 ;\n - n ( u1 Y ) ( u2 A ) ;\n - m ( u2 Y ) ( u1 A ) ;\nEND NETS\nEND DESIGN\n";

fn placed(dir: &Path, enclosure: &str) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in reg.knobs() {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    let file = |name: &str, text: &str| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    };
    let out = dir.join("x.sclib").display().to_string();
    let p = json!({
        "tech_lef": file("tech.lef", &tech_lef(enclosure)),
        "cell_lefs": [file("cells.lef", CELL_LEF)],
        "out": out,
    });
    run(&reg, "lib.build", &mut ctx, p).unwrap();
    let p = json!({"corner": "geometry", "sclib": [out]});
    run(&reg, "lib.load", &mut ctx, p).unwrap();
    let p = json!({"def": file("top.def", DEF)});
    run(&reg, "io.read_placed_def", &mut ctx, p).unwrap();
    ctx
}

/// Per pin of the report of `route.pin_access` the name of its via.
fn pin_vias(enclosure: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path(), enclosure);
    let report = dir.path().join("access.tsv");
    let p = json!({
        "min_layer": "M2",
        "max_layer": "M3",
        "report_out": report.display().to_string(),
    });
    run(&standard(), "route.pin_access", &mut ctx, p).unwrap();
    let text = std::fs::read_to_string(report).unwrap();
    text.lines()
        .skip(1)
        .map(|l| l.split('\t').nth(7).unwrap().to_owned())
        .collect()
}

#[test]
fn a_pin_takes_the_generated_via_with_both_pads_along_their_layers() {
    // M1 runs along x and M2 along y, so the two pads turn opposite ways. The name says which
    // pair of the rule is turned: the one of M1 (`_gen_b`), or the one of M2 (`_gen_t`).
    assert_eq!(pin_vias("0.0 0.03"), vec!["g1_gen_b"; 4]);
    assert_eq!(pin_vias("0.03 0.0"), vec!["g1_gen_t"; 4]);
}

#[test]
fn the_route_between_two_rectangle_only_layers_leaves_rectangles() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path(), "0.0 0.03");
    let reg = standard();
    let p = json!({"min_layer": "M2", "max_layer": "M3", "tile_um": 0.8});
    run(&reg, "route.global", &mut ctx, p).unwrap();
    let out = run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    assert!(out["vias"].as_u64().unwrap() > 4, "{out}");
    let p = json!({"scope": "routed", "require": "report"});
    let out: Value = run(&reg, "route.check", &mut ctx, p).unwrap();
    assert_eq!(out["violations"], json!(0), "{out}");
}
