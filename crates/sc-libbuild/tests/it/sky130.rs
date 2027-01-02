//! The lib build on the sky130 high-density library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::OnceLock;

use craft_api::diag::{Diagnostic, Severity};
use craft_core::geom::Point;
use craft_db::library::format::decode;
use sc_libbuild::{Built, FitKnobs, IO0002, LibInputs, SourceFile, build, build_files, build_with};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn inputs() -> LibInputs {
    inputs_of("sky130_fd_sc_hd__tt_025C_1v80.lib")
}

fn inputs_of(liberty: &str) -> LibInputs {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    LibInputs {
        liberty: file(&dir.join(liberty)),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    }
}

pub(crate) fn built() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| build(&inputs(), "test").unwrap())
}

/// The codes with their severity and count, sorted by code.
fn summary(diags: &[Diagnostic]) -> Vec<(String, Severity, usize)> {
    let mut out: Vec<(String, Severity, usize)> = Vec::new();
    for d in diags {
        let c = d.code().as_str();
        if let Some(e) = out.iter_mut().find(|e| e.0 == c && e.1 == d.severity()) {
            e.2 += 1;
        } else {
            out.push((c.to_owned(), d.severity(), 1));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn sky130_builds() {
    let b = built();
    assert!(b.diags.iter().all(|d| d.severity() != Severity::Error));
    let lib = &b.library;
    assert_eq!(lib.masters.len(), 437);
    assert_eq!(lib.masters.iter().filter(|m| !m.has_liberty).count(), 9);
    assert_eq!(lib.dbu_per_micron, 1000);
    assert_eq!(lib.manufacturing_grid, 5);
    let site = lib.sites.iter().find(|s| s.name == "unithd").unwrap();
    assert_eq!(site.size, Point { x: 460, y: 2720 });
    let inv = lib
        .masters
        .iter()
        .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    assert_eq!(inv.size, Point { x: 1380, y: 2720 });
    let (decoded, hash, _) = decode(&b.bytes).unwrap();
    assert_eq!(&decoded, lib);
    assert_eq!(hash, b.input_hash);
    println!("diagnostics: {:?}", summary(&b.diags));
    println!("sclib bytes: {}", b.bytes.len());
}

/// `a` equals `b` up to the rounding of one multiplication.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
}

#[test]
fn compiled_inv_power_equals_liberty() {
    use craft_db::library::{FnVar, Function, LeakageState, TableVar};
    let dir = craft_testdata::sky130_hd();
    let bytes = std::fs::read(dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")).unwrap();
    let src = craft_liberty::read(&bytes, "sky130.lib").unwrap().0;
    let cell = src
        .cells
        .iter()
        .find(|c| c.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    let lib = &built().library;
    let m = lib
        .masters
        .iter()
        .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    assert_eq!(lib.nom_voltage_v, Some(1.8));
    // The library is in nW: the value is the file's, unchanged.
    assert_eq!(m.leakage_nw, Some(0.005_326_682_0));
    let a = u16::try_from(m.pins.iter().position(|p| p.name == "A").unwrap()).unwrap();
    let states: Vec<LeakageState> = vec![
        LeakageState {
            when: Function::TruthTable {
                vars: vec![FnVar::Pin(a)],
                bits: 0b10,
            },
            value_nw: 0.010_457_5,
            pg_pin: None,
        },
        LeakageState {
            when: Function::TruthTable {
                vars: vec![FnVar::Pin(a)],
                bits: 0b01,
            },
            value_nw: 0.000_195_8,
            pg_pin: None,
        },
    ];
    assert_eq!(m.leakage_states, states);
    assert_eq!(m.leakage_states.len(), cell.leakage.len());
    let y = m.pins.iter().find(|p| p.name == "Y").unwrap();
    let src_y = cell.pins.iter().find(|p| p.name == "Y").unwrap();
    let ([arc], [src_arc]) = (&y.internal[..], &src_y.internal_power[..]) else {
        panic!("one internal_power group of Y");
    };
    assert_eq!(
        (arc.related.as_slice(), arc.when.as_ref()),
        (&[a][..], None)
    );
    for (t, src_t) in [
        (arc.rise.as_ref().unwrap(), src_arc.rise.as_ref().unwrap()),
        (arc.fall.as_ref().unwrap(), src_arc.fall.as_ref().unwrap()),
    ] {
        assert_eq!(t.var_1, Some(TableVar::InputSlewPs));
        assert_eq!(t.var_2, Some(TableVar::LoadFf));
        // Slew from ns to ps, load from pF to fF, energy from pJ to fJ: all by 1000.
        for (got, want) in [(&t.index_1, &src_t.index[0]), (&t.index_2, &src_t.index[1])] {
            assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(want) {
                assert!(close(*g, w.value * 1000.0), "{g} {}", w.value);
            }
        }
        assert_eq!(t.values.len(), src_t.values.len());
        for (g, w) in t.values.iter().zip(&src_t.values) {
            assert!(close(*g, w.value * 1000.0), "{g} {}", w.value);
        }
    }
    // The first slew point of the file is 0.0230505800 ns.
    assert!(close(arc.rise.as_ref().unwrap().index_1[1], 23.050_58));
    // A pin with no `internal_power` in the file has none here.
    assert!(m.pins.iter().filter(|p| p.name == "A").all(|p| {
        p.internal.len()
            == cell
                .pins
                .iter()
                .find(|q| q.name == "A")
                .unwrap()
                .internal_power
                .len()
    }));
}

#[test]
fn sky130_diagnostics() {
    use Severity::{Note, Warning};
    let expected: Vec<(String, Severity, usize)> = [
        ("LB0008", Warning, 1),
        ("LB0012", Note, 1),
        ("LB0019", Warning, 1),
        ("LB0020", Note, 2),
        ("LB0028", Note, 1),
        ("LB0033", Note, 1),
        ("LB0034", Warning, 1),
        ("LB0035", Note, 2),
        ("LB0043", Note, 1),
        ("LB0099", Note, 1),
        ("LB0129", Note, 1),
        ("LEF0003", Note, 7),
        ("LEF0011", Note, 1),
        ("LEF0012", Note, 1),
        ("LIB0005", Note, 27),
    ]
    .map(|(c, s, n)| (c.to_owned(), s, n))
    .to_vec();
    assert_eq!(summary(&built().diags), expected);
    // What the hd library has of the I/O data is counted in one note, with the names.
    let note = built()
        .diags
        .iter()
        .find(|d| d.code().as_str() == "LB0099")
        .unwrap();
    for name in ["voltage_unit", "current_unit", "voltage_map"] {
        assert!(note.message.contains(name), "{}", note.message);
    }
    assert!(note.message.contains("not I/O cells"), "{}", note.message);
    // Folding across files keeps the total: 1788 occurrences in 7 notes.
    let total: u64 = built()
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LEF0003")
        .map(|d| d.payload["count"].as_u64().unwrap())
        .sum();
    assert_eq!(total, 1788);
}

/// The four wire-load groups of the library, as published: the capacitance is converted from pF
/// to fF, the lengths are as written, and the table is not monotone at fanout 6.
#[test]
fn sky130_wire_loads_are_read() {
    let w = &built().library.wire_loads;
    let names: Vec<&str> = w.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Small", "Medium", "Large", "Huge"]);
    let m = w.default_model().expect("default model");
    assert_eq!(m.name, "Small");
    assert_eq!(w.default_mode.as_deref(), Some("top"));
    assert_eq!(w.resistance_unit_ohm, Some(1000.0));
    assert_eq!(m.capacitance_ff, Some(0.0142));
    assert_eq!((m.resistance, m.slope), (Some(0.0745), Some(8.3631)));
    assert_eq!(
        m.fanout_length,
        [
            (1, 23.2746),
            (2, 32.1136),
            (3, 48.4862),
            (4, 64.0974),
            (5, 86.2649),
            (6, 84.2649)
        ]
    );
    assert!(built().diags.iter().all(|d| d.code().as_str() != "LB0086"));
}

/// The R0 routing data: the 25 vias and 25 generate rules of the tech LEF, their resistance
/// and the layer rules, in DBU.
#[test]
fn sky130_vias_and_rules() {
    use craft_core::geom::Rect;
    use craft_db::library::{EnclosureSide, SpacingRule, SpacingTable};
    let lib = &built().library;
    let r = &lib.route;
    assert_eq!(r.vias.len(), 25);
    assert_eq!(r.via_rules.len(), 25);
    assert_eq!(r.layers.len(), lib.layers.len());
    let layer = |n: &str| {
        let i = lib.layers.iter().position(|l| l.name == n).unwrap();
        craft_core::id::LayerId::new(u32::try_from(i).unwrap())
    };
    let v = &r.vias[0];
    assert_eq!(v.name, "L1M1_PR");
    assert!(v.default);
    assert_eq!(
        (v.bottom, v.cut, v.top),
        (layer("li1"), layer("mcon"), layer("met1"))
    );
    let met1 = v.shapes.iter().find(|s| s.layer == layer("met1")).unwrap();
    assert_eq!(
        met1.rect,
        Rect::new(Point { x: -145, y: -115 }, Point { x: 145, y: 115 })
    );
    // One mcon cut of 9.3 ohm.
    assert_eq!(v.r_kohm, Some(9.3 / 1000.0));
    let m4m5 = r.vias.iter().find(|v| v.name == "M4M5_PR").unwrap();
    assert_eq!(m4m5.r_kohm, Some(0.38 / 1000.0));
    // Every via has one cut and a resistance.
    for v in &r.vias {
        assert_eq!(
            v.shapes.iter().filter(|s| s.layer == v.cut).count(),
            1,
            "{}",
            v.name
        );
        assert!(v.r_kohm.is_some(), "{}", v.name);
    }
    let g = &r.via_rules[0];
    assert!(g.generate && !g.default);
    assert_eq!(g.layers[1].enclosure, Some((60, 30)));
    assert_eq!(g.layers[2].spacing, Some(Point { x: 360, y: 360 }));
    assert_eq!(
        g.layers[2].rect,
        Some(Rect::new(Point { x: -85, y: -85 }, Point { x: 85, y: 85 }))
    );
    let m1 = &r.layers[layer("met1").index()];
    assert_eq!(
        m1.spacing_tables,
        vec![SpacingTable::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0, 3000],
            spacing: vec![140, 280],
        }]
    );
    assert_eq!(m1.area_um2, Some(0.083));
    assert_eq!(m1.min_enclosed_area[0].area_um2, 0.14);
    assert_eq!(m1.max_density_pct, Some(70.0));
    assert_eq!(m1.density_window, Some((700_000, 700_000)));
    assert_eq!(m1.density_step, Some(70_000));
    let via = &r.layers[layer("via").index()];
    assert_eq!(via.spacing[0].min, 170);
    assert!(matches!(via.spacing[0].rule, SpacingRule::Cut { .. }));
    assert_eq!(via.enclosure.len(), 2);
    assert_eq!(via.enclosure[0].side, Some(EnclosureSide::Below));
    assert_eq!(
        (via.enclosure[0].overhang1, via.enclosure[0].overhang2),
        (55, 85)
    );
}

/// The warning a route command gives at its start: the density rules of the sky130 metal
/// layers, which the router neither uses nor checks, one warning per layer and rule.
#[test]
fn sky130_unhonoured_rules_are_warned() {
    let lib = &built().library;
    let warnings = craft_db::library::unhonoured_rule_warnings(lib);
    assert!(
        warnings
            .iter()
            .all(|w| ["DB0038", "DB0041"].contains(&w.code().as_str()))
    );
    let met1: Vec<&str> = warnings
        .iter()
        .map(|w| w.message.as_str())
        .filter(|m| m.starts_with("layer met1:"))
        .collect();
    assert_eq!(
        met1,
        [
            "layer met1: the router does not honour the rule MAXIMUMDENSITY",
            "layer met1: the router does not honour the rule DENSITYCHECKWINDOW",
            "layer met1: the router does not honour the rule DENSITYCHECKSTEP",
            "layer met1: the router does not honour the rule antenna rules",
        ]
    );
    // A layer without a density rule gives only its antenna rules (`DB0041`).
    let li1: Vec<(&str, &str)> = warnings
        .iter()
        .filter(|w| w.message.starts_with("layer li1:"))
        .map(|w| (w.code().as_str(), w.message.as_str()))
        .collect();
    assert_eq!(
        li1,
        [(
            "DB0041",
            "layer li1: the router does not honour the rule antenna rules"
        )]
    );
}

#[test]
fn sky130_reference_slew_and_knobs() {
    let r = built().library.ref_slew.as_ref().unwrap();
    assert!((r.ps - 68.04).abs() < 0.05, "{r:?}");
    let knobs = FitKnobs {
        slew_hi: 6.0,
        ..FitKnobs::default()
    };
    let other = build_with(&inputs(), &knobs, "test").unwrap();
    assert_ne!(other.input_hash, built().input_hash);
    assert_ne!(other.bytes, built().bytes);
    let bad = FitKnobs {
        slew_lo: 0.0,
        ..FitKnobs::default()
    };
    assert_eq!(
        build_with(&inputs(), &bad, "test").unwrap_err()[0]
            .code()
            .as_str(),
        "LB0030"
    );
}

#[test]
fn build_is_deterministic() {
    let again = build(&inputs(), "test").unwrap();
    assert_eq!(again.bytes, built().bytes);
}

#[test]
fn hash_ignores_paths_and_tracks_tool_version() {
    let mut other = inputs();
    other.liberty.path = "/elsewhere/a.lib".into();
    other.tech_lef.path = "b.tlef".into();
    for (i, f) in other.cell_lefs.iter_mut().enumerate() {
        f.path = format!("c{i}.lef");
    }
    let same = build(&other, "test").unwrap();
    assert_eq!(same.input_hash, built().input_hash);
    let b = build(&other, "x").unwrap();
    assert_ne!(b.input_hash, built().input_hash);
    // Identical output under another tool version: new cache key, same identity.
    assert_eq!(b.digest, built().digest);
    assert_eq!(b.digest, b.library.digest().unwrap());
    let (lib, _, meta) = decode(&b.bytes).unwrap();
    let (base_lib, _, base_meta) = decode(&built().bytes).unwrap();
    assert_eq!(lib, base_lib);
    assert_ne!(meta, base_meta);
    assert_eq!(meta.tool_version, "x");
}

#[test]
fn hash_tracks_inputs() {
    let base = built().input_hash;
    let mut spaced = inputs();
    spaced.tech_lef.bytes.push(b' ');
    assert_ne!(build(&spaced, "test").unwrap().input_hash, base);
    // The order of the cell LEF files does not matter.
    let mut swapped = inputs();
    swapped.cell_lefs.swap(0, 1);
    let s = build(&swapped, "test").unwrap();
    assert_eq!(s.input_hash, base);
    assert_eq!(s.digest, built().digest);
    assert_eq!(s.library, built().library);
    // A changed cell LEF does.
    let mut changed = inputs();
    changed.cell_lefs[0].bytes.push(b'\n');
    assert_ne!(build(&changed, "test").unwrap().input_hash, base);
}

fn cell_paths() -> Vec<std::path::PathBuf> {
    inputs()
        .cell_lefs
        .into_iter()
        .map(|f| f.path.into())
        .collect()
}

#[test]
fn build_files_round_trip() {
    let dir = craft_testdata::sky130_hd();
    let i = inputs();
    let cells: Vec<std::path::PathBuf> =
        i.cell_lefs.iter().map(|f| f.path.clone().into()).collect();
    let out_dir = std::env::temp_dir().join(format!("sc-libbuild-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    let out = out_dir.join("sky130.sclib");
    let b = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        &cells,
        &out,
        &FitKnobs::default(),
        "test",
    )
    .unwrap();
    let on_disk = std::fs::read(&out).unwrap();
    assert_eq!(on_disk, b.bytes);
    assert_eq!(decode(&on_disk).unwrap().0, b.library);
    assert!(!out_dir.join("sky130.sclib.tmp").exists());
    // The knobs reach the build.
    let knobs = FitKnobs {
        slew_hi: 6.0,
        ..FitKnobs::default()
    };
    let other = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        &cells,
        &out_dir.join("other.sclib"),
        &knobs,
        "test",
    )
    .unwrap();
    assert_eq!(
        other.input_hash,
        build_with(&inputs(), &knobs, "test").unwrap().input_hash
    );
    assert_ne!(other.input_hash, b.input_hash);
    std::fs::remove_dir_all(&out_dir).ok();
}

#[test]
fn build_files_missing_input() {
    let dir = craft_testdata::sky130_hd();
    let missing = dir.join("no-such.lef");
    let err = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        std::slice::from_ref(&missing),
        &std::env::temp_dir().join("sc-libbuild-unused.sclib"),
        &FitKnobs::default(),
        "test",
    )
    .unwrap_err();
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].code(), IO0002);
    assert!(err[0].message.contains(&missing.display().to_string()));
}

