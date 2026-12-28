//! A library built from LEF files alone: the geometry of the build with a Liberty file, no
//! delay data, and the note that says so.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};

use sc_api::diag::{Diagnostic, Severity};
use sc_db::library::{DelayKind, decode};
use sc_libbuild::{Built, FitKnobs, TechRc, build_files_multi};

const LIBERTY: &str = "library (two_mask) { delay_model : table_lookup; time_unit : \"1ps\"; \
    capacitive_load_unit (1,ff); voltage_unit : \"1V\"; \
    cell (fixed) { pin (A) { direction : input; capacitance : 1; } \
    pin (Y) { direction : output; function : \"!A\"; } } }";

fn lef(name: &str) -> PathBuf {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-io/testdata/lef/synth")
        .join(name)
}

fn build(dir: &str, liberty: &[PathBuf], vt: &[String]) -> Result<Built, Vec<Diagnostic>> {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lef_only")
        .join(dir);
    std::fs::create_dir_all(&d).unwrap();
    build_files_multi(
        liberty,
        &lef("two_mask_tech.lef"),
        &[lef("two_mask_cells.lef")],
        &d.join("out.sclib"),
        &FitKnobs::default(),
        &TechRc::default(),
        vt,
        "test",
    )
}

#[test]
fn a_library_from_lef_alone_has_the_geometry_and_no_delay_data() {
    let built = build("geometry", &[], &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    let lib = decode(&built.bytes).unwrap().0;
    assert_eq!(lib, built.library);
    assert_eq!(lib.delay, DelayKind::None);
    assert_eq!(lib.name, "lef_only");
    assert_eq!(lib.source_units, None);
    assert_eq!(lib.nom_voltage_v, None);
    assert!(
        lib.masters
            .iter()
            .all(|m| !m.has_liberty && m.arcs.is_empty())
    );
    let notes: Vec<_> = built
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0173")
        .collect();
    assert_eq!(notes.len(), 1, "{:#?}", built.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(notes[0].message.contains("built from LEF alone"));

    // The layers, sites, vias and shapes are those of the build with a Liberty file.
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lef_only/geometry/a.lib");
    std::fs::write(&file, LIBERTY).unwrap();
    let with = build("liberty", &[file], &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(with.library.delay, DelayKind::Liberty);
    assert!(!with.diags.iter().any(|d| d.code().as_str() == "LB0173"));
    assert_ne!(built.input_hash, with.input_hash);
    assert_eq!(lib.layers, with.library.layers);
    assert_eq!(lib.sites, with.library.sites);
    assert_eq!(lib.route, with.library.route);
    assert_eq!(lib.masters.len(), with.library.masters.len());
    for (a, b) in lib.masters.iter().zip(&with.library.masters) {
        assert_eq!((&a.name, a.size), (&b.name, b.size));
        assert_eq!(a.obstructions, b.obstructions, "{}", a.name);
        let pins = |m: &sc_db::library::Master| -> Vec<_> {
            m.pins
                .iter()
                .map(|p| (p.name.clone(), p.direction, p.shapes.clone()))
                .collect()
        };
        assert_eq!(pins(a), pins(b), "{}", a.name);
    }
}

#[test]
fn a_vt_label_without_a_liberty_file_is_an_error() {
    let Err(d) = build("vt", &[], &["R".to_owned()]) else {
        panic!("built")
    };
    assert_eq!(d[0].code().as_str(), "LB0158");
    assert!(
        d[0].message
            .contains("1 Vt class labels for 0 Liberty files"),
        "{}",
        d[0].message
    );
}
