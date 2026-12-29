//! The lib build on the `ICsprout55` kit as published (needs `SC_ICS55` and `SC_ICS55_SRAM`, set by
//! `nix develop`; the test skips with a printed reason when one is not set): the TT 1.20 V 25 C
//! Liberty files of the HVT, SVT and LVT cells, the three cell LEF files, the I/O cells and the
//! SRAM macros in one library. One test builds it once and checks it.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::PathBuf;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::library::{IoRole, MasterClass, PinDirection, Role};
use sc_libbuild::{Built, FitKnobs, LibInputs, SourceFile, TechRc, build_multi_vt};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn build_kit() -> Option<Result<Built, Vec<Diagnostic>>> {
    let (Some(ics), Some(sram)) = (sc_testdata::ics55(), sc_testdata::ics55_sram()) else {
        println!("skipped: SC_ICS55 or SC_ICS55_SRAM is not set");
        return None;
    };
    let lib = |vt: &str| {
        ics.join(vt)
            .join(format!("ICsprout55_9T{vt}_tt_v1p2_25c_basic_nldm.lib"))
    };
    let mut liberty: Vec<PathBuf> = vec![lib("HVT"), lib("SVT"), lib("LVT")];
    let mut labels: Vec<String> = vec!["HVT".into(), "SVT".into(), "LVT".into()];
    liberty.push(ics.join("io/ic055l_gpio3p3v_cdg_tt_v1p20_v3p30_25c_nldm.lib"));
    labels.push("IO".into());
    let mut lefs: Vec<PathBuf> = ["HVT", "SVT", "LVT"]
        .iter()
        .map(|vt| ics.join(vt).join(format!("ICsprout55_9T{vt}_basic.lef")))
        .collect();
    lefs.push(ics.join("io/IC055L_GPIO3P3V_CDG_6M.lef"));
    lefs.push(ics.join("io/IC055L_PAD_1P6M_5IM_T4M2.lef"));
    for m in sc_testdata::ICS55_SRAM_MACROS {
        liberty.push(sram.join(format!("{m}_tt1p2v25cctyp.lib")));
        labels.push(format!("SRAM_{m}"));
        lefs.push(sram.join(format!("{m}.lef")));
    }
    let inputs = LibInputs {
        liberty: file(&liberty[0]),
        tech_lef: file(&ics.join("tech/N551P6M_ecos.lef")),
        cell_lefs: lefs.iter().map(|p| file(p)).collect(),
    };
    let more: Vec<SourceFile> = liberty[1..].iter().map(|p| file(p)).collect();
    // The Vt classes are declared for the three cell libraries; the I/O cells and the SRAM
    // macros are no Vt class of the core, so their labels name the file.
    Some(build_multi_vt(
        &inputs,
        &more,
        &FitKnobs::default(),
        &TechRc::default(),
        &labels,
        "test",
    ))
}

/// The codes of the build of the published files, sorted.
const KNOWN_CODES: [&str; 24] = [
    "LB0008", "LB0009", "LB0010", "LB0012", "LB0019", "LB0020", "LB0021", "LB0028", "LB0033",
    "LB0035", "LB0036", "LB0043", "LB0079", "LB0099", "LB0117", "LB0126", "LB0129", "LB0130",
    "LB0144", "LB0157", "LB0174", "LEF0003", "LEF0012", "LIB0005",
];

fn print_all(d: &[Diagnostic]) {
    for d in d {
        println!("{:?} {} {}", d.severity(), d.code().as_str(), d.message);
    }
}

fn the_diagnostics_are_the_known_ones(b: &Built) {
    print_all(&b.diags);
    let errors: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let codes: std::collections::BTreeSet<&str> =
        b.diags.iter().map(|d| d.code().as_str()).collect();
    println!("{codes:?}");
    assert_eq!(
        codes.into_iter().collect::<Vec<_>>(),
        KNOWN_CODES,
        "a code was added or went away: check the new diagnostics"
    );
}

fn every_vt_class_has_its_cells(b: &Built) {
    let count = |vt: &str| {
        b.library
            .masters
            .iter()
            .filter(|m| m.vt_class.as_deref() == Some(vt))
            .count()
    };
    println!(
        "HVT {} SVT {} LVT {}",
        count("HVT"),
        count("SVT"),
        count("LVT")
    );
    assert_eq!((count("HVT"), count("SVT"), count("LVT")), (715, 715, 715));
    let m = |n: &str| b.library.masters.iter().find(|m| m.name == n).unwrap();
    assert_eq!(m("CLKINVX1_9TLVT").vt_class.as_deref(), Some("LVT"));
}