#[test]
fn build_files_unwritable_output() {
    let dir = craft_testdata::sky130_hd();
    let out = std::env::temp_dir()
        .join("sc-libbuild-no-such-dir")
        .join("x.sclib");
    let err = build_files(
        &dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &dir.join("sky130_fd_sc_hd__nom.tlef"),
        &cell_paths(),
        &out,
        &FitKnobs::default(),
        "test",
    )
    .unwrap_err();
    assert_eq!(err.len(), 1, "{err:?}");
    assert_eq!(err[0].code(), IO0002);
    assert!(err[0].message.contains("write"));
    assert!(!out.exists());
}

/// The thresholds and units are the values in the file (`sky130_fd_sc_hd__tt_025C_1v80.lib`
/// sets all nine library attributes, no pin sets one, `time_unit : "1ns"` and
/// `capacitive_load_unit (1, pf)`), so there is no `LB0050`.
#[test]
fn sky130_thresholds_and_units_are_read() {
    let b = built();
    let t = &b.library.thresholds;
    let got = [
        t.input_rise_pct,
        t.input_fall_pct,
        t.output_rise_pct,
        t.output_fall_pct,
        t.slew_lower_rise_pct,
        t.slew_lower_fall_pct,
        t.slew_upper_rise_pct,
        t.slew_upper_fall_pct,
        t.slew_derate,
    ];
    assert_eq!(got, [50.0, 50.0, 50.0, 50.0, 20.0, 20.0, 80.0, 80.0, 1.0]);
    let u = b.library.source_units.expect("source units");
    assert_eq!(u.time_ps.to_bits(), 1000.0_f64.to_bits());
    assert_eq!(u.cap_ff.to_bits(), 1000.0_f64.to_bits());
    assert!(
        b.library
            .masters
            .iter()
            .flat_map(|m| &m.pins)
            .all(|p| p.thresholds == craft_db::library::PinThresholds::default())
    );
    assert!(
        b.diags.iter().all(|d| d.code().as_str() != "LB0050"),
        "a threshold fell back to its default"
    );
}

