//! The `test_cell` group and `signal_type` are read, not dropped (Reference Manual R-2020.09,
//! p218 to p222 and p274).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Severity;
use craft_format::coverage::Support;
use craft_liberty::{self as liberty, SignalType};

const SDF: &str = r#"
library (l) {
  delay_model : table_lookup;
  cell (sdf) {
    area : 1;
    ff ("IQ", "IQN") {
      clocked_on : "CLK";
      next_state : "(D&!SCE)|(SCD&SCE)";
    }
    pin (CLK) { direction : input; clock : true; }
    pin (D) { direction : input; }
    pin (SCD) { direction : input; signal_type : "test_scan_in"; }
    pin (SCE) { direction : input; signal_type : "test_scan_enable"; }
    pin (Q) { direction : output; function : "IQ"; }
    test_cell () {
      ff ("IQ", "IQN") {
        clocked_on : "CLK";
        next_state : "D";
      }
      pin (CLK) { direction : input; }
      pin (D) { direction : input; }
      pin (SCD) { direction : input; signal_type : "test_scan_in"; }
      pin (SCE) { direction : input; signal_type : "test_scan_enable"; }
      pin (Q) {
        direction : output;
        function : "IQ";
        signal_type : "test_scan_out";
      }
    }
  }
}
"#;

#[test]
fn test_cell_constructs_are_supported() {
    for (context, name) in [
        ("cell", "test_cell"),
        ("test_cell", "ff"),
        ("test_cell", "pin"),
        ("test_cell.pin", "function"),
        ("test_cell.pin", "signal_type"),
        ("pin", "signal_type"),
    ] {
        let c = liberty::constructs::find(context, name).unwrap();
        assert_eq!(c.support, Support::Supported, "{context} {name}");
    }
    // What the reader does not use stays classified, with a note.
    for (context, name) in [
        ("test_cell", "ff_bank"),
        ("test_cell", "latch"),
        ("test_cell", "statetable"),
        ("test_cell.pin", "statetable"),
        ("test_cell.pin", "test_output_only"),
        ("pin", "test_output_only"),
    ] {
        let c = liberty::constructs::find(context, name).unwrap();
        assert_eq!(c.support, Support::Ignored, "{context} {name}");
    }
}

#[test]
fn a_test_cell_is_read_with_its_pin_roles() {
    let (lib, diags) = liberty::read(SDF.as_bytes(), "sdf.lib").unwrap();
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
    assert!(
        diags.iter().all(|d| d.code().as_str() != "LIB0005"),
        "nothing of the test cell is dropped: {diags:?}"
    );
    let cell = &lib.cells[0];
    let pin = |n: &str| cell.pins.iter().find(|p| p.name == n).unwrap();
    assert_eq!(
        pin("SCD").signal_type.as_ref().unwrap().value,
        SignalType::TestScanIn
    );
    assert_eq!(
        pin("SCE").signal_type.as_ref().unwrap().value,
        SignalType::TestScanEnable
    );
    assert!(pin("D").signal_type.is_none());
    let t = cell.test_cell.as_ref().unwrap();
    let ff = t.ff.as_ref().unwrap();
    assert_eq!(ff.next_state.as_ref().unwrap().value, "D");
    assert_eq!(ff.clocked_on.as_ref().unwrap().value, "CLK");
    let names: Vec<&str> = t.pins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["CLK", "D", "SCD", "SCE", "Q"]);
    let q = &t.pins[4];
    assert_eq!(q.function.as_ref().unwrap().value, "IQ");
    assert_eq!(
        q.signal_type.as_ref().unwrap().value,
        SignalType::TestScanOut
    );
    assert_eq!(t.pins[2].direction.as_deref(), Some("input"));
}

