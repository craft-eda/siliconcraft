//! The test parser: round trip and refusals.

use sc_stil::testing::parse;
use sc_stil::write;

use crate::sample;

#[test]
fn stil_round_trips_through_the_test_parser() {
    let p = sample();
    let back = parse(&write(&p)).unwrap();
    assert_eq!(back, p.canonical());
    // A second round gives the same text.
    assert_eq!(write(&back), write(&p));
}

#[test]
fn comments_and_layout_do_not_matter() {
    let text = write(&sample()).replace('\n', " // a comment\n/* and another */ ");
    assert_eq!(parse(&text).unwrap(), sample().canonical());
}

#[test]
fn a_scan_length_that_is_not_the_cell_count_is_refused() {
    let text = write(&sample()).replace("ScanLength 3;", "ScanLength 4;");
    assert_eq!(
        parse(&text).unwrap_err(),
        "chain `chain0` has ScanLength 4 and 3 cells"
    );
}

#[test]
fn a_group_that_is_not_the_signals_is_refused() {
    let text = write(&sample()).replace("\"_so\" = '\"so0\"'", "\"_so\" = '\"si0\"'");
    assert_eq!(
        parse(&text).unwrap_err(),
        "the signal groups are not the inputs, outputs, scan ins and scan outs of the signals and chains"
    );
}

#[test]
fn a_header_of_another_version_is_refused() {
    let text = write(&sample()).replace("STIL 1.0 { Design 2005; }", "STIL 1.0;");
    let e = parse(&text).unwrap_err();
    assert!(e.contains("expected `{`"), "{e}");
}

#[test]
fn a_statement_outside_the_subset_is_refused() {
    let text = write(&sample()).replace("ScanMasterClock", "ScanSlaveClock");
    let e = parse(&text).unwrap_err();
    assert!(e.contains("expected `ScanCells`"), "{e}");
}

#[test]
fn a_time_without_a_unit_is_refused() {
    let text = write(&sample()).replace("Period '100ns'", "Period '100'");
    assert_eq!(
        parse(&text).unwrap_err(),
        "the time `100` has no unit `ns` or `ps`"
    );
}

#[test]
fn a_clock_that_is_not_a_pulse_is_refused() {
    let text = write(&sample()).replace("'50ns' U; '75ns' D;", "'50ns' U;");
    assert_eq!(
        parse(&text).unwrap_err(),
        "the waveform of the clock `clk` is not a pulse `P` = D U D"
    );
}

#[test]
fn a_block_that_ends_early_is_refused() {
    let text = write(&sample());
    let at = text.find("        C {").unwrap() + "        C {".len();
    let e = parse(&text[..at]).unwrap_err();
    assert!(e.ends_with("expected a quoted name, found None"), "{e}");
}

#[test]
fn marks_and_scan_inversion_give_the_inversion_of_each_cell() {
    let mut p = sample();
    for (k, inv) in [true, false, true].into_iter().enumerate() {
        p.chains[0].cells[k].inverted = inv;
    }
    assert_eq!(parse(&write(&p)).unwrap(), p.canonical());
    p.chains[0].cells[0].inverted = false;
    assert_eq!(parse(&write(&p)).unwrap(), p.canonical());
}

#[test]
fn a_mark_on_the_first_cell_is_the_inversion_in_front_of_its_state() {
    let text = write(&sample()).replace("\"ff0\"", "!\"ff0\"");
    let p = parse(&text).unwrap();
    let cells = &p.chains[0].cells;
    assert!(cells[0].input_inverted);
    assert_eq!(
        cells
            .iter()
            .map(|c| (c.inverted, c.input_inverted))
            .collect::<Vec<_>>(),
        [(false, true), (true, false), (true, false)]
    );
}

#[test]
fn inversions_in_front_of_the_states_round_trip_in_canonical_form() {
    let mut p = sample();
    // ff0 inverts in front of its state, u1/ff1 in front of and behind it, ff2 in front.
    for (k, (inv, input)) in [(false, true), (true, true), (false, true)]
        .into_iter()
        .enumerate()
    {
        p.chains[0].cells[k].inverted = inv;
        p.chains[0].cells[k].input_inverted = input;
    }
    let c = p.canonical();
    assert_eq!(
        c.chains[0]
            .cells
            .iter()
            .map(|c| (c.inverted, c.input_inverted))
            .collect::<Vec<_>>(),
        [(true, true), (false, false), (false, false)]
    );
    assert_eq!(parse(&write(&p)).unwrap(), c);
    assert_eq!(write(&c), write(&p));
}