/// The body digest for the default knobs and the tool version `test`. It changes when the
/// fits, the readers or the model change in any bit, including a different `ln` or `pow` on
/// another host. Update it only after checking why the output changed. It changed with the
/// supply pin of the power groups (the format of the library) and with the default cell
/// leakage, which the build applies to a cell that gives none, and with the scan roles of the
/// scan flops, and with the low-power data of the cells (supply pins, related pins, roles,
/// ranges, operating conditions), and with the SDF conditions of the arcs and the pulse and
/// period groups of the pins, and with the fitted driver waveforms of the edges that have no CCS data,
/// and with the routing spacing tables of the layer rules (an empty list on every sky130 layer),
/// and with the area rules of the layer rules (again empty on every sky130 layer),
/// and with the line end enclosure rules of the layer rules (again empty on every sky130 layer),
/// and with the adjacent cut rules of the layer rules (again empty on every sky130 layer), and
/// with the ports of pins that must be joined (an empty list on every sky130 pin).
const SKY130_BODY_DIGEST: &str = "146daa38a635cd1da929191451a881ba3beea587fb23c95d044941cba724b8ce";

#[test]
fn sky130_body_digest_is_pinned() {
    let b = built();
    assert_eq!(
        blake3::Hash::from(b.digest).to_hex().as_str(),
        SKY130_BODY_DIGEST
    );
    let (_, _, _) = decode(&b.bytes).unwrap();
    // The digest is the blake3 of the body bytes in the file, which follow the metadata.
    assert_eq!(&b.bytes[44..76], b.digest.as_slice());
}

