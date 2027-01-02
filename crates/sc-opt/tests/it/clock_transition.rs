//! The clock slew a setup read takes at a flop clock pin is the one the timer checks at: the
//! transition of an ideal clock (`set_clock_transition`), not the stored slew of the pin, 0.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use craft_db::DesignPlacement;
use craft_kernel::Job;
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::engine::read::setup_clock_slew_ps;
use sc_timing::{Estimator, Scenario, Timer, TimingKnobs, WireKnobs};

#[test]
fn the_setup_read_takes_the_clock_transition_at_the_flop_clock_pin() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/data");
    let text = std::fs::read_to_string(dir.join("clock_transition.sn")).unwrap();
    let mut nt = NetlistText::read(&text, "clock_transition.sn", &dir).unwrap();
    let mut wk = WireKnobs::default();
    if let Some((r, c)) = nt.wire_rc() {
        wk.signal_r_kohm_per_um = r;
        wk.signal_c_ff_per_um = c;
    }
    let db = nt.db_mut();
    let snap = db.snapshot();
    let at = DesignPlacement::of(db.id(), &snap);
    let mut para = Estimator::new();
    let tk = TimingKnobs::default().for_drc(true);
    let (mut tm, _) = Timer::from_db(db, &at, &mut para, &tk, &wk, &Job::new(None)).unwrap();
    tm.update(&Job::new(None)).unwrap();
    tm.forward_ready(&Job::new(None)).unwrap();
    let ck = tm.vertex("f0/CLK").unwrap();
    // The stored slew of an ideal clock pin is 0; the setup table is read at the larger of the
    // two transitions, 200 ps.
    let stored = tm.slew_ready(ck, Scenario(0)).unwrap();
    assert_eq!(stored[1][0], 0.0, "{stored:?}");
    let got = setup_clock_slew_ps(&tm, ck).unwrap();
    assert!((got - 200.0).abs() < 1e-9, "{got}");
}
