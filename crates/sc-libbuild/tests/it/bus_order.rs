//! The member order of a Liberty bus reaches the compiled library through `build`: the names
//! and the pin indices of `Master::buses`, for an ascending and a descending `type` group.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::MasterBus;
use sc_libbuild::{LibInputs, SourceFile, build};

const TECH: &str = "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nSITE unit\n CLASS CORE ;\n SIZE 0.46 BY 2.72 ;\nEND unit\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.46 ;\n WIDTH 0.14 ;\nEND m1\nEND LIBRARY\n";

const CELL: &str = "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMACRO ram\n CLASS BLOCK ;\n SIZE 1.38 BY 2.72 ;\n PIN d[0]\n  DIRECTION INPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    RECT 0.1 0.1 0.2 0.2 ;\n  END\n END d[0]\n PIN d[1]\n  DIRECTION INPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    RECT 0.3 0.1 0.4 0.2 ;\n  END\n END d[1]\n PIN q\n  DIRECTION OUTPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    RECT 0.5 0.1 0.6 0.2 ;\n  END\n END q\nEND ram\nEND LIBRARY\n";

fn lib(type_attrs: &str) -> String {
    format!(
        "library (t) {{\n delay_model : table_lookup;\n time_unit : \"1ns\";\n capacitive_load_unit (1, pf);\n type (ty) {{ base_type : array; data_type : bit; {type_attrs} }}\n cell (ram) {{\n  area : 3.75;\n  bus (d) {{ bus_type : ty; direction : input; capacitance : 0.001; }}\n  pin (q) {{ direction : output; }}\n }}\n}}\n"
    )
}

fn masters_bus(type_attrs: &str) -> Vec<MasterBus> {
    let file = |path: &str, text: String| SourceFile {
        path: path.to_owned(),
        bytes: text.into_bytes(),
    };
    let built = build(
        &LibInputs {
            liberty: file("t.lib", lib(type_attrs)),
            tech_lef: file("t.tlef", TECH.to_owned()),
            cell_lefs: vec![file("ram.lef", CELL.to_owned())],
        },
        "test",
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let m = built
        .library
        .masters
        .iter()
        .find(|m| m.name == "ram")
        .unwrap();
    // The pin list is sorted by name: d[0], d[1], q.
    let names: Vec<&str> = m.pins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["d[0]", "d[1]", "q"]);
    m.buses.clone()
}

#[test]
fn a_descending_type_puts_the_highest_member_first() {
    // bit_from 1 is the most significant bit: d[1] (pin 1), then d[0] (pin 0).
    assert_eq!(
        masters_bus("bit_width : 2; bit_from : 1; bit_to : 0;"),
        [MasterBus {
            name: "d".to_owned(),
            pins: vec![1, 0]
        }]
    );
}

#[test]
fn an_ascending_type_puts_member_zero_first() {
    // Liberty Reference Manual R-2020.09 p91, Example 11: bit_from 0 is the most significant
    // bit, so d[0] (pin 0) comes first.
    assert_eq!(
        masters_bus("bit_width : 2; bit_from : 0; bit_to : 1;"),
        [MasterBus {
            name: "d".to_owned(),
            pins: vec![0, 1]
        }]
    );
}