#[test]
fn conditional_arcs_between_the_same_pins_are_all_kept_and_fitted() {
    use std::collections::BTreeMap;
    let lib = &built().library;
    let (mut pairs, mut arcs) = (0, 0);
    for m in &lib.masters {
        let mut groups: BTreeMap<(u16, u16, String), Vec<usize>> = BTreeMap::new();
        for (i, a) in m.arcs.iter().enumerate() {
            groups
                .entry((a.from, a.to, format!("{:?}", a.kind)))
                .or_default()
                .push(i);
        }
        for ids in groups.values().filter(|ids| ids.len() > 1) {
            pairs += 1;
            arcs += ids.len();
            // The arcs differ in their condition or their sense (a non-unate pin gives one
            // positive and one negative group), so none is a duplicate of another.
            let mut keys: Vec<_> = ids
                .iter()
                .map(|&i| (m.arcs[i].when.clone(), format!("{:?}", m.arcs[i].sense)))
                .collect();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), ids.len(), "{}: repeated arc", m.name);
            // Each one has its own fit.
            for &i in ids {
                assert!(m.arcs[i].fit.is_some(), "{}: arc {i} has no fit", m.name);
            }
        }
    }
    assert_eq!((pairs, arcs), (67, 134));
}

#[test]
fn build_is_identical_with_1_and_8_threads() {
    let on = |n: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| build(&inputs(), "test").unwrap())
    };
    let (one, eight) = (on(1), on(8));
    assert_eq!(one.bytes, eight.bytes);
    assert_eq!(one.digest, eight.digest);
    assert_eq!(one.fit_summary, eight.fit_summary);
    assert_eq!(one.bytes, built().bytes);
}

