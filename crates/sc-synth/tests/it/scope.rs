//! Scoped maps: the critical-set selector on hand slacks. The regions of
//! the netlist are in `net_region.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; the literals are named as in the formulas"
)]

use sc_synth::Critical;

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

/// A worst path of 300 ps that fails by all of it: no halving.
fn band(range: f64) -> sc_synth::BandIn {
    sc_synth::BandIn {
        path_ps: 300.0,
        wns_ps: -300.0,
        range,
        narrow: 0.2,
        widened: 0,
    }
}

#[test]
fn the_epsilon_is_the_measured_timer_error() {
    let (eps, note) =
        sc_synth::critical_epsilon(band(0.1), false, Some(&timer_error(40.0)), "gain");
    assert_eq!((eps, note.is_none()), (40.0, true));
}

#[test]
fn a_range_knob_off_its_default_overrides_the_measured_error_with_syn0461() {
    let (eps, note) = sc_synth::critical_epsilon(band(0.5), true, Some(&timer_error(40.0)), "gain");
    assert_eq!(eps, 150.0);
    let note = note.unwrap();
    assert_eq!(note.code().as_str(), "SYN0461");
    assert!(
        note.message.contains("is given as 0.5")
            && note
                .message
                .contains("0.5 times the delay of the worst path")
            && note
                .message
                .contains("in place of the measured timer error of 40 ps"),
        "{}",
        note.message
    );
    // A knob given at its default value is still the user's.
    let (eps, note) = sc_synth::critical_epsilon(band(0.1), true, Some(&timer_error(40.0)), "gain");
    assert_eq!(eps, 30.0);
    assert_eq!(note.unwrap().code().as_str(), "SYN0461");
    // With no measured error the message names none.
    let (_, note) = sc_synth::critical_epsilon(band(0.5), true, None, "gain");
    let note = note.unwrap();
    assert!(
        note.message
            .ends_with("0.5 times the delay of the worst path")
            && !note.message.contains("measured"),
        "{}",
        note.message
    );
}

#[test]
fn without_a_measured_error_the_registered_range_is_used_with_syn0465() {
    // The range of the input is not read here: the registered value applies.
    let (eps, note) = sc_synth::critical_epsilon(band(0.9), false, None, "gain");
    assert_eq!(eps, 0.03 * 300.0);
    let note = note.unwrap();
    assert_eq!(note.code().as_str(), "SYN0465");
    assert!(
        note.message.contains("gain")
            && note
                .message
                .ends_with("`map.critical_range` of 0.03 times the delay of the worst path"),
        "{}",
        note.message
    );
}

/// The band is a share of the delay of the worst path while the worst slack is at least
/// `narrow` times that delay below zero, and half as wide for each halving of the worst slack
/// from there: by hand for a path of 1000 ps, a range of 0.04 and a narrowing at 0.2.
#[test]
fn the_band_is_a_share_of_the_path_halved_for_each_halving_of_the_worst_slack() {
    let at = |wns: f64| sc_synth::critical_band_ps(0.04, 0.2, 1000.0, wns);
    // Far from the target: the same band whatever the worst slack is.
    for wns in [-900.0, -500.0, -201.0, -200.0] {
        assert_eq!(at(wns), (40.0, 0), "{wns}");
    }
    // Below 200 ps, once; below 100 ps, twice; below 50 ps, three times.
    for (wns, band, n) in [
        (-199.9, 20.0, 1),
        (-100.0, 20.0, 1),
        (-99.9, 10.0, 2),
        (-50.0, 10.0, 2),
        (-49.9, 5.0, 3),
    ] {
        assert_eq!(at(wns), (band, n), "{wns}");
    }
    // Between two steps the band does not move with the worst slack, so a clock period a few
    // ps away takes the same gates; a band of a share of the worst slack would move.
    assert_eq!(at(-150.0), at(-152.0));
    assert_eq!(at(-600.0), at(-602.0));
    // No narrowing with 0, and a worst slack of nearly zero leaves no band.
    assert_eq!(
        sc_synth::critical_band_ps(0.04, 0.0, 1000.0, -1.0),
        (40.0, 0)
    );
    let (band, n) = at(-1.0e-30);
    assert!(band < 1.0e-15 && n == 64, "{band} {n}");
}

/// The note of the epsilon says how often the band was halved.
#[test]
fn the_note_of_a_narrowed_band_names_the_halvings() {
    let b = sc_synth::BandIn {
        path_ps: 1000.0,
        wns_ps: -60.0,
        range: 0.04,
        narrow: 0.2,
        widened: 0,
    };
    let (eps, note) = sc_synth::critical_epsilon(b, true, None, "gain");
    assert_eq!(eps, 10.0);
    let m = note.unwrap().message;
    assert!(
        m.ends_with("0.04 times the delay of the worst path, halved 2 times for a worst slack within 0.2 times that delay (`map.critical_narrow`)"),
        "{m}"
    );
}

/// A loop of rounds doubles the band after a round that changed nothing: the epsilon is the
/// band of the rule times two for each doubling, from the knob, from the registered range and
/// from a measured error.
#[test]
fn the_band_is_doubled_once_for_each_widening() {
    let b = |widened| sc_synth::BandIn {
        path_ps: 1000.0,
        wns_ps: -60.0,
        range: 0.04,
        narrow: 0.2,
        widened,
    };
    assert_eq!(sc_synth::critical_epsilon(b(0), true, None, "gain").0, 10.0);
    assert_eq!(sc_synth::critical_epsilon(b(1), true, None, "gain").0, 20.0);
    assert_eq!(sc_synth::critical_epsilon(b(3), true, None, "gain").0, 80.0);
    // The registered range of 0.03: 30 ps of the path, halved twice, doubled twice.
    assert_eq!(
        sc_synth::critical_epsilon(b(2), false, None, "gain").0,
        30.0
    );
    let measured = sc_synth::TimerError {
        ps: 7.0,
        source: "a test".to_owned(),
    };
    let (eps, note) = sc_synth::critical_epsilon(b(1), false, Some(&measured), "gain");
    assert_eq!((eps, note.is_none()), (14.0, true));
}
