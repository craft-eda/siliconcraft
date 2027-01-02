//! The synthetic library of a generated ISPD-like design, and a small Liberty library, have
//! fixed bytes.
//!
//! The design comes from a fixed-seed generator, so the `.sclib` bytes and the body digest are
//! the same on every run. The hashes pin them: a speed-up of the build must not change them.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::sync::Arc;

use craft_db::library::PinDirection;
use sc_libbuild::{
    LibInputs, SourceFile, SyntheticKind, SyntheticKnobs, SyntheticMaster, SyntheticPin,
    SyntheticSource, build, build_synthetic,
};

/// `SplitMix64`, so the design does not depend on a crate version.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 3000 cells: mostly small gates, some wide ones, and a few terminals.
fn design() -> SyntheticSource {
    let mut rng = Rng(144);
    let mut masters = Vec::new();
    for i in 0..3000_u32 {
        let kind = match i % 500 {
            0 => SyntheticKind::Terminal,
            1 => SyntheticKind::TerminalNi,
            _ => SyntheticKind::Movable,
        };
        let w = 2 * (1 + rng.below(20));
        let n_pins = if i % 97 == 0 {
            40 + rng.below(40)
        } else {
            1 + rng.below(6)
        };
        let pins = (0..n_pins)
            .map(|p| {
                let direction = match rng.below(8) {
                    0 => PinDirection::Output,
                    1 => PinDirection::Inout,
                    _ => PinDirection::Input,
                };
                let dx = i32::try_from(rng.below(w + 1)).unwrap() - i32::try_from(w / 2).unwrap();
                let dy = i32::try_from(rng.below(13)).unwrap() - 6;
                SyntheticPin {
                    name: format!("p{p}"),
                    offset: (f64::from(dx), f64::from(dy)),
                    direction,
                }
            })
            .collect();
        masters.push(SyntheticMaster {
            name: format!("o{i}"),
            size: (f64::from(u32::try_from(w).unwrap()), 12.0),
            kind,
            pins,
        });
    }
    SyntheticSource {
        name: "gen".to_owned(),
        site: (1.0, 12.0),
        masters,
    }
}

#[test]
fn generated_design_has_fixed_sclib_bytes() {
    let files = [SourceFile {
        path: "gen.nodes".to_owned(),
        bytes: b"generated".to_vec(),
    }];
    let b = build_synthetic(&design(), &files, &SyntheticKnobs::default(), "t").unwrap();
    assert_eq!(b.library.masters.len(), 3000);
    assert_eq!(b.digest, b.library.digest().unwrap());
    let bytes = blake3::hash(&b.bytes).to_hex().to_string();
    let digest = blake3::Hash::from(b.digest).to_hex().to_string();
    assert_eq!(
        (bytes.as_str(), digest.as_str(), b.bytes.len()),
        (
            "02f6d64e9dd4f68be903b5c34a34314a44621d1fc3c8fc4c3087075cf5df5cb1",
            "123ce53278bf9b4d2166ba2cd6afc76f5fbadddd22effcf93cbe7cdaea9ac869",
            3_821_797
        )
    );
}

/// A 3 by 3 table block of the Liberty fixture. `k` scales the values.
fn lib_table(name: &str, k: f64) -> String {
    let row = |r: f64| {
        let v: Vec<String> = (1..=3)
            .map(|c| format!("{:.4}", k * (r + f64::from(c))))
            .collect();
        format!("\"{}\"", v.join(", "))
    };
    format!(
        "{name} (\"t3\") {{ index_1(\"0.01, 0.05, 0.2\"); index_2(\"0.001, 0.004, 0.016\"); \
         values({}, {}, {}); }}\n",
        row(1.0),
        row(2.0),
        row(3.0)
    )
}

/// One timing group from pin `from` with the tables of scale `k`.
fn lib_timing(from: &str, k: f64) -> String {
    format!(
        "timing () {{ related_pin : \"{from}\"; timing_sense : \"negative_unate\"; \
         timing_type : \"combinational\";\n{}{}{}{}}}\n",
        lib_table("cell_rise", k),
        lib_table("cell_fall", k * 0.9),
        lib_table("rise_transition", k * 0.5),
        lib_table("fall_transition", k * 0.4)
    )
}

fn lib_cell(name: &str, inputs: &[&str], k: f64, function: &str) -> String {
    let mut s = format!("cell (\"{name}\") {{ area : 2.0;\n");
    for i in inputs {
        writeln!(
            s,
            "pin (\"{i}\") {{ direction : \"input\"; capacitance : 0.002; }}"
        )
        .unwrap();
    }
    writeln!(
        s,
        "pin (\"Y\") {{ direction : \"output\"; function : \"{function}\";"
    )
    .unwrap();
    for i in inputs {
        s += &lib_timing(i, k);
    }
    s += "}\n}\n";
    s
}

/// A small Liberty library: two inverters with equal tables, a NAND with the same tables on
/// both inputs, and a NOR with other tables, so the library has equal and different arcs.
fn liberty() -> String {
    let mut s = String::from(
        "library (\"mini\") {\n technology (\"cmos\"); delay_model : \"table_lookup\";\n \
         time_unit : \"1ns\"; voltage_unit : \"1V\"; current_unit : \"1mA\";\n \
         leakage_power_unit : \"1nW\"; pulling_resistance_unit : \"1kohm\";\n \
         capacitive_load_unit(1.0, \"pf\");\n \
         lu_table_template (\"t3\") { variable_1 : \"input_net_transition\"; \
         variable_2 : \"total_output_net_capacitance\"; index_1(\"1, 2, 3\"); \
         index_2(\"1, 2, 3\"); }\n",
    );
    s += &lib_cell("inv_a", &["A"], 0.02, "(!A)");
    s += &lib_cell("inv_b", &["A"], 0.02, "(!A)");
    s += &lib_cell("nand2", &["A", "B"], 0.03, "(!(A & B))");
    s += &lib_cell("nor2", &["A", "B"], 0.04, "(!(A | B))");
    s += "}\n";
    s
}

