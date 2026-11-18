//! Scoped maps: the critical-set selector on hand slacks and the map record. The regions of
//! the netlist are in `net_region.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; the literals are named as in the formulas"
)]

use sc_core::id::{InstId, LibCellId};
use sc_synth::{Critical, MapRecord};

/// Six gates (instance IDs 10..16) with these slacks in ps.
const SLACK: [f64; 6] = [-300.0, 50.0, -100.0, f64::INFINITY, f64::NAN, -300.0];
const IDS: [u32; 6] = [15, 11, 12, 13, 14, 10];

fn picked(c: Critical) -> Vec<u32> {
    let p = c.pick(&SLACK, &IDS);
    IDS.iter()
        .zip(p)
        .filter(|(_, p)| *p)
        .map(|(i, _)| *i)
        .collect()
}

#[test]
fn each_selector_mode_picks_the_expected_gates() {
    let slack = |ps: f64| Critical::from_knobs("slack", ps, 0.0, 0.0).unwrap();
    // Below 0 ps: the three negative ones; never the infinite or NaN slack.
    assert_eq!(picked(slack(0.0)), vec![15, 12, 10]);
    assert_eq!(picked(slack(-100.0)), vec![15, 10], "strictly below");
    assert_eq!(picked(slack(1e9)), vec![15, 11, 12, 10]);
    // Within an epsilon of the WNS (-300): 150 ps takes slack <= -150, 360 ps takes <= 60.
    let wns = |eps: f64| Critical::from_knobs("wns_range", 0.0, eps, 0.0).unwrap();
    assert_eq!(picked(wns(150.0)), vec![15, 10]);
    assert_eq!(picked(wns(360.0)), vec![15, 11, 12, 10]);
    // The worst p percent, ties by instance ID: 34 % of 6 is 3 gates (10, 15, 12) rounded up; the
    // tie at -300 ps goes to the lower ID first, so 16 % (one gate, rounded up) takes 10.
    let pct = |p: f64| Critical::from_knobs("percent_cells", 0.0, 0.0, p).unwrap();
    assert_eq!(picked(pct(16.0)), vec![10]);
    assert_eq!(picked(pct(34.0)), vec![15, 12, 10]);
    assert_eq!(picked(pct(100.0)).len(), 6);
    assert_eq!(picked(pct(0.0)), Vec::<u32>::new());
    assert!(Critical::from_knobs("endpoints", 0.0, 0.0, 0.0).is_none());
}

#[test]
fn the_map_record_keeps_the_last_row_of_an_instance_and_edits() {
    let r = MapRecord::new(&[
        (InstId::new(5), LibCellId::new(1)),
        (InstId::new(2), LibCellId::new(3)),
        (InstId::new(5), LibCellId::new(4)),
    ]);
    assert_eq!(r.cell(InstId::new(5)), Some(LibCellId::new(4)));
    assert_eq!(r.cell(InstId::new(2)), Some(LibCellId::new(3)));
    assert_eq!(r.cell(InstId::new(3)), None);
    let r = r.edited(&[InstId::new(2)], &[(InstId::new(9), LibCellId::new(7))]);
    assert_eq!(
        r.rows(),
        vec![
            (InstId::new(5), LibCellId::new(4)),
            (InstId::new(9), LibCellId::new(7))
        ]
    );
}

#[test]
fn wns_range_picks_nothing_when_the_worst_slack_is_met() {
    use sc_synth::Critical;
    let pick = Critical::WnsRange(100.0).pick(&[10.0, 50.0], &[1, 2]);
    assert_eq!(pick, vec![false, false]);
    // A worst slack of exactly zero is met too.
    let pick = Critical::WnsRange(100.0).pick(&[0.0, 50.0], &[1, 2]);
    assert_eq!(pick, vec![false, false]);
    let pick = Critical::WnsRange(100.0).pick(&[-1.0, 500.0], &[1, 2]);
    assert_eq!(pick, vec![true, false]);
}

fn timer_error(ps: f64) -> sc_synth::TimerError {
    sc_synth::TimerError {
        ps,
        source: "nldm against the trial timer".into(),
    }
}

#[test]
fn the_epsilon_is_the_measured_timer_error() {
    let (eps, note) =
        sc_synth::critical_epsilon(-300.0, 0.1, false, Some(&timer_error(40.0)), "gain");
    assert_eq!((eps, note.is_none()), (40.0, true));
}

#[test]
fn a_range_knob_off_its_default_overrides_the_measured_error_with_syn0461() {
    let (eps, note) =
        sc_synth::critical_epsilon(-300.0, 0.5, true, Some(&timer_error(40.0)), "gain");
    assert_eq!(eps, 150.0);
    let note = note.unwrap();
    assert_eq!(note.code().as_str(), "SYN0461");
    assert!(
        note.message.contains("is given as 0.5")
            && note.message.contains("0.5 times the worst slack")
            && note
                .message
                .contains("in place of the measured timer error of 40 ps"),
        "{}",
        note.message
    );
    // A knob given at its default value is still the user's.
    let (eps, note) =
        sc_synth::critical_epsilon(-300.0, 0.1, true, Some(&timer_error(40.0)), "gain");
    assert_eq!(eps, 30.0);
    assert_eq!(note.unwrap().code().as_str(), "SYN0461");
    // With no measured error the message names none.
    let (_, note) = sc_synth::critical_epsilon(-300.0, 0.5, true, None, "gain");
    let note = note.unwrap();
    assert!(
        note.message.ends_with("0.5 times the worst slack") && !note.message.contains("measured"),
        "{}",
        note.message
    );
}

#[test]
fn without_a_measured_error_the_registered_range_is_used_with_syn0465() {
    let (eps, note) = sc_synth::critical_epsilon(-300.0, 0.1, false, None, "gain");
    assert_eq!(eps, 30.0);
    let note = note.unwrap();
    assert_eq!(note.code().as_str(), "SYN0465");
    assert!(note.message.contains("gain"), "{}", note.message);
}
