//! The lib build on the ASAP7 RVT TT kit, read as published (needs `SC_ASAP7`): the five
//! Liberty files in one library with the 1x tech LEF and the 1x cell LEF, the way
//! `bench corpus synth --kit asap7` builds it.
#![allow(
    clippy::unwrap_used,
    clippy::unreadable_literal,
    reason = "test code, values of a published file"
)]

use std::sync::OnceLock;

use sc_api::diag::Severity;
use sc_db::library::{GateEdge, GateTest, SeqKind, SpacingTable};
use sc_libbuild::{
    Built, FitKnobs, LayerRc, LibInputs, SourceFile, TechRc, ViaRc, build_multi, build_multi_rc,
};

const TECH: &str = "asap7_tech_1x_201209.lef";
const CELLS: &str = "asap7sc7p5t_28_R_1x_220121a.lef";
const SEQ: &str = "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib";
const GROUPS: [&str; 5] = [
    "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib",
    "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib",
    "asap7sc7p5t_AO_RVT_TT_nldm_211120.lib",
    "asap7sc7p5t_OA_RVT_TT_nldm_211120.lib",
    SEQ,
];

fn file(name: &str) -> SourceFile {
    let path = sc_testdata::asap7().join(name);
    SourceFile {
        bytes: std::fs::read(&path).unwrap(),
        path: path.display().to_string(),
    }
}

fn inputs(liberty: &str) -> LibInputs {
    LibInputs {
        liberty: file(liberty),
        tech_lef: file(TECH),
        cell_lefs: vec![file(CELLS)],
    }
}

/// The five groups in one library.
pub(crate) fn seq() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| {
        let more: Vec<SourceFile> = GROUPS[1..].iter().map(|g| file(g)).collect();
        build_multi(&inputs(GROUPS[0]), &more, &FitKnobs::default(), "test").unwrap()
    })
}

#[test]
fn the_five_groups_build_one_library_without_an_error() {
    let b = seq();
    let errors: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // 37 + 56 + 42 + 34 + 33 Liberty cells; the cell LEF has its tap and filler cells too.
    let lib = &b.library;
    assert_eq!(lib.masters.iter().filter(|m| m.has_liberty).count(), 202);
    assert!(
        // The `library` group name of the INVBUF file, not its file name.
        lib.name
            .starts_with("asap7sc7p5t_INVBUF_RVT_TT_nldm_211120+"),
        "{}",
        lib.name
    );
    assert_eq!(lib.name.matches('+').count(), 4);
    // The macros that only a later file has are not LEF-only.
    let lef_only = b
        .diags
        .iter()
        .find(|d| d.code().as_str() == "LB0012")
        .map_or(0, |d| d.payload["count"].as_u64().unwrap());
    assert_eq!(
        lef_only,
        u64::try_from(lib.masters.len()).unwrap() - 202,
        "{:?}",
        b.diags
    );
}

