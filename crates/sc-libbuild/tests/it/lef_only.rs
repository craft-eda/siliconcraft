//! A library built from LEF files alone: the geometry of the build with a Liberty file, no
//! delay data, and the note that says so.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};

use craft_api::diag::{Diagnostic, Severity};
use craft_db::library::{DelayKind, decode};
use sc_libbuild::{Built, FitKnobs, TechRc, build_files_multi};
use sc_rckit::testing::Second;
use sc_rcmodel::content::{Content, ResistanceSet};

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
        let pins = |m: &craft_db::library::Master| -> Vec<_> {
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

/// A made-up model of the test technology. Its layers `m1` and `m2` have the names `M1` and `M2`.
fn wires(file: Content) -> sc_libbuild::RcModelInput {
    sc_libbuild::RcModelInput {
        name: "t.json".into(),
        bytes: sc_rckit::testing::bytes(file),
        corner: "test".to_owned(),
        temp_c: 35.0,
        track_fill: 1.0,
        layer_map: vec!["m1=M1".to_owned(), "m2=M2".to_owned()],
        nominal_resistance: Vec::new(),
    }
}

fn build_rc(dir: &str, rc: &TechRc) -> Result<Built, Vec<Diagnostic>> {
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
        rc,
        &[],
        "test",
    )
}

fn with_model(dir: &str, model: sc_libbuild::RcModelInput) -> Result<Built, Vec<Diagnostic>> {
    let rc = TechRc {
        model: Some(model),
        ..TechRc::default()
    };
    build_rc(dir, &rc)
}

const LAYERS: [&str; 3] = ["M1", "M2", "m3"];

/// The content of its file.
fn made_up() -> Content {
    sc_rckit::testing::content(&LAYERS, Second::Plates)
}

/// Breaks when a layer or a via keeps another value than that of the model, the temperature, the
/// width or the pitch is not read, or the library does not come back with its model.
#[test]
fn the_model_file_gives_every_value_and_is_stored() {
    use sc_rckit::testing::{ABOVE, BULK, GROUND, LEAST, REACH, SIDE, THICKNESS, VIA};
    let input = wires(made_up());
    let built = with_model("rc_some", input.clone()).unwrap_or_else(|d| panic!("{d:#?}"));
    let lib = &built.library;
    let close = |a: Option<f64>, b: f64| {
        assert!(a.is_some_and(|a| (a / b - 1.0).abs() < 1e-9), "{a:?} {b}");
    };
    let layer = |n: &str| lib.layers.iter().find(|l| l.name == n).unwrap();
    // A hundredth more per degree, ten degrees above the nominal temperature, and ohm in the file.
    let warm = 1.1 / 1000.0;
    close(layer("m1").r_kohm_per_um, warm * BULK / (0.1 * THICKNESS));
    close(layer("m3").r_kohm_per_um, warm * BULK / (0.2 * THICKNESS));
    // A wire on every track beside m1, and wires of 0.1 um on a pitch of 0.2 um across it.
    let part = (0.1 + REACH) / 0.2;
    let above = part * ABOVE[0] + (1.0 - part) * ABOVE[1];
    close(layer("m1").c_ff_per_um, 2.0 * SIDE / LEAST + GROUND + above);
    // Two cuts of 0.05 um; the layer has the resistance of one.
    let cut = warm * VIA / (0.05 * 0.05);
    close(layer("via1").via_r_kohm, cut);
    close(lib.route.vias[0].r_kohm, cut / 2.0);
    // No via of this layer is in the technology, so nothing says how large one is.
    assert_eq!(layer("via2").via_r_kohm, None);
    let said: Vec<_> = built
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0185")
        .collect();
    assert_eq!(said.len(), 1, "{:#?}", built.diags);
    assert!(said[0].message.contains("`via2`"), "{}", said[0].message);

    let (back, _, _) = decode(&built.bytes).unwrap();
    assert_eq!(&back, lib);
    let rc = back.rc_model.as_ref().unwrap();
    assert_eq!(rc.choices().corner, "test");
    assert_eq!(rc.choices().temp_c.to_bits(), 35.0_f64.to_bits());
    let names: Vec<&str> = rc
        .choices()
        .layers
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    assert_eq!(names, LAYERS);
    assert_eq!(*rc.corner().content(), made_up());

    // Each choice and the file are part of both hashes.
    let plain = build_rc("rc_none", &TechRc::default()).unwrap();
    assert!(plain.library.rc_model.is_none());
    let mut all = vec![plain.digest, built.digest];
    let mut inputs = vec![plain.input_hash, built.input_hash];
    for i in 0..3 {
        let mut other = input.clone();
        match i {
            0 => other.temp_c = 25.0,
            1 => other.track_fill = 0.5,
            _ => other.layer_map.push("m3=".to_owned()),
        }
        let b = with_model(&format!("rc_other{i}"), other).unwrap_or_else(|d| panic!("{d:#?}"));
        all.push(b.digest);
        inputs.push(b.input_hash);
    }
    for list in [&mut all, &mut inputs] {
        list.sort_unstable();
        list.dedup();
        assert_eq!(list.len(), 5);
    }
}

