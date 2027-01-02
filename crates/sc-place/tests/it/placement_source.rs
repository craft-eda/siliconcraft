//! The placement model as the source of a congestion analysis: the nets of an instance from the
//! pin tables, the net numbers, and the view at another epoch.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_core::geom::{Orient, Point};
use craft_core::id::NetId;
use craft_db::PlaceStatus;
use craft_kernel::Job;
use sc_grid::SourceFactory as _;
use sc_place::ModelSource;

use crate::common::{Parts, design, inst, nets as nets_text, nodes, pl, scl};

fn three() -> Parts {
    Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false), ("c", 2, 4, false)]),
        nets: nets_text(&[
            &[("a", -2.0, -1.0), ("b", 0.0, 0.0)],
            &[("b", 0.0, 0.0), ("c", 0.0, 0.0)],
        ]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 0, false), ("c", 30, 0, false)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    }
}

#[test]
fn the_nets_of_an_instance_are_the_rows_that_hold_a_pin_on_it() {
    let db = design(&three());
    let snap = db.snapshot();
    let opened = ModelSource::open(&snap, &Job::new(None)).unwrap();
    let m = &opened.extra;
    for name in ["a", "b", "c"] {
        let i = inst(&db, name);
        let obj = u32::try_from(m.obj_of(i).unwrap()).unwrap();
        let want: Vec<u32> = (0..m.nets.rows())
            .filter(|&n| m.nets.row(n).iter().any(|p| p.obj == obj))
            .map(|n| u32::try_from(n).unwrap())
            .collect();
        let mut got = Vec::new();
        assert!(opened.source.inst_nets(&db, i, &mut got));
        got.sort_unstable();
        got.dedup();
        assert_eq!(got, want, "{name}");
        assert_ne!(want.len(), 0);
    }
    // `b` is on both nets.
    let mut got = Vec::new();
    opened.source.inst_nets(&db, inst(&db, "b"), &mut got);
    got.sort_unstable();
    assert_eq!(got.len(), 2);
}

#[test]
fn a_net_with_pins_has_its_row_for_a_number_and_another_is_unknown() {
    let db = design(&three());
    let opened = ModelSource::open(&db.snapshot(), &Job::new(None)).unwrap();
    let m = &opened.extra;
    for n in 0..m.nets.rows() {
        let want = (!m.nets.row(n).is_empty()).then(|| u32::try_from(n).unwrap());
        assert_eq!(
            opened
                .source
                .net_index(NetId::new(u32::try_from(n).unwrap())),
            want
        );
    }
    assert_eq!(opened.source.net_index(NetId::new(1000)), None);
}

#[test]
fn the_view_at_a_later_epoch_reads_the_new_places() {
    let mut db = design(&three());
    let opened = ModelSource::open(&db.snapshot(), &Job::new(None)).unwrap();
    let pins = |src: &dyn sc_grid::PlacementSource, db: &craft_db::Db| {
        let v = src.view(db, &Job::new(None)).unwrap();
        let mut out = Vec::new();
        let mut all = Vec::new();
        for n in 0..v.net_count() {
            v.pins(n, &mut out);
            all.push(out.clone());
        }
        all
    };
    let before = pins(&*opened.source, &db);
    let c = inst(&db, "c");
    let mut t = db.begin();
    t.place(c, Point { x: 8, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("move");
    let after = pins(&*opened.source, &db);
    assert_ne!(before, after);
    // It is what a fresh model of the new epoch gives.
    let fresh = ModelSource::open(&db.snapshot(), &Job::new(None)).unwrap();
    assert_eq!(after, pins(&*fresh.source, &db));
}