#[test]
fn a_file_with_other_units_is_lb0074() {
    let hd = sc_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let other = SourceFile {
        bytes: std::fs::read(&hd).unwrap(),
        path: hd.display().to_string(),
    };
    let err = build_multi(&inputs(SEQ), &[other], &FitKnobs::default(), "test").unwrap_err();
    let d = err.iter().find(|d| d.code().as_str() == "LB0074").unwrap();
    assert!(
        d.message.contains("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "{}",
        d.message
    );
}

fn rc(layer: &str, r: f64, c: f64) -> LayerRc {
    LayerRc {
        layer: layer.to_owned(),
        resistance_kohm_per_um: r,
        capacitance_ff_per_um: c,
    }
}

fn with_rc(tech_rc: &TechRc) -> Result<Built, Vec<sc_api::diag::Diagnostic>> {
    let more: Vec<SourceFile> = GROUPS[1..].iter().map(|g| file(g)).collect();
    build_multi_rc(
        &inputs(GROUPS[0]),
        &more,
        &FitKnobs::default(),
        tech_rc,
        "test",
    )
}

#[test]
fn the_lef_has_no_layer_rc_and_the_parameter_gives_it() {
    let plain = seq();
    let m2 = |b: &Built| {
        let l = b.library.layers.iter().find(|l| l.name == "M2").unwrap();
        (l.r_kohm_per_um, l.c_ff_per_um)
    };
    assert_eq!(m2(plain), (None, None));
    let p = TechRc {
        layers: vec![rc("M1", 0.07, 0.0001), rc("M2", 0.0297127, 0.174942)],
        vias: vec![ViaRc {
            layer: "V1".into(),
            resistance_kohm: 0.0172,
        }],
    };
    let b = with_rc(&p).unwrap();
    assert_eq!(m2(&b), (Some(0.0297127), Some(0.174942)));
    let v1 = b.library.layers.iter().find(|l| l.name == "V1").unwrap();
    assert_eq!(v1.via_r_kohm, Some(0.0172));
    // The LEF has nothing to replace: no LB0076 note.
    assert!(b.diags.iter().all(|d| d.code().as_str() != "LB0076"));
    // The library and its input hash carry the parameter.
    assert_ne!(b.input_hash, plain.input_hash);
    assert_ne!(b.digest, plain.digest);
    let p2 = TechRc {
        layers: vec![rc("M1", 0.07, 0.0001), rc("M2", 0.03, 0.174942)],
        vias: p.vias.clone(),
    };
    assert_ne!(with_rc(&p2).unwrap().input_hash, b.input_hash);
}

#[test]
fn a_parameter_layer_the_lef_lacks_is_lb0075() {
    let e = with_rc(&TechRc {
        layers: vec![rc("M12", 0.01, 0.1)],
        vias: vec![],
    })
    .unwrap_err();
    let d = e.iter().find(|d| d.code().as_str() == "LB0075").unwrap();
    assert!(d.message.contains("`M12`"), "{}", d.message);
}

#[test]
fn the_site_comes_from_the_cell_lef() {
    let lib = &seq().library;
    let s = lib
        .sites
        .iter()
        .position(|s| s.name == "asap7sc7p5t")
        .unwrap();
    assert_eq!(lib.sites[s].size, sc_core::geom::Point { x: 54, y: 270 });
    let dff = lib
        .masters
        .iter()
        .find(|m| m.name == "DFFHQNx1_ASAP7_75t_R")
        .unwrap();
    assert_eq!(dff.site.map(sc_core::id::SiteId::index), Some(s));
}

#[test]
fn the_integrated_clock_gate_is_stored_with_its_test_pin() {
    let lib = &seq().library;
    let icg = lib
        .masters
        .iter()
        .find(|m| m.name == "ICGx1_ASAP7_75t_R")
        .unwrap();
    let s = icg.seq.as_ref().unwrap();
    assert_eq!(s.kind, SeqKind::ClockGate);
    let cg = s.clock_gate.as_ref().unwrap();
    // `latch_posedge_precontrol`, pins CLK, ENA, GCLK and SE.
    assert!(cg.latch_based);
    assert_eq!(
        (cg.edge, cg.test),
        (GateEdge::Rising, GateTest::BeforeLatch)
    );
    let pin = |i: u16| icg.pins[usize::from(i)].name.as_str();
    assert_eq!(
        (pin(cg.clock), pin(cg.enable), pin(cg.out)),
        ("CLK", "ENA", "GCLK")
    );
    assert_eq!(cg.test_pin.map(pin), Some("SE"));
}

#[test]
fn the_parallel_run_length_thresholds_are_on_the_grid() {
    // M8 of the tech LEF: `PARALLELRUNLENGTH 0.0 0.39975 1.19975 1.79975` and widths
    // `0.05975 ...`, a quarter DBU below a grid point; a run or width above the value is one
    // above its floor.
    let lib = &seq().library;
    let m8 = lib.layers.iter().position(|l| l.name == "M8").unwrap();
    let tables = &lib.route.layers[m8].spacing_tables;
    let Some(SpacingTable::ParallelRunLength {
        lengths, widths, ..
    }) = tables.first()
    else {
        panic!("{tables:?}");
    };
    assert_eq!(lengths, &[0, 399, 1199, 1799]);
    assert_eq!(widths[..2], [0, 59]);
}

/// A timing group whose `related_pin` is an output (`FAx1` and `HAxp5`, `CON` to `SN`; Liberty RM
/// R-2020.09 p330) is an arc from the output pin with a delay fit, and its gain unit is the
/// smallest input capacitance of the cell.
#[test]
fn output_related_pin_arcs_have_a_fit() {
    let lib = &seq().library;
    for cell in ["FAx1_ASAP7_75t_R", "HAxp5_ASAP7_75t_R"] {
        let m = lib.masters.iter().find(|m| m.name == cell).unwrap();
        let pin = |n: &str| m.pins.iter().position(|p| p.name == n).unwrap();
        let (con, sn) = (pin("CON"), pin("SN"));
        let arcs: Vec<_> = m
            .arcs
            .iter()
            .filter(|a| usize::from(a.from) == con && usize::from(a.to) == sn)
            .collect();
        assert!(!arcs.is_empty(), "{cell}");
        for a in arcs {
            assert!(a.fit.is_some(), "{cell}: CON -> SN has no fit");
        }
        let smallest = m
            .pins
            .iter()
            .filter(|p| p.direction == sc_db::library::PinDirection::Input)
            .map(|p| p.cap_ff)
            .fold(f64::MAX, f64::min);
        assert_eq!(
            m.gain_cap_ff(u16::try_from(con).unwrap()).to_bits(),
            smallest.to_bits()
        );
    }
    let d: Vec<_> = seq()
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0081")
        .collect();
    assert_eq!(d.len(), 1);
    assert!(d[0].payload["count"].as_u64().unwrap() >= 10);
    assert!(
        d[0].message.contains("FAx1_ASAP7_75t_R"),
        "{}",
        d[0].message
    );
}

/// The `LEF58_*` property rules reach the library in DBU. A length off the grid is rounded to
/// the nearest DBU, halves away from zero (`LB0084`, one note per layer): M1 `EOLKEEPOUT
/// 0.01825` is 18, M2 `EXTENSION 0.0 0.0125 0.031` is 0, 13 and 31, V3 `EOL 0.02425` is 24.
#[test]
fn the_property_rules_are_in_dbu() {
    let b = seq();
    let lib = &b.library;
    let at = |name: &str| {
        let i = lib.layers.iter().position(|l| l.name == name).unwrap();
        &lib.route.layers[i]
    };
    assert_eq!(at("M1").eol_keepout[0].eol_width, 18);
    let k = &at("M2").eol_keepout[0];
    assert_eq!((k.backward, k.side, k.forward), (0, 13, 31));
    let e = &at("M2").eol_spacing[0];
    assert_eq!((e.space, e.eol_width, e.within), (18, 25, 20));
    assert_eq!(
        at("M2").width_tables[0].widths,
        [18, 90, 162, 234, 306, 378]
    );
    assert_eq!(at("M2").pitch.as_ref().unwrap().first_last, Some(45));
    let sc_db::library::CutEnclosureKind::Eol { eol_width, .. } = at("V3").cut_enclosure[1].kind
    else {
        panic!()
    };
    assert_eq!(eol_width, 24);
    assert_eq!(at("V4").cut_classes[2].length, Some(216));
    assert_eq!(at("M8").minimum_cut[0].width, 1805);
    let notes: Vec<&str> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0084")
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        notes.iter().any(|m| m.starts_with("layer M1: 1 LEF58")),
        "{notes:?}"
    );
    assert!(
        !notes.iter().any(|m| m.starts_with("layer V4:")),
        "{notes:?}"
    );
}
