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
    // Within r times the WNS (-300): r = 0.5 takes slack <= -150, r = 1.2 takes <= 60.
    let wns = |r: f64| Critical::from_knobs("wns_range", 0.0, r, 0.0).unwrap();
    assert_eq!(picked(wns(0.5)), vec![15, 10]);
    assert_eq!(picked(wns(1.2)), vec![15, 11, 12, 10]);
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

