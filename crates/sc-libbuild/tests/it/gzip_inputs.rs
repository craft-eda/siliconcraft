//! Gzip-compressed Liberty and LEF inputs: found by the magic bytes, built to the same library
//! as the plain files, and a damaged stream is `LB0165`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::io::Write as _;
use std::path::{Path, PathBuf};

use sc_libbuild::{FitKnobs, build_files};

const TECH: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.2 ;\n WIDTH 0.1 ;\nEND m1\nSITE unit\n CLASS CORE ;\n SIZE 0.2 BY 1 ;\nEND unit\nEND LIBRARY\n";

const CELL: &str = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 1 ;\n SITE unit ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";

const UNITS: &str = "time_unit : \"1ps\"; capacitive_load_unit (1,ff); voltage_unit : \"1V\"; current_unit : \"1mA\"; leakage_power_unit : \"1nW\"; pulling_resistance_unit : \"1kohm\"; slew_lower_threshold_pct_rise : 10; slew_upper_threshold_pct_rise : 90; slew_lower_threshold_pct_fall : 10; slew_upper_threshold_pct_fall : 90; slew_derate_from_library : 1;";

fn liberty() -> String {
    let tab = "values (\"5, 6\", \"7, 8\")";
    format!(
        "library (g) {{ delay_model : table_lookup; {UNITS}\n\
         lu_table_template (t) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"1, 2\"); index_2 (\"1, 2\"); }}\n\
         cell (inv) {{ cell_leakage_power : 3; \
         pin (A) {{ direction : input; capacitance : 2; }} \
         pin (Y) {{ direction : output; function : \"!A\"; timing () {{ related_pin : \"A\"; timing_sense : negative_unate; \
         cell_rise (t) {{ {tab}; }} cell_fall (t) {{ {tab}; }} rise_transition (t) {{ {tab}; }} fall_transition (t) {{ {tab}; }} }} }} }} }}\n"
    )
}

fn gz(text: &str) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap()
}

/// A scratch folder in the target folder of the build, one for each test.
fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("gzip_inputs")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn build(
    d: &Path,
    lib: &str,
    tech: &str,
    cell: &str,
) -> Result<sc_libbuild::Built, Vec<craft_api::diag::Diagnostic>> {
    build_files(
        &d.join(lib),
        &d.join(tech),
        &[d.join(cell)],
        &d.join("out.sclib"),
        &FitKnobs::default(),
        "test",
    )
}

#[test]
fn gzip_inputs_build_the_library_of_the_plain_inputs() {
    let d = dir("same");
    std::fs::write(d.join("a.lib"), liberty()).unwrap();
    std::fs::write(d.join("a.tlef"), TECH).unwrap();
    std::fs::write(d.join("a.lef"), CELL).unwrap();
    // The names say nothing: the first two bytes decide.
    std::fs::write(d.join("b.lib.gz"), gz(&liberty())).unwrap();
    std::fs::write(d.join("b.tlef.gz"), gz(TECH)).unwrap();
    std::fs::write(d.join("b.cell"), gz(CELL)).unwrap();
    std::fs::write(d.join("c.lib"), gz(&liberty())).unwrap();
    let plain = build(&d, "a.lib", "a.tlef", "a.lef").unwrap();
    let zipped = build(&d, "b.lib.gz", "b.tlef.gz", "b.cell").unwrap();
    let misnamed = build(&d, "c.lib", "a.tlef", "a.lef").unwrap();
    assert_eq!(plain.digest, zipped.digest);
    assert_eq!(plain.input_hash, zipped.input_hash);
    assert_eq!(plain.digest, misnamed.digest);
    assert_eq!(plain.input_hash, misnamed.input_hash);
    assert!(plain.library.masters.iter().any(|m| m.name == "inv"));
}

#[test]
fn a_damaged_gzip_stream_is_an_error() {
    let d = dir("damaged");
    std::fs::write(d.join("a.tlef"), TECH).unwrap();
    std::fs::write(d.join("a.lef"), CELL).unwrap();
    let good = gz(&liberty());
    std::fs::write(d.join("cut.lib.gz"), &good[..good.len() / 2]).unwrap();
    let mut bad = good.clone();
    let n = bad.len();
    bad[n - 8] ^= 0xff;
    std::fs::write(d.join("crc.lib.gz"), &bad).unwrap();
    for name in ["cut.lib.gz", "crc.lib.gz"] {
        let Err(diags) = build(&d, name, "a.tlef", "a.lef") else {
            panic!("{name} built")
        };
        let [e] = &diags[..] else { panic!("{diags:?}") };
        assert_eq!(e.code().as_str(), "LB0165", "{name}");
        assert!(
            e.message
                .starts_with(&format!("cannot decompress {}", d.join(name).display())),
            "{}",
            e.message
        );
    }
    // A damaged LEF is the same code.
    std::fs::write(d.join("a.lib"), liberty()).unwrap();
    std::fs::write(d.join("cut.lef"), &gz(CELL)[..20]).unwrap();
    let Err(diags) = build(&d, "a.lib", "a.tlef", "cut.lef") else {
        panic!("built")
    };
    assert_eq!(diags[0].code().as_str(), "LB0165");
    assert!(diags[0].message.contains("cut.lef"), "{}", diags[0].message);
}