const TECH_LEF: &str = "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
MANUFACTURINGGRID 0.005 ;\n\
SITE core\n CLASS CORE ;\n SIZE 0.46 BY 2.72 ;\nEND core\n\
LAYER met1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.34 ;\n WIDTH 0.14 ;\nEND met1\n\
END LIBRARY\n";

fn cell_lef(name: &str, inputs: &[&str], width: f64) -> String {
    let mut s = format!(
        "MACRO {name}\n CLASS CORE ;\n ORIGIN 0 0 ;\n SIZE {width} BY 2.72 ;\n SITE core ;\n"
    );
    for (i, p) in inputs.iter().chain(&["Y"]).enumerate() {
        let dir = if *p == "Y" { "OUTPUT" } else { "INPUT" };
        let x = 0.1 + 0.2 * f64::from(u8::try_from(i).unwrap());
        write!(
            s,
            " PIN {p}\n  DIRECTION {dir} ;\n  USE SIGNAL ;\n  PORT\n   LAYER met1 ;\n    \
             RECT {x} 1.0 {} 1.2 ;\n  END\n END {p}\n",
            x + 0.1
        )
        .unwrap();
    }
    writeln!(s, "END {name}").unwrap();
    s
}

fn lib_file(path: &str, text: String) -> SourceFile {
    SourceFile {
        path: path.to_owned(),
        bytes: text.into_bytes(),
    }
}

fn liberty_inputs() -> LibInputs {
    LibInputs {
        liberty: lib_file("mini.lib", liberty()),
        tech_lef: lib_file("mini.tlef", TECH_LEF.to_owned()),
        cell_lefs: vec![
            lib_file("inv_a.lef", cell_lef("inv_a", &["A"], 0.92)),
            lib_file("inv_b.lef", cell_lef("inv_b", &["A"], 1.38)),
            lib_file("nand2.lef", cell_lef("nand2", &["A", "B"], 1.38)),
            lib_file("nor2.lef", cell_lef("nor2", &["A", "B"], 1.38)),
        ],
    }
}

#[test]
fn liberty_library_has_fixed_sclib_bytes() {
    // The expected values were taken from the build before the records were shared, so the
    // bytes did not change with the sharing. They changed with the area rules of the layer rules
    // (an empty list on the one layer, one byte), and with the line end enclosure rules (again an
    // empty list, one byte), and with the adjacent cut rules (the same).
    let b = build(&liberty_inputs(), "t").unwrap();
    let errors: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.severity() == craft_api::diag::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(b.library.masters.len(), 4);
    assert!(
        b.library
            .masters
            .iter()
            .all(|m| m.has_liberty && !m.arcs.is_empty())
    );
    // The digest comes from the header and equals the one a full validation and encoding gives.
    assert_eq!(b.digest, b.library.digest().unwrap());
    // Equal arcs share their records; different arcs do not.
    let arc = |name: &str, i: usize| {
        let m = b.library.masters.iter().find(|m| m.name == name).unwrap();
        m.arcs[i].clone()
    };
    let (ia, ib) = (arc("inv_a", 0), arc("inv_b", 0));
    assert!(Arc::ptr_eq(&ia.tables, &ib.tables));
    assert!(Arc::ptr_eq(
        ia.fit.as_ref().unwrap(),
        ib.fit.as_ref().unwrap()
    ));
    let (n0, n1) = (arc("nand2", 0), arc("nand2", 1));
    assert!(Arc::ptr_eq(&n0.tables, &n1.tables));
    assert!(!Arc::ptr_eq(&n0.tables, &arc("nor2", 0).tables));
    assert!(!Arc::ptr_eq(&ia.tables, &n0.tables));
    // Decoding gives an equal library with the same sharing.
    let (decoded, _, _) = craft_db::library::decode(&b.bytes).unwrap();
    assert_eq!(decoded, b.library);
    let d0 = &decoded.masters[0].arcs[0];
    let d1 = &decoded.masters[1].arcs[0];
    assert!(Arc::ptr_eq(&d0.tables, &d1.tables));
    let bytes = blake3::hash(&b.bytes).to_hex().to_string();
    let digest = blake3::Hash::from(b.digest).to_hex().to_string();
    assert_eq!(
        (bytes.as_str(), digest.as_str(), b.bytes.len()),
        (
            "c04110af18d6192446f6aaf10b10903c9f3ce516eac7dd26cdcfc032877f7d20",
            "392145cc6e0ba7218e64cc58e9b91bba65cb174c3b9549247a0a4d65882775fb",
            6122
        )
    );
}

/// A via of a cell LEF is read and not stored, with one note.
#[test]
fn cell_lef_vias_are_noted() {
    let mut inputs = liberty_inputs();
    let via = "VIA cv
 LAYER met1 ;
 RECT 0 0 1 1 ;
END cv
";
    let text = format!("{via}{}", cell_lef("inv_a", &["A"], 0.92));
    inputs.cell_lefs[0] = lib_file("inv_a.lef", text);
    let b = build(&inputs, "t").unwrap();
    let notes: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0069")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", b.diags);
    assert!(notes[0].message.contains("VIA of a cell LEF is not stored"));
    assert_eq!(b.library.route.vias.len(), 0);
}