fn the_io_cells_have_roles(b: &Built) {
    let io = b.library.io_cells();
    for c in &io {
        println!("{} {:?}", b.library.masters[c.master].name, c.role);
    }
    let n = |f: &dyn Fn(&Role) -> bool| io.iter().filter(|c| f(&c.role)).count();
    assert_eq!(io.len(), 44);
    assert_eq!(n(&|r| *r == Role::Decided(IoRole::SignalPad)), 7);
    assert_eq!(n(&|r| *r == Role::Decided(IoRole::SupplyPad)), 19);
    assert_eq!(n(&|r| *r == Role::Decided(IoRole::Corner)), 1);
    assert_eq!(
        n(&|r| *r == Role::Ambiguous(vec![IoRole::Corner, IoRole::Filler, IoRole::Break])),
        8
    );
    for (name, role) in [
        ("PCORNER", IoRole::Corner),
        ("PVDD1", IoRole::SupplyPad),
        ("PDBSDU", IoRole::SignalPad),
    ] {
        let c = io
            .iter()
            .find(|c| b.library.masters[c.master].name == name)
            .unwrap();
        assert_eq!(c.role, Role::Decided(role), "{name}");
    }
}

fn the_sram_macros_have_their_pins(b: &Built) {
    for name in sc_testdata::ICS55_SRAM_MACROS {
        let m = b.library.masters.iter().find(|m| m.name == name).unwrap();
        assert!(m.has_liberty, "{name}");
        assert_eq!(m.class, MasterClass::Block, "{name}");
        let pin = |n: &str| {
            m.pins
                .iter()
                .find(|p| p.name == n)
                .unwrap_or_else(|| panic!("{name} {n}"))
        };
        assert_eq!(pin("CLK").direction, PinDirection::Input);
        assert_eq!(pin("Q[0]").direction, PinDirection::Output);
        assert_eq!(pin("A[0]").direction, PinDirection::Input);
        assert!(
            !pin("D[0]").shapes.is_empty(),
            "{name}: the LEF shape is merged"
        );
    }
    let pins = |n: &str| {
        b.library
            .masters
            .iter()
            .find(|m| m.name == n)
            .unwrap()
            .pins
            .len()
    };
    assert_eq!(pins("ics55_ecos_sram_256x8_m32"), 42);
    assert_eq!(pins("ics55_ecos_sram_64x28_m8_vt5"), 100);
    assert_eq!(pins("ics55_ecos_sram_1024x32_m4_vt2"), 116);
}

/// The published LEF files name two input pins of the four Booth encoder cells `MET1` and
/// `MET2`; the Liberty and Verilog files of the same release name them `M1` and `M2`. The build
/// leaves those cells out, one `LB0174` warning each, and no other cell is affected.
fn the_booth_encoder_cells_with_other_pin_names_are_left_out(b: &Built) {
    let w: Vec<&str> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0174")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(w.len(), 12, "{w:?}");
    assert!(
        w.iter()
            .any(|m| m.starts_with("cell `BENCX1_9TSVT` is left out: ")
                && m.ends_with("only in Liberty: `M1`, `M2`; only in LEF: `MET1`, `MET2`")),
        "{w:?}"
    );
    assert!(
        b.library
            .masters
            .iter()
            .all(|m| !m.name.starts_with("BENC"))
    );
}

/// One build of the kit (nextest runs each test in its own process, and the build is about 4 GB,
/// so the checks share it): no error, the exact set of codes, the Vt classes, the I/O roles and
/// the SRAM macros. Skips with a printed reason when the kit is not there.
#[test]
fn the_kit_builds_one_library_with_the_known_diagnostics() {
    let b = match build_kit() {
        Some(Ok(b)) => b,
        Some(Err(d)) => {
            print_all(&d);
            panic!("the build failed");
        }
        None => return,
    };
    the_diagnostics_are_the_known_ones(&b);
    every_vt_class_has_its_cells(&b);
    the_io_cells_have_roles(&b);
    the_sram_macros_have_their_pins(&b);
    the_booth_encoder_cells_with_other_pin_names_are_left_out(&b);
}