#[test]
fn every_value_of_signal_type_reads() {
    for (text, want) in [
        ("test_scan_in", SignalType::TestScanIn),
        ("test_scan_in_inverted", SignalType::TestScanInInverted),
        ("test_scan_out", SignalType::TestScanOut),
        ("test_scan_out_inverted", SignalType::TestScanOutInverted),
        ("test_scan_enable", SignalType::TestScanEnable),
        (
            "test_scan_enable_inverted",
            SignalType::TestScanEnableInverted,
        ),
        ("test_scan_clock", SignalType::TestScanClock),
        ("test_scan_clock_a", SignalType::TestScanClockA),
        ("test_scan_clock_b", SignalType::TestScanClockB),
        ("test_clock", SignalType::TestClock),
    ] {
        let src = format!(
            "library (l) {{ delay_model : table_lookup; cell (c) {{ pin (a) {{ \
             direction : input; signal_type : \"{text}\"; }} }} }}"
        );
        let (lib, _) = liberty::read(src.as_bytes(), "x.lib").unwrap();
        assert_eq!(
            lib.cells[0].pins[0].signal_type.as_ref().unwrap().value,
            want,
            "{text}"
        );
    }
}

#[test]
fn a_signal_type_that_is_not_in_the_reference_is_lib0017() {
    let src = "library (l) { delay_model : table_lookup; cell (c) { pin (a) { \
               direction : input; signal_type : \"test_scan_sideways\"; } } }";
    let errors = liberty::read(src.as_bytes(), "x.lib").unwrap_err();
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0017")
        .unwrap();
    assert!(
        d.message
            .contains("`test_scan_sideways` is not a value of `signal_type`"),
        "{}",
        d.message
    );
}

#[test]
fn two_test_cells_in_one_cell_are_lib0007() {
    let src = "library (l) { delay_model : table_lookup; cell (c) { test_cell () { } \
               test_cell () { } } }";
    let errors = liberty::read(src.as_bytes(), "x.lib").unwrap_err();
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message
            .contains("a cell can have only one `test_cell` group"),
        "{}",
        d.message
    );
}

#[test]
fn the_groups_of_a_test_cell_the_reader_does_not_use_are_noted() {
    let src = "library (l) { delay_model : table_lookup; cell (c) { test_cell () { \
               latch (\"a\", \"b\") { } } } }";
    let (lib, diags) = liberty::read(src.as_bytes(), "x.lib").unwrap();
    assert!(lib.cells[0].test_cell.is_some());
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "LIB0005")
        .unwrap();
    assert!(d.message.contains("test_cell"), "{}", d.message);
    assert!(d.message.contains("latch"), "{}", d.message);
}

#[test]
fn sky130_scan_flops_carry_their_test_cell() {
    let path = craft_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let src = std::fs::read(&path).unwrap();
    let (lib, _) = liberty::read(&src, "sky130.lib").unwrap();
    let cell = lib
        .cells
        .iter()
        .find(|c| c.name == "sky130_fd_sc_hd__sdfrtp_1")
        .unwrap();
    let t = cell.test_cell.as_ref().unwrap();
    assert_eq!(
        t.ff.as_ref().unwrap().next_state.as_ref().unwrap().value,
        "D"
    );
    let role = |n: &str| {
        t.pins
            .iter()
            .find(|p| p.name == n)
            .unwrap()
            .signal_type
            .as_ref()
            .map(|s| s.value)
    };
    assert_eq!(role("SCD"), Some(SignalType::TestScanIn));
    assert_eq!(role("SCE"), Some(SignalType::TestScanEnable));
    assert_eq!(role("Q"), Some(SignalType::TestScanOut));
    assert_eq!(role("D"), None);
    assert_eq!(
        lib.cells.iter().filter(|c| c.test_cell.is_some()).count(),
        24
    );
}

#[test]
fn a_test_cell_pin_given_twice_is_lib0007() {
    let src = "library (l) { delay_model : table_lookup; cell (c) { test_cell () { \
               pin (a) { direction : input; } pin (a) { direction : input; } } } }";
    let errors = liberty::read(src.as_bytes(), "x.lib").unwrap_err();
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(d.message.contains("has the pin `a` twice"), "{}", d.message);
}