/// Breaks when a layer without temperature coefficients gets a value that nobody asked for, when one
/// that is named keeps none, or when the library does not say that its resistance is a nominal one.
#[test]
fn a_named_layer_has_its_nominal_resistance() {
    let mut file = made_up();
    let set = &mut file.resistance[0].1;
    set.wires[0].1.coefficients = None;
    set.vias[0].1.coefficients = None;
    let (wire, via) = ("M1".to_owned(), set.vias[0].0.clone());
    let of = |names: &[&str]| {
        let mut input = wires(file.clone());
        input.nominal_resistance = names.iter().map(|n| (*n).to_owned()).collect();
        input
    };
    // Without a name it stays an error that says what to do, for the other one too.
    for names in [vec![], vec![wire.as_str()], vec![via.as_str()]] {
        let e = with_model("rc_nominal", of(&names)).unwrap_err();
        let d = e.iter().find(|d| d.code().as_str() == "LB0181").unwrap();
        let why = e.iter().any(|d| d.message.contains("`nominal_resistance`"));
        assert!(why, "{}", d.message);
    }
    let built = with_model("rc_nominal", of(&[&wire, &via])).unwrap_or_else(|d| panic!("{d:#?}"));
    let warning = |list: &[Diagnostic]| {
        let found = list.iter().find(|d| d.code().as_str() == "RCM0303");
        found.expect("the warning").message.clone()
    };
    let text = warning(&built.diags);
    for part in [&wire, &via, "25 degrees", "35 degrees", "not published"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let nominal = with_model("rc_nominal_25", {
        let mut i = of(&[]);
        i.temp_c = 25.0;
        i
    })
    .unwrap();
    let res = |b: &Built, n: &str| {
        let l = b.library.layers.iter().find(|l| l.name == n).unwrap();
        l.r_kohm_per_um.or(l.via_r_kohm).unwrap()
    };
    assert_eq!(res(&built, "m1").to_bits(), res(&nominal, "m1").to_bits());
    assert_eq!(
        res(&built, "via1").to_bits(),
        res(&nominal, "via1").to_bits()
    );
    assert!(res(&built, "m3") > 1.05 * res(&nominal, "m3"));
    // The library keeps the choice, and its hash covers it.
    let (back, _, _) = decode(&built.bytes).unwrap();
    let note = back.rc_model.as_ref().unwrap().nominal_note().unwrap();
    assert_eq!(note.message, text);
    // What is not missing is not taken.
    let named = |n: &str| {
        (
            n.to_owned(),
            with_model("rc_nominal", of(&[&wire, &via, n])),
        )
    };
    for (n, got) in ["M2", "nothing", wire.as_str()].map(named) {
        let e = got.unwrap_err();
        let d = e.iter().find(|d| d.code().as_str() == "RCM0302").unwrap();
        assert!(d.message.contains(&format!("`{n}`")), "{}", d.message);
    }
}

/// Breaks when a library is built for the nominal thickness of a layer whose thickness follows the density, and the build
/// does not say so, or says it more than once.
#[test]
fn a_nominal_thickness_is_said_once_for_a_build() {
    use sc_rcmodel::content::{Range, Sizes, Term, ThicknessChange};
    let mut file = made_up();
    let said = |name: &str, file: Content| {
        let built = with_model(name, wires(file)).unwrap_or_else(|d| panic!("{d:#?}"));
        let of = built
            .diags
            .iter()
            .filter(|d| d.code().as_str() == "RCM0305");
        of.map(|d| d.message.clone()).collect::<Vec<_>>()
    };
    assert_eq!(said("rc_fixed", file.clone()), [""; 0]);
    for (_, metal) in &mut file.geometry[0].1.metals[1..] {
        metal.thickness_change = Some(ThicknessChange {
            ranges: vec![Range {
                up_to: None,
                terms: vec![Term {
                    factor: 0.1,
                    density: 1,
                    width: 0,
                }],
            }],
            sizes: Sizes::Drawn,
            density: Sizes::Drawn,
            density_limits: None,
            limits: None,
            window: None,
        });
    }
    let found = said("rc_by_density", file);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("thickness of M2, m3 follows"),
        "{found:?}"
    );
}