#[test]
fn fit_summary_of_sky130() {
    let s = &built().fit_summary;
    // 1363 fitted arcs: 1321 with two edges and 42 asynchronous clear and preset arcs with one.
    assert_eq!(s.edges, 2684);
    assert!((s.rms_median_ps - 2.74).abs() < 0.005, "{s:?}");
    assert!((s.rms_p90_ps - 5.89).abs() < 0.005, "{s:?}");
    assert!((s.rms_max_ps - 11.82).abs() < 0.005, "{s:?}");
    assert!((s.share_max_within_5ps - 0.299).abs() < 0.0005, "{s:?}");
    assert_eq!(s.guard_refits, 93);
    let notes: Vec<_> = built()
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0043")
        .collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(notes[0].payload["edges"], 2684);
    assert_eq!(notes[0].payload["guard_refits"], 93);
}

/// The slow and fast Liberty files of the kit build, and their cells are those of `tt`.
#[test]
fn sky130_ss_and_ff_build() {
    let names = |lib: &craft_db::library::Library| -> Vec<String> {
        lib.masters.iter().map(|m| m.name.clone()).collect()
    };
    let tt = names(&built().library);
    for file in [
        "sky130_fd_sc_hd__ss_100C_1v60.lib",
        "sky130_fd_sc_hd__ff_n40C_1v95.lib",
    ] {
        let b = build(&inputs_of(file), "test").unwrap();
        assert!(
            b.diags.iter().all(|d| d.severity() != Severity::Error),
            "{file}: {:#?}",
            b.diags
        );
        let got = names(&b.library);
        let only_tt: Vec<_> = tt.iter().filter(|n| !got.contains(n)).collect();
        let only_other: Vec<_> = got.iter().filter(|n| !tt.contains(n)).collect();
        assert!(
            only_tt.is_empty() && only_other.is_empty(),
            "{file}: only in tt {only_tt:?}, only here {only_other:?}"
        );
        assert_eq!(
            b.library.masters.iter().filter(|m| !m.has_liberty).count(),
            built()
                .library
                .masters
                .iter()
                .filter(|m| !m.has_liberty)
                .count(),
            "{file}"
        );
    }
}

