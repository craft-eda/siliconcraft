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

/// A rules file for the three routing layers of the test technology, with one table.
fn rules(count: u8, metal: u8) -> sc_libbuild::RcxInput {
    let text = format!(
        "Extraction Rules for OpenRCX\n\nDIAGMODEL ON\n\nLayerCount {count}\n\
         DensityRate 1  0\n\nDensityModel 0\n\n\
         Metal {metal} OVER\nWIDTH Table 1 entries:  0.14\n\n\
         Metal {metal} OVER 0\nDIST count 2 width 0.14\n0.14 1e-4 2e-5 0.5\n0.28 5e-5 3e-5 0.5\nEND DIST\n\n"
    );
    sc_libbuild::RcxInput {
        name: "t.rules".into(),
        bytes: text.into_bytes(),
    }
}

fn build_rcx(dir: &str, rcx: Option<sc_libbuild::RcxInput>) -> Result<Built, Vec<Diagnostic>> {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lef_only")
        .join(dir);
    std::fs::create_dir_all(&d).unwrap();
    build_files_multi(
        &[],
        &lef("two_mask_tech.lef"),
        &[lef("two_mask_cells.lef")],
        &d.join("out.sclib"),
        &FitKnobs::default(),
        &TechRc {
            rcx,
            ..TechRc::default()
        },
        &[],
        "test",
    )
}

#[test]
fn the_extraction_tables_are_stored_with_the_library_and_are_part_of_its_identity() {
    let plain = build_rcx("rcx_none", None).unwrap();
    assert!(plain.library.rcx_rules().is_none());
    let with = build_rcx("rcx_some", Some(rules(3, 2))).unwrap_or_else(|d| panic!("{d:#?}"));
    let got = with.library.rcx_rules().unwrap();
    assert_eq!(got.layer_count, 3);
    assert_eq!(got.tables.len(), 1);
    // The store and load round trip gives the tables back, bit for bit.
    let back = decode(&with.bytes).unwrap().0;
    assert_eq!(back.rcx_rules(), Some(got));
    assert_ne!(with.input_hash, plain.input_hash);
    assert_ne!(with.digest, plain.digest);
    // Other tables, other identity.
    let other = build_rcx("rcx_other", Some(rules(3, 1))).unwrap();
    assert_ne!(other.digest, with.digest);
    assert_ne!(other.input_hash, with.input_hash);
    assert_eq!(
        build_rcx("rcx_again", Some(rules(3, 2))).unwrap().digest,
        with.digest
    );
}

#[test]
fn tables_that_do_not_fit_the_routing_layers_are_refused_with_their_own_codes() {
    let e = build_rcx("rcx_count", Some(rules(2, 1))).unwrap_err();
    let d = e.iter().find(|d| d.code().as_str() == "LB0175").unwrap();
    assert!(
        d.message.contains("3 routing layers") && d.message.contains("2 metals"),
        "{}",
        d.message
    );
    let e = build_rcx("rcx_metal", Some(rules(3, 5))).unwrap_err();
    let d = e.iter().find(|d| d.code().as_str() == "LB0176").unwrap();
    assert!(
        d.message.contains("metal 5") && d.message.contains("3 metals"),
        "{}",
        d.message
    );
    let bad = sc_libbuild::RcxInput {
        name: "bad.rules".into(),
        bytes: b"not a rules file".to_vec(),
    };
    let e = build_rcx("rcx_bad", Some(bad)).unwrap_err();
    assert!(e.iter().any(|d| d.code().as_str() == "LB0177"), "{e:#?}");
    assert!(
        e.iter().any(|d| d.code().as_str().starts_with("RCX")),
        "{e:#?}"
    );
}

/// Breaks when the library loses which obstructions are for the router only or the width of wires
/// against the direction, or takes another shape for one.
#[test]
fn the_library_keeps_what_the_extraction_needs_of_the_lef() {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lef_only/extra");
    std::fs::create_dir_all(&d).unwrap();
    let text = std::fs::read_to_string(lef("two_mask_tech.lef")).unwrap();
    let text = text
        .replacen(
            "PROPERTYDEFINITIONS\n",
            "PROPERTYDEFINITIONS\n  LAYER LEF58_MINWIDTH STRING ;\n",
            1,
        )
        .replace(
            "END m3\n",
            "  PROPERTY LEF58_MINWIDTH \"MINWIDTH 0.3 WRONGDIRECTION ;\" ;\nEND m3\n",
        );
    let tech = d.join("tech.lef");
    std::fs::write(&tech, text).unwrap();
    let cells = d.join("cells.lef");
    std::fs::write(
        &cells,
        "VERSION 5.8 ;\nMACRO late\n CLASS CORE ;\n SIZE 1 BY 1 ;\n OBS\n  LAYER m3 ;\n   RECT 0 0 1 0.2 ;\n  LAYER m3 SPACING 0 ;\n   RECT 0 0 1 1 ;\n   RECT 0 0 1 0.5 ;\n  LAYER m3 SPACING 0.1 ;\n   RECT 0 0.4 1 0.6 ;\n  LAYER m2 EXCEPTPGNET SPACING 0 ;\n   RECT 0 0 1 1 ;\n END\nEND late\nMACRO early\n CLASS CORE ;\n SIZE 1 BY 1 ;\nEND early\nEND LIBRARY\n",
    )
    .unwrap();
    let built = build_files_multi(
        &[],
        &tech,
        &[cells],
        &d.join("out.sclib"),
        &FitKnobs::default(),
        &TechRc::default(),
        &[],
        "test",
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let lib = decode(&built.bytes).unwrap().0;
    assert_eq!(lib, built.library);
    let m3 = lib.layers.iter().position(|l| l.name == "m3").unwrap();
    let id = |i: usize| u32::try_from(i).unwrap();
    assert_eq!(
        lib.extra.wrong_way_widths,
        [(sc_core::id::LayerId::new(id(m3)), 300)]
    );
    // The cells are in the order of their names.
    let late = lib.masters.iter().position(|m| m.name == "late").unwrap();
    assert_eq!(late, 1);
    assert_eq!(
        lib.extra.router_only,
        [(sc_core::id::LibCellId::new(1), vec![1, 2, 4])]
    );
}