/// Breaks when cells and wires for different temperatures are paired without a word, when one of the
/// two places of a Liberty file is not read, or when equal ones are reported.
#[test]
fn cells_for_another_temperature_are_a_warning() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lef_only/rc_temperature");
    std::fs::create_dir_all(&dir).unwrap();
    let rc = TechRc {
        model: Some(wires(made_up())),
        ..TechRc::default()
    };
    let warnings = |head: &str| -> Vec<Diagnostic> {
        let file = dir.join("t.lib");
        let (first, rest) = LIBERTY.split_once('{').unwrap();
        std::fs::write(&file, format!("{first}{{ {head} {rest}")).unwrap();
        let built = build_files_multi(
            &[file],
            &lef("two_mask_tech.lef"),
            &[lef("two_mask_cells.lef")],
            &dir.join("out.sclib"),
            &FitKnobs::default(),
            &rc,
            &[],
            "test",
        )
        .unwrap_or_else(|d| panic!("{head}: {d:#?}"));
        let mut list = built.diags;
        list.retain(|d| d.code().as_str() == "LB0184");
        list
    };
    let group = |n: &str, t: f64| format!("operating_conditions ({n}) {{ temperature : {t}; }}");
    let pair = format!("{} {}", group("a", 35.0), group("b", 125.0));
    // The wires are for 35 degrees.
    for same in [
        String::new(),
        "nom_temperature : 35.0;".to_owned(),
        group("a", 35.0),
        format!("{pair} default_operating_conditions : a;"),
        // Nothing says which of the two the cells are for.
        pair.clone(),
    ] {
        assert!(warnings(&same).is_empty(), "{same}");
    }
    for (head, what, cells) in [
        (
            "nom_temperature : -40;".to_owned(),
            "`nom_temperature`",
            "-40",
        ),
        (group("b", 125.0), "operating_conditions `b`", "125"),
        (
            format!("nom_temperature : 35; {pair} default_operating_conditions : b;"),
            "operating_conditions `b`",
            "125",
        ),
    ] {
        let list = warnings(&head);
        assert_eq!(list.len(), 1, "{head}: {list:#?}");
        assert_eq!(list[0].severity(), Severity::Warning);
        for part in [
            what,
            &format!("for {cells} degrees"),
            "wires for 35,",
            "t.lib",
        ] {
            assert!(
                list[0].message.contains(part),
                "{part}: {}",
                list[0].message
            );
        }
    }
}

/// Breaks when a second source, a wrong choice or a question without an answer is let through, or
/// has the code of another one.
#[test]
fn the_model_file_is_the_only_source_and_answers_every_layer() {
    let fails = |rc: TechRc, code: &str, text: &str| {
        let e = build_rc("rc_bad", &rc).unwrap_err();
        let found = e.iter().find(|d| d.code().as_str() == code);
        let d = found.unwrap_or_else(|| panic!("no {code}: {e:#?}"));
        assert!(d.message.contains(text), "{}", d.message);
    };
    let of = |change: &dyn Fn(&mut sc_libbuild::RcModelInput)| {
        let mut m = wires(made_up());
        change(&mut m);
        TechRc {
            model: Some(m),
            ..TechRc::default()
        }
    };
    let two = TechRc {
        rcx: Some(rules(3, 2)),
        vias: vec![sc_libbuild::ViaRc {
            layer: "via1".to_owned(),
            resistance_kohm: 1.0,
        }],
        ..of(&|_| ())
    };
    fails(two, "LB0178", "via_rc, rcx_rules");
    fails(of(&|m| m.temp_c = f64::NAN), "LB0179", "`temp_c`");
    fails(of(&|m| m.track_fill = 0.0), "LB0179", "`track_fill`");
    fails(
        of(&|m| m.layer_map.push("m1".to_owned())),
        "LB0179",
        "is not `layer=name`",
    );
    fails(
        of(&|m| m.layer_map.push("via1=x".to_owned())),
        "LB0179",
        "no routing layer",
    );
    fails(
        of(&|m| m.layer_map.push("m1=x".to_owned())),
        "LB0179",
        "another entry",
    );
    fails(
        of(&|m| m.corner = "slow".to_owned()),
        "RCM0301",
        "its corners are test",
    );
    fails(of(&|m| m.layer_map.clear()), "LB0180", "no layer m1, m2");
    // A layer of the file between two of the technology.
    fails(
        of(&|m| m.layer_map[1] = "m2=".to_owned()),
        "LB0181",
        "`m1`: the layer above it",
    );

    let changed = |change: &dyn Fn(&mut ResistanceSet)| {
        let mut f = made_up();
        change(&mut f.resistance[0].1);
        let bytes = sc_rckit::testing::bytes(f);
        of(&|m| m.bytes = bytes.clone())
    };
    let no_wire = |r: &mut ResistanceSet| r.wires[1].1.coefficients = None;
    fails(
        changed(&no_wire),
        "LB0181",
        "`m2`: the source gives no temperature",
    );
    let no_via = |r: &mut ResistanceSet| r.vias[0].1.coefficients = None;
    fails(
        changed(&no_via),
        "LB0183",
        "`via1_two`: the source gives no temperature",
    );
    fails(changed(&no_via), "LB0181", "no via of the cut layer `via1`");
    // At the nominal temperature the same file is complete.
    let mut nominal = changed(&|m| {
        no_wire(m);
        no_via(m);
    });
    nominal.model.as_mut().unwrap().temp_c = 25.0;
    build_rc("rc_nominal", &nominal).unwrap_or_else(|d| panic!("{d:#?}"));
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
        [(craft_core::id::LayerId::new(id(m3)), 300)]
    );
    // The cells are in the order of their names.
    let late = lib.masters.iter().position(|m| m.name == "late").unwrap();
    assert_eq!(late, 1);
    assert_eq!(
        lib.extra.router_only,
        [(craft_core::id::LibCellId::new(1), vec![1, 2, 4])]
    );
}
