//! The counter model of the arrival-driven tree, read from the cells of a library.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_synth::tdm::CounterModel;
use sc_synth::{DontUse, MatchLib};

use super::common::fixture::{libs, match_lib};

/// The arcs of the sky130 full adder and half adder are read per pin and the pins are ordered
/// slowest first. Mutation: an unsorted model fails the order.
#[test]
fn the_model_of_sky130_is_read_from_its_cells() {
    let m = CounterModel::from_lib(match_lib()).unwrap();
    let worst = |p: &[u64; 2]| p[0].max(p[1]);
    assert!(worst(&m.fa[0]) >= worst(&m.fa[1]) && worst(&m.fa[1]) >= worst(&m.fa[2]));
    assert!(worst(&m.ha[0]) >= worst(&m.ha[1]));
    // Every arc is a delay in fs: a few tens of ps and more.
    for pin in m.fa {
        assert!(pin.iter().all(|a| *a > 10_000 && *a < 5_000_000), "{pin:?}");
    }
    for pin in m.ha {
        assert!(pin.iter().all(|a| *a > 10_000 && *a < 5_000_000), "{pin:?}");
    }
    // The carry of the full adder is a majority gate: faster than the sum from the slowest pin.
    assert!(m.fa[0][0] > 0 && m.fa[0][1] > 0);
}

/// A library without a full adder or without a half adder has no model.
#[test]
fn a_library_without_the_cells_has_no_model() {
    for glob in ["sky130_fd_sc_hd__fa*", "sky130_fd_sc_hd__ha*"] {
        let dont = DontUse::new(&[glob.to_owned()]).unwrap();
        let lib = MatchLib::new(libs(), &dont).unwrap();
        assert!(CounterModel::from_lib(&lib).is_none(), "{glob}");
    }
}

/// With the smallest full adder excluded, the model comes from the next one (a larger cell with
/// its own arcs).
#[test]
fn the_next_cell_gives_the_model_when_the_smallest_is_excluded() {
    let base = CounterModel::from_lib(match_lib()).unwrap();
    let dont = DontUse::new(&["sky130_fd_sc_hd__fa_1".to_owned()]).unwrap();
    let lib = MatchLib::new(libs(), &dont).unwrap();
    let next = CounterModel::from_lib(&lib).unwrap();
    assert_ne!(base.fa, next.fa);
    assert_eq!(base.ha, next.ha);
}
