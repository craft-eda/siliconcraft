//! The scan roles of flops: from `test_cell` (sky130) and by function (ASAP7), checked against
//! the function of the cell.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Severity;
use craft_db::library::{FnVar, Function, Master, ScanSource, SeqKind};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, build, build_multi};

fn read(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static sc_libbuild::Built {
    static B: std::sync::OnceLock<sc_libbuild::Built> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: read(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: read(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| read(p)).collect(),
        };
        build(&inputs, "test").unwrap()
    })
}

fn asap7() -> &'static sc_libbuild::Built {
    static B: std::sync::OnceLock<sc_libbuild::Built> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let dir = craft_testdata::asap7();
        let names = [
            "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib",
            "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_AO_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_OA_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib",
        ];
        let inputs = LibInputs {
            liberty: read(&dir.join(names[0])),
            tech_lef: read(&dir.join("asap7_tech_1x_201209.lef")),
            cell_lefs: vec![read(&dir.join("asap7sc7p5t_28_R_1x_220121a.lef"))],
        };
        let more: Vec<_> = names[1..].iter().map(|n| read(&dir.join(n))).collect();
        build_multi(&inputs, &more, &FitKnobs::default(), "test").unwrap()
    })
}

fn master<'a>(m: &'a [Master], name: &str) -> &'a Master {
    m.iter().find(|m| m.name == name).unwrap()
}

fn pin_name(m: &Master, i: u16) -> &str {
    &m.pins[usize::from(i)].name
}

#[test]
fn sky130_sdfrtp_has_scan_roles_from_its_test_cell() {
    let b = sky130();
    let m = master(&b.library.masters, "sky130_fd_sc_hd__sdfrtp_1");
    let seq = m.seq.as_ref().unwrap();
    let r = seq.scan.as_ref().unwrap();
    assert_eq!(pin_name(m, r.scan_in), "SCD");
    assert_eq!(pin_name(m, r.scan_enable), "SCE");
    assert!(r.enable_active_high);
    assert_eq!(pin_name(m, r.scan_out), "Q");
    assert!(!r.inverted);
    assert_eq!(r.source, ScanSource::TestCell);
    let d = u16::try_from(m.pins.iter().position(|p| p.name == "D").unwrap()).unwrap();
    assert_eq!(
        r.functional_next_state,
        Function::TruthTable {
            vars: vec![FnVar::Pin(d)],
            bits: 0b10
        }
    );
    // The reset stays: the flop is still a flop with an asynchronous clear.
    assert!(seq.clear.is_some());
    assert_eq!(seq.kind, SeqKind::Flop);
}

#[test]
fn asap7_sdfh_has_scan_roles_by_function() {
    let b = asap7();
    let m = master(&b.library.masters, "SDFHx1_ASAP7_75t_R");
    let r = m.seq.as_ref().unwrap().scan.as_ref().unwrap();
    assert_eq!(pin_name(m, r.scan_in), "SI");
    assert_eq!(pin_name(m, r.scan_enable), "SE");
    assert!(r.enable_active_high);
    assert_eq!(pin_name(m, r.scan_out), "QN");
    assert!(r.inverted);
    assert_eq!(r.source, ScanSource::Function);
}

#[test]
fn a_library_found_by_function_gives_one_note() {
    let b = asap7();
    let notes: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0130")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.starts_with("cell SDFHx1_ASAP7_75t_R: "),
        "{}",
        notes[0].message
    );
    let n = b
        .library
        .masters
        .iter()
        .filter(|m| m.seq.as_ref().is_some_and(|s| s.scan.is_some()))
        .count();
    assert!(n > 1);
    assert!(
        notes[0].message.ends_with(&format!("({n} occurrences)")),
        "{} vs {n}",
        notes[0].message
    );
}

#[test]
fn plain_flops_have_no_scan_roles() {
    let b = sky130();
    let m = master(&b.library.masters, "sky130_fd_sc_hd__dfrtp_1");
    assert!(m.seq.as_ref().unwrap().scan.is_none());
    let a = asap7();
    let m = master(&a.library.masters, "DFFHQNx1_ASAP7_75t_R");
    assert!(m.seq.as_ref().unwrap().scan.is_none());
}

#[test]
fn sky130_sdf_cells_all_have_roles_and_nothing_else_does() {
    let b = sky130();
    for m in &b.library.masters {
        let has = m.seq.as_ref().is_some_and(|s| s.scan.is_some());
        let want = m.name.contains("__sdf") || m.name.contains("__sedf");
        assert_eq!(has, want, "{}", m.name);
    }
}