/// The flops with both a clear and a preset carry the two `clear_preset_var` values of their
/// Liberty `ff` group; a flop with one control, or none, stores none.
#[test]
fn flops_with_clear_and_preset_keep_their_clear_preset_values() {
    use craft_db::library::ClearPresetValue::{High, Low};
    let b = built();
    let seq = |name: &str| {
        b.library
            .masters
            .iter()
            .find(|m| m.name == format!("sky130_fd_sc_hd__{name}"))
            .unwrap_or_else(|| panic!("no cell {name}"))
            .seq
            .as_ref()
            .unwrap()
    };
    for name in [
        "dfbbp_1", "dfbbn_1", "dfbbn_2", "sdfbbp_1", "sdfbbn_1", "sdfbbn_2",
    ] {
        let s = seq(name);
        assert!(s.clear.is_some() && s.preset.is_some(), "{name}");
        assert_eq!(
            (s.clear_preset_var1, s.clear_preset_var2),
            (Some(High), Some(Low)),
            "{name}"
        );
    }
    for name in ["dfrtp_1", "dfstp_1", "dfxtp_1", "dlxtp_1"] {
        let s = seq(name);
        assert_eq!(
            (s.clear_preset_var1, s.clear_preset_var2),
            (None, None),
            "{name}"
        );
    }
    let with_values = b
        .library
        .masters
        .iter()
        .filter_map(|m| m.seq.as_ref())
        .filter(|s| s.clear_preset_var1.is_some() || s.clear_preset_var2.is_some())
        .count();
    assert_eq!(with_values, 6);
}
